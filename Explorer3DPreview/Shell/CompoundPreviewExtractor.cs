using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;

namespace Explorer3DPreview.Shell;

internal static class CompoundPreviewExtractor
{
    // STGM_DIRECT_SWMR | STGM_READ | STGM_SHARE_DENY_NONE for the file.
    // Nested streams still require exclusive mode within this storage.
    private const int SharedReader = 0x00400040;
    private const int StgmReadShareExclusive = 0x10;
    private const int StorageType = 1;
    private const int StreamType = 2;
    private const int MaximumEntries = 256;
    private const long MaximumStreamBytes = 24L * 1024 * 1024;
    private const long MaximumScanBytes = 64L * 1024 * 1024;

    internal static Bitmap? TryExtract(string path)
    {
        if (!File.Exists(path)) return null;
        IStorage? storage = null;
        var scan = new Scan();
        try
        {
            if (StgOpenStorage(path, null, SharedReader, IntPtr.Zero, 0, out storage) != 0 || storage is null)
                return null;
            scan.Visit(storage, 0);
            var result = scan.Best;
            scan.Best = null; // Transfer ownership only on success.
            return result;
        }
        catch { return null; }
        finally
        {
            scan.Best?.Dispose();
            Release(storage);
        }
    }

    private static void Release(object? owned)
    {
        if (owned is not null && Marshal.IsComObject(owned)) Marshal.ReleaseComObject(owned);
    }

    // Only keep the winning image. The limits apply to the entire storage
    // tree, including streams that contain no decodable preview.
    private sealed class Scan
    {
        private int _remaining = MaximumEntries;
        private long _bytes = MaximumScanBytes;
        private bool _preferred;
        internal Bitmap? Best;

        internal void Visit(IStorage storage, int depth)
        {
            IEnumStatStg? enumerator = null;
            try
            {
                if (storage.EnumElements(0, IntPtr.Zero, 0, out enumerator) != 0 || enumerator is null)
                    return;
                var entries = new STATSTG[1];
                var children = new List<STATSTG>();
                while (_remaining > 0 && enumerator.Next(1, entries, out var fetched) == 0 && fetched == 1)
                {
                    _remaining--;
                    if (!string.IsNullOrEmpty(entries[0].pwcsName)) children.Add(entries[0]);
                }
                // Read named previews first so large unrelated streams cannot exhaust the byte budget.
                foreach (var entry in children.OrderByDescending(e => Preferred(e.pwcsName)))
                {
                    if (_bytes <= 0) break;
                    if (entry.type == StreamType && entry.cbSize is > 0 and <= MaximumStreamBytes &&
                        entry.cbSize <= _bytes)
                    {
                        ReadCandidate(storage, entry);
                    }
                    else if (entry.type == StorageType && depth < 4 && _remaining > 0)
                    {
                        IStorage? child = null;
                        try
                        {
                            if (storage.OpenStorage(entry.pwcsName, IntPtr.Zero, StgmReadShareExclusive,
                                IntPtr.Zero, 0, out child) == 0 && child is not null) Visit(child, depth + 1);
                        }
                        finally { Release(child); }
                    }
                }
            }
            finally { Release(enumerator); }
        }

        private static bool Preferred(string name) => name.Contains("preview", StringComparison.OrdinalIgnoreCase);

        private void ReadCandidate(IStorage storage, STATSTG entry)
        {
            IStream? stream = null;
            Bitmap? candidate = null;
            try
            {
                if (storage.OpenStream(entry.pwcsName, IntPtr.Zero, StgmReadShareExclusive, 0, out stream) != 0 ||
                    stream is null) return;
                _bytes -= entry.cbSize;
                using var input = new ComReadStream(stream);
                if (input.Length != entry.cbSize) return;
                candidate = TryExtractRaw(input);
                if (candidate is null) return;
                var preferred = Preferred(entry.pwcsName);
                var area = (long)candidate.Width * candidate.Height;
                var bestArea = Best is null ? 0 : (long)Best.Width * Best.Height;
                if (area < bestArea || (area == bestArea && (_preferred || !preferred))) return;
                Best?.Dispose();
                Best = candidate;
                _preferred = preferred;
                candidate = null;
            }
            catch (Exception ex) when (ex is IOException or COMException)
            {
                // A damaged member does not invalidate other storage entries.
            }
            finally
            {
                candidate?.Dispose();
                Release(stream);
            }
        }
    }

    internal static Bitmap? TryExtractRaw(Stream stream)
    {
        try
        {
            if (!stream.CanSeek || stream.Length is <= 0 or > MaximumScanBytes) return null;
            stream.Position = 0;
            var bytes = new byte[(int)stream.Length];
            var offset = 0;
            while (offset < bytes.Length)
            {
                var read = stream.Read(bytes, offset, bytes.Length - offset);
                if (read <= 0 || read > bytes.Length - offset) return null;
                offset += read;
            }
            return DecodeImage(bytes);
        }
        catch { return null; }
    }

