using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using Explorer3DPreview.Mesh;
using Explorer3DPreview.Shell;

internal static class ComReadStreamTests
{
    internal static void Run()
    {
        var expired = new TestStream(new byte[8]);
        try
        {
            using var stream = new ComReadStream(expired, 0);
            throw new InvalidOperationException("Expired stream accepted.");
        }
        catch (IOException) { Assert(expired.SeekCalls == 0 && expired.ReadCalls == 0, "expired stream untouched"); }
        TestSeekingAndBoundaries();
        TestShortReads();
        TestSampledStl();
        TestInvalidComCounts();
        TestLargeObj();
    }

    private static void TestSeekingAndBoundaries()
    {
        var data = new byte[150_007];
        new Random(42).NextBytes(data);
        var source = new TestStream(data);
        source.Seek(17, (int)SeekOrigin.Begin, IntPtr.Zero);
        using var stream = new ComReadStream(source);
        Assert(stream.Position == 17 && stream.Length == data.Length, "initial position");
        Assert(stream.Read(Span<byte>.Empty) == 0 && source.ReadCalls == 0, "empty read");
        Assert(stream.ReadByte() == data[17], "initial read");
        var seeks = source.SeekCalls;
        stream.Seek(2_000, SeekOrigin.Current);
        stream.Seek(-1_000, SeekOrigin.Current);
        Assert(stream.ReadByte() == data[1_018] && source.ReadCalls == 1 && source.SeekCalls == seeks,
            "seeks within window");

        var buffer = new byte[40];
        stream.Position = 17 + 65_536 - 3;
        var start = (int)stream.Position;
        Assert(stream.Read(buffer, 3, 32) == 32 && data.AsSpan(start, 32).SequenceEqual(buffer.AsSpan(3, 32))
            && buffer[2] == 0 && buffer[35] == 0, "read across window boundary with offset");
        stream.Seek(-5, SeekOrigin.End);
        Assert(stream.Read(buffer.AsSpan()) == 5 && data.AsSpan(^5).SequenceEqual(buffer.AsSpan(0, 5)), "last bytes");
        Assert(stream.ReadByte() == -1 && stream.Position == data.Length, "end of stream");
        stream.Seek(7, SeekOrigin.End);
        Assert(stream.Read(buffer, 0, 1) == 0 && stream.Position == data.Length + 7, "past end");
        stream.Position = 0;
        Assert(stream.ReadByte() == data[0], "rewind past window");
        ExpectInvalidSeek(stream, -2, SeekOrigin.Current);
        ExpectInvalidSeek(stream, long.MaxValue, SeekOrigin.End);
        Assert(stream.Position == 1, "failed seek preserves position");
    }

    private static void ExpectInvalidSeek(Stream stream, long offset, SeekOrigin origin)
    {
        try { stream.Seek(offset, origin); }
        catch (IOException) { return; }
        throw new Exception("Invalid seek succeeded.");
    }

    private static void TestShortReads()
    {
        var data = Enumerable.Range(1, 23).Select(i => (byte)i).ToArray();
        var source = new TestStream(data) { MaxRead = 3, ReportedLength = 100 };
        using var stream = new ComReadStream(source);
        var result = new byte[100];
        Assert(stream.Read(result, 0, result.Length) == data.Length && data.AsSpan().SequenceEqual(result.AsSpan(0, data.Length)),
            "partial COM reads followed by early EOF");
        Assert(stream.Position == data.Length && stream.ReadByte() == -1, "early EOF position");
        stream.Position = 2;
        using var reader = new BinaryReader(stream);
        Assert(reader.ReadInt32() == BitConverter.ToInt32(data, 2), "primitive split across short reads");
        using var empty = new ComReadStream(new TestStream(Array.Empty<byte>()));
        Assert(empty.ReadByte() == -1 && empty.Position == 0, "empty stream");
    }

    private static void TestInvalidComCounts()
    {
        foreach (var n in new[] { -1, 4 })
        {
            using var stream = new ComReadStream(new TestStream(new byte[3]) { ReportedCount = n });
            try { stream.ReadByte(); }
            catch (IOException) { continue; }
            throw new Exception("Invalid COM count was accepted.");
        }
    }

