using System.Runtime.InteropServices;
using Explorer3DPreview.Shell;
using IStorage = Explorer3DPreview.Shell.CompoundPreviewExtractor.IStorage;

internal static class CompoundPreviewTests
{
    private const int CreateReadWriteExclusive = 0x1012;

    [DllImport("ole32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int StgCreateDocfile(string name, int mode, int reserved, out IStorage storage);

    internal static void Run(string directory)
    {
        var path = Path.Combine(directory, "nested.ole");
        Marshal.ThrowExceptionForHR(StgCreateDocfile(path, CreateReadWriteExclusive, 0, out var root));
        try
        {
            Add(root, "preview", ImageBytes(32, Color.Green));
            Add(root, "invalid", new byte[100]);
            Marshal.ThrowExceptionForHR(root.CreateStorage("details", CreateReadWriteExclusive, 0, 0, out var child));
            try
            {
                Add(child, "preview", ImageBytes(64, Color.Red));
                Add(child, "thumbnail", ImageBytes(64, Color.Blue));
            }
            finally { Marshal.ReleaseComObject(child); }
        }
        finally { Marshal.ReleaseComObject(root); }

        using (var writer = File.Open(path, FileMode.Open, FileAccess.Write, FileShare.ReadWrite | FileShare.Delete))
        using (var result = CompoundPreviewExtractor.TryExtract(path))
        {
            if (result?.Width != 64) throw new Exception("Compound preview rejected a shared file.");
        }
        for (var i = 0; i < 10; ++i)
        {
            using var result = CompoundPreviewExtractor.TryExtract(path);
            if (result?.Width != 64 || result.GetPixel(10, 10).ToArgb() != Color.Red.ToArgb())
                throw new Exception("Largest named compound preview was not retained.");
            // Every storage, nested stream and enumerator must already be released.
            using var exclusive = File.Open(path, FileMode.Open, FileAccess.Read, FileShare.None);
        }
    }

    private static byte[] ImageBytes(int side, Color color)
    {
        using var image = new Bitmap(side, side);
        using (var graphics = Graphics.FromImage(image)) graphics.Clear(color);
        using var bytes = new MemoryStream();
        image.Save(bytes, System.Drawing.Imaging.ImageFormat.Png);
        return bytes.ToArray();
    }

    private static void Add(IStorage storage, string name, byte[] bytes)
    {
        Marshal.ThrowExceptionForHR(storage.CreateStream(name, CreateReadWriteExclusive, 0, 0, out var stream));
        try { stream.Write(bytes, bytes.Length, IntPtr.Zero); }
        finally { Marshal.ReleaseComObject(stream); }
    }
}