    internal static Bitmap? DecodeImage(byte[] bytes)
    {
        // Compound data can contain coincidental signatures before the real
        // image. Progress past them, with a bound on decoder invocations.
        var offset = 0;
        for (var attempt = 0; attempt < 16; ++attempt)
        {
            var start = FindImageStart(bytes, offset);
            if (start < 0) return null;
            offset = start + 1;
            try
            {
                using var stream = new MemoryStream(bytes, start, bytes.Length - start, writable: false);
                using var image = Image.FromStream(stream, useEmbeddedColorManagement: false, validateImageData: false);
                if (image.Width < 8 || image.Height < 8 || (long)image.Width * image.Height > 64_000_000) continue;
                return new Bitmap(image);
            }
            catch (Exception ex) when (ex is ArgumentException or ExternalException or OutOfMemoryException)
            {
                // GDI+ also reports malformed image headers as OutOfMemoryException.
            }
        }
        return null;
    }

    private static int FindImageStart(byte[] bytes, int offset)
    {
        for (var index = offset; index <= bytes.Length - 16; index++)
        {
            if (bytes[index] == 0x89 && bytes[index + 1] == 0x50 && bytes[index + 2] == 0x4E &&
                bytes[index + 3] == 0x47 && bytes[index + 4] == 0x0D && bytes[index + 5] == 0x0A &&
                bytes[index + 6] == 0x1A && bytes[index + 7] == 0x0A) return index;
            if (bytes[index] == 0xFF && bytes[index + 1] == 0xD8 && bytes[index + 2] == 0xFF) return index;
            if (bytes[index] == 0x42 && bytes[index + 1] == 0x4D &&
                BitConverter.ToUInt32(bytes, index + 10) is >= 26 and <= 16_777_216 &&
                bytes[index + 14] is 12 or 40 or 52 or 56 or 64 or 108 or 124) return index;
            if (bytes[index] == 0x47 && bytes[index + 1] == 0x49 && bytes[index + 2] == 0x46 &&
                bytes[index + 3] == 0x38) return index;
        }
        return -1;
    }

    [DllImport("ole32.dll", CharSet = CharSet.Unicode)]
    private static extern int StgOpenStorage(string name, IStorage? priority, int mode,
        IntPtr exclude, int reserved, out IStorage storage);

    [ComImport, Guid("0000000B-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IStorage
    {
        [PreserveSig] int CreateStream([MarshalAs(UnmanagedType.LPWStr)] string name, int mode, int reserved1,
            int reserved2, out IStream stream);
        [PreserveSig] int OpenStream([MarshalAs(UnmanagedType.LPWStr)] string name, IntPtr reserved1, int mode,
            int reserved2, out IStream stream);
        [PreserveSig] int CreateStorage([MarshalAs(UnmanagedType.LPWStr)] string name, int mode, int reserved1,
            int reserved2, out IStorage storage);
        [PreserveSig] int OpenStorage([MarshalAs(UnmanagedType.LPWStr)] string name, IntPtr priority, int mode,
            IntPtr exclude, int reserved, out IStorage storage);
        [PreserveSig] int CopyTo(int count, IntPtr excludeIds, IntPtr excludeNames, IStorage destination);
        [PreserveSig] int MoveElementTo([MarshalAs(UnmanagedType.LPWStr)] string name, IStorage destination,
            [MarshalAs(UnmanagedType.LPWStr)] string newName, int flags);
        [PreserveSig] int Commit(int flags);
        [PreserveSig] int Revert();
        [PreserveSig] int EnumElements(int reserved1, IntPtr reserved2, int reserved3, out IEnumStatStg enumerator);
        [PreserveSig] int DestroyElement([MarshalAs(UnmanagedType.LPWStr)] string name);
        [PreserveSig] int RenameElement([MarshalAs(UnmanagedType.LPWStr)] string oldName,
            [MarshalAs(UnmanagedType.LPWStr)] string newName);
        [PreserveSig] int SetElementTimes([MarshalAs(UnmanagedType.LPWStr)] string name, IntPtr creation,
            IntPtr access, IntPtr modification);
        [PreserveSig] int SetClass(ref Guid classId);
        [PreserveSig] int SetStateBits(int stateBits, int mask);
        [PreserveSig] int Stat(out STATSTG stat, int flags);
    }

    [ComImport, Guid("0000000D-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IEnumStatStg
    {
        [PreserveSig] int Next(uint count,
            [Out, MarshalAs(UnmanagedType.LPArray, SizeParamIndex = 0)] STATSTG[] elements,
            out uint fetched);
        [PreserveSig] int Skip(uint count);
        [PreserveSig] int Reset();
        [PreserveSig] int Clone(out IEnumStatStg clone);
    }
}