    private static void TestLargeObj()
    {
        var lines = "v 0 0 0\nv 1 0 0\nv 0 1 0\n" + string.Concat(Enumerable.Repeat("v 1 2 3\n", 10_000)) +
                    "f 1 2 3\n";
        var source = new TestStream(System.Text.Encoding.ASCII.GetBytes(lines)) { MaxRead = 401 };
        using var stream = new ComReadStream(source);
        stream.Position = 17;
        Assert(StreamFormatDetector.Detect(stream) == ".obj" && stream.Position == 17, "large OBJ prefix");
        Assert(ThumbnailMeshLoader.Read(stream).Triangles.Count == 1, "OBJ with faces after 64 KiB");

        var provider = new MeshThumbnailProvider();
        Assert(((IInitializeWithStream)provider).Initialize(source, 0) == 0, "stream provider init");
        foreach (var size in new[] { uint.MaxValue, 0u, 256u })
        {
            var result = provider.GetThumbnail(size, out var bitmap, out var alpha);
            try
            {
                Assert(result == 0 && bitmap != IntPtr.Zero && alpha == ThumbnailAlphaType.Rgb, "repeated OBJ read");
                using var image = Image.FromHbitmap(bitmap);
                Assert(image.Width == Math.Clamp(size, 32u, 1024u), "unsigned thumbnail size");
            }
            finally
            {
                if (bitmap != IntPtr.Zero) NativeMethods.DeleteObject(bitmap);
            }
        }
        var invalid = new EmbeddedThumbnailProvider();
        Assert(invalid.GetThumbnail(256, out var empty, out var failedAlpha) != 0 &&
            empty == IntPtr.Zero && failedAlpha == ThumbnailAlphaType.Unknown, "failed bitmap ownership");
    }

    private static void TestSampledStl()
    {
        const int count = 65_539;
        var bytes = new byte[84 + count * 50];
        using var file = new MemoryStream(bytes);
        using var writer = new BinaryWriter(file);
        file.Position = 80;
        writer.Write(count);
        for (var i = 0; i < count; ++i)
        {
            file.Position = 84 + 50 * i + 12;
            writer.Write((float)i);
            file.Position += 12;
            writer.Write(1f);
            file.Position += 12;
            writer.Write(1f);
        }
        file.Position = 0;
        var expected = ThumbnailMeshLoader.Read(file);
        var source = new TestStream(bytes);
        using var stream = new ComReadStream(source);
        var actual = ThumbnailMeshLoader.Read(stream);
        Assert(actual.Triangles.SequenceEqual(expected.Triangles), "sampled STL triangles");
        // Bound COM traffic deterministically instead of timing a shared test machine.
        Assert(source.ReadCalls + source.SeekCalls < 150 && source.LargestRead <= 64 * 1024,
            $"STL COM calls: {source.ReadCalls} reads, {source.SeekCalls} seeks, max {source.LargestRead} bytes");
    }

    private static void Assert(bool condition, string message)
    {
        if (!condition) throw new Exception($"ComReadStream: {message}");
    }

    private sealed class TestStream : IStream
    {
        private readonly MemoryStream _source;
        internal int? ReportedCount { get; init; }
        internal int MaxRead { get; init; } = int.MaxValue;
        internal long ReportedLength { get; init; }
        internal int ReadCalls { get; private set; }
        internal int LargestRead { get; private set; }
        internal int SeekCalls { get; private set; }

        internal TestStream(byte[] bytes)
        {
            _source = new MemoryStream(bytes, writable: false);
            ReportedLength = bytes.Length;
        }

        public void Stat(out STATSTG stat, int flags) => stat = new STATSTG { cbSize = ReportedLength };

        public void Read(byte[] buffer, int count, IntPtr result)
        {
            ReadCalls++;
            LargestRead = Math.Max(LargestRead, count);
            Marshal.WriteInt32(result, ReportedCount ?? _source.Read(buffer, 0, Math.Min(count, MaxRead)));
        }

        public void Seek(long offset, int origin, IntPtr result)
        {
            SeekCalls++;
            var position = _source.Seek(offset, (SeekOrigin)origin);
            if (result != IntPtr.Zero) Marshal.WriteInt64(result, position);
        }

        public void Write(byte[] buffer, int count, IntPtr result) => throw new NotSupportedException();
        public void SetSize(long size) => throw new NotSupportedException();
        public void CopyTo(IStream target, long size, IntPtr read, IntPtr written) => throw new NotSupportedException();
        public void Commit(int flags) => throw new NotSupportedException();
        public void Revert() => throw new NotSupportedException();
        public void LockRegion(long offset, long length, int type) => throw new NotSupportedException();
        public void UnlockRegion(long offset, long length, int type) => throw new NotSupportedException();
        public void Clone(out IStream copy) => throw new NotSupportedException();
    }
}
