using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;

// Exercise IInitializeWithStream on an instrumented stream, independently
// of the stopwatch runs on native file streams. Compare at the source size.
internal static class Covers
{
    internal static int Check(string[] args)
    {
        if (args.Length < 5 || args.Length % 2 != 1)
            throw new ArgumentException("--covers <native.dll> <out> <model> <original.png|jpg> [more pairs ...]");
        using var module = new NativeModule(args[1]);
        var output = Directory.CreateDirectory(Path.GetFullPath(args[2])).FullName;
        using var csv = new StreamWriter(Path.Combine(output, "covers.csv"));
        csv.WriteLine("model,source,px,bytes,read_bytes,reads,seeks,max_rgb_delta,mean_rgb_delta");
        for (int i = 3; i < args.Length; i += 2)
        {
            var path = NativeModule.ModelPath(args[i]);
            var reference = Path.GetFullPath(args[i + 1]);
            using var image = new Bitmap(reference);
            var side = image.Width;
            if (image.Height != side || side < 32 || side > 1024)
                throw new InvalidDataException("Expected a square reference from 32 to 1024 px.");
            var png = Path.Combine(output, $"{Path.GetFileName(path)}.png");
            using var file = File.OpenRead(path);
            var stream = new Counter(file);
            module.Reset();
            module.Render(path, side, png, source: stream);
            var before = Diagnostics.Pixels(reference);
            var after = Diagnostics.Pixels(png);
            // Alpha is composited onto the same opaque gradient as model
            // thumbnails. Calculate the expected result with one rounding.
            long error = 0;
            int maximum = 0;
            int[] top = { 254, 251, 248 }, bottom = { 239, 230, 220 };
            for (int offset = 0; offset < before.Length; offset += 4)
            {
                int y = offset / 4 / side, a = before[offset + 3];
                for (int c = 0; c < 3; ++c)
                {
                    var bg = (top[c] * (side - 1 - y) + bottom[c] * y + (side - 1) / 2) / (side - 1);
                    var expected = (before[offset + c] * a + bg * (255 - a) + 127) / 255;
                    var diff = Math.Abs(after[offset + c] - expected);
                    maximum = Math.Max(maximum, diff);
                    error += diff;
                }
            }
            double mean = error / (3.0 * side * side);
            var record = $"\"{Path.GetFileName(path)}\",\"{Path.GetFileName(reference)}\",{side},{file.Length},{stream.Bytes}," +
                $"{stream.Reads},{stream.Seeks},{maximum},{mean:F6}";
            Console.WriteLine(record);
            csv.WriteLine(record);
            // Independent JPEG decoders may round chroma and DCT differently.
            if (image.RawFormat.Guid == ImageFormat.Png.Guid ? maximum > 1 : mean > 2)
                throw new InvalidDataException($"Embedded preview mismatch in {path}.");
        }
        return 0;
    }

    [ComVisible(true), ClassInterface(ClassInterfaceType.None)]
    private sealed class Counter : IStream
    {
        private readonly FileStream _file;
        internal Counter(FileStream file) => _file = file;
        internal long Bytes { get; private set; }
        internal int Reads { get; private set; }
        internal int Seeks { get; private set; }

        public void Stat(out STATSTG stat, int flags) => stat = new STATSTG { cbSize = _file.Length, type = 2 };
        public void Read(byte[] data, int count, IntPtr result)
        {
            ++Reads;
            int read = _file.Read(data, 0, count);
            Bytes += read;
            if (result != IntPtr.Zero) Marshal.WriteInt32(result, read);
        }
        public void Seek(long offset, int origin, IntPtr result)
        {
            ++Seeks;
            var at = _file.Seek(offset, (SeekOrigin)origin);
            if (result != IntPtr.Zero) Marshal.WriteInt64(result, at);
        }
        public void Write(byte[] data, int count, IntPtr result) => throw new NotSupportedException();
        public void SetSize(long size) => throw new NotSupportedException();
        public void CopyTo(IStream target, long size, IntPtr read, IntPtr written) => throw new NotSupportedException();
        public void Commit(int flags) => throw new NotSupportedException();
        public void Revert() => throw new NotSupportedException();
        public void LockRegion(long offset, long length, int type) => throw new NotSupportedException();
        public void UnlockRegion(long offset, long length, int type) => throw new NotSupportedException();
        public void Clone(out IStream copy) => throw new NotSupportedException();
    }
}
