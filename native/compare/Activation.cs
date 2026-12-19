using System.ComponentModel;
using System.Diagnostics;
using System.Drawing.Imaging;
using System.IO.Compression;
using System.Runtime.InteropServices;
using System.Text;
using Explorer3DPreview.Shell;

// Exercise the end-to-end Win32 class activation path from a staged payload.
// The activation context is thread-local and never registers any classes.
internal static class Activation
{
    private const string Native = "Explorer3DPreview.Native.dll";
    private const string Managed = "Explorer3DPreview.comhost.dll";
    private static readonly Guid Rust = new("A6363CB0-45E3-4E0C-B7E8-35D82D88AC72");
    private static readonly Guid Mesh = new("16EAEC3D-A095-4F3D-9D29-FEAC9D26520D");
    private static readonly Guid Embedded = new("961034D4-4D2D-4AD2-AE59-0672E6A3AF99");

    internal static int Test(string directory)
    {
        directory = Path.GetFullPath(directory);
        foreach (var name in new[] { Native, Managed })
            if (!File.Exists(Path.Combine(directory, name))) throw new FileNotFoundException(name);

        Exception? error = null;
        var thread = new Thread(() =>
        {
            try { TestApartment(directory); }
            catch (Exception ex) { error = ex; }
        });
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        thread.Join();
        if (error is not null) throw new InvalidOperationException("COM activation failed.", error);
        return 0;
    }

    private static void TestApartment(string directory)
    {
        static string ComClass(Guid id) => $"<comClass clsid='{id:B}' threadingModel='Apartment'/>";
        var manifest = "<assembly xmlns='urn:schemas-microsoft-com:asm.v1' manifestVersion='1.0'>" +
            "<assemblyIdentity type='win32' name='Explorer3DPreview.Tests' version='1.0.0.0' processorArchitecture='amd64'/>" +
            $"<file name='{Native}'>{ComClass(Rust)}</file>" +
            $"<file name='{Managed}'>{ComClass(Mesh)}{ComClass(Embedded)}</file></assembly>";
        var path = Path.Combine(directory, $"{Guid.NewGuid():N}.manifest");
        var file = new FileStream(path, FileMode.CreateNew, FileAccess.Write);
        try
        {
            using (file) file.Write(Encoding.UTF8.GetBytes(manifest));
            VerifyProviders(directory, path);
        }
        finally { File.Delete(path); }
    }

    private static void VerifyProviders(string directory, string path)
    {
        var info = new ActCtx { Size = Marshal.SizeOf<ActCtx>(), Source = path };
        var handle = CreateActCtx(ref info);
        if (handle == new IntPtr(-1)) throw new Win32Exception();
        try
        {
            if (!ActivateActCtx(handle, out var cookie)) throw new Win32Exception();
            try
            {
                var obj = Encoding.ASCII.GetBytes("v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n");
                var off = Encoding.ASCII.GetBytes("OFF\n3 1 0\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n");
                using var data = new MemoryStream();
                using (var image = new Bitmap(32, 32))
                {
                    using (var g = Graphics.FromImage(image)) g.Clear(Color.OrangeRed);
                    image.Save(data, ImageFormat.Png);
                }
                var png = data.ToArray();
                using var package = new MemoryStream();
                using (var zip = new ZipArchive(package, ZipArchiveMode.Create, true))
                using (var part = zip.CreateEntry("Metadata/plate_1.png").Open()) part.Write(png);
                var threeMf = package.ToArray();
                var pathOnly = Encoding.ASCII.GetBytes("M83\nG1\tX8\tE1\nG3 X0 Y8 I-8 E2\n");
                var slicer = Encoding.ASCII.GetBytes($"; thumbnail begin 32x32\n; {Convert.ToBase64String(png)}\n; thumbnail end\n");
                void RenderAll(string? verifyPath = null)
                {
                    TestClass(verifyPath, Native, Rust, obj);
                    TestClass(verifyPath, Native, Rust, pathOnly);
                    TestClass(verifyPath, Native, Rust, slicer, true);
                    TestClass(verifyPath, Native, Rust, threeMf, true);
                    TestClass(verifyPath, Managed, Mesh, off);
                    TestClass(verifyPath, Managed, Embedded, png);
                }

                // Exercise a cold isolated worker with the exact installed layout.
                var step = Encoding.ASCII.GetBytes("ISO-10303-21; HEADER; ENDSEC; DATA;" +
                    "#1=COORDINATES_LIST('',3,((0.,0.,0.),(1.,0.,0.),(0.,1.,0.)));" +
                    "#2=TRIANGULATED_SURFACE_SET('',#1,3,(),(),((1,2,3))); ENDSEC; END-ISO-10303-21;");
                TestClass(directory, Native, Rust, step);
                RenderAll(directory);
                using var process = Process.GetCurrentProcess();
                _ = Diagnostics.Sample(process);
                for (int i = 0; i < 8; i++) RenderAll();
                var start = Diagnostics.Sample(process);
                const int cycles = 128;
                for (int i = 0; i < cycles; i++) RenderAll();
                var end = Diagnostics.Sample(process);
                Console.WriteLine($"{cycles * 6} STA activations: GDI {start.Gdi} -> {end.Gdi}, " +
                    $"USER {start.User} -> {end.User}, handles {start.Handles} -> {end.Handles}.");
                if (start.Gdi != end.Gdi || start.User != end.User || end.Handles > start.Handles + 8)
                    throw new InvalidOperationException("Resource growth during repeated COM activation.");
            }
            finally { if (!DeactivateActCtx(0, cookie)) throw new Win32Exception(); }
        }
        finally { ReleaseActCtx(handle); }
    }

    // Use raw COM interface pointers so the .NET comhost in this same process
    // cannot shortcut the call by unwrapping its own managed object.
    private static void TestClass(string? directory, string dll, Guid clsid, byte[] bytes, bool checkSlicer = false)
    {
        NativeModule.Check(CoCreateInstance(clsid, IntPtr.Zero, 1, typeof(IThumbnailProvider).GUID, out var provider));
        IntPtr init = IntPtr.Zero, stream = IntPtr.Zero, bitmap = IntPtr.Zero;
        try
        {
            if (directory is not null)
            {
                using var process = Process.GetCurrentProcess();
                if (!process.Modules.Cast<ProcessModule>().Any(m =>
                    string.Equals(m.FileName, Path.Combine(directory, dll), StringComparison.OrdinalIgnoreCase)))
                    throw new InvalidOperationException($"Unexpected COM server for {clsid:B}");
            }
            var iid = typeof(IInitializeWithStream).GUID;
            NativeModule.Check(Marshal.QueryInterface(provider, ref iid, out init));
            stream = SHCreateMemStream(bytes, (uint)bytes.Length);
            if (stream == IntPtr.Zero) throw new OutOfMemoryException();
            NativeModule.Check(Method<Initialize>(init)(init, stream, 0));
            NativeModule.Check(Method<GetThumbnail>(provider)(provider, 128, out bitmap, out var alpha));
            using var result = Image.FromHbitmap(bitmap);
            if (result.Width != 128 || result.Height != 128 || alpha != ThumbnailAlphaType.Rgb)
                throw new InvalidDataException($"Invalid thumbnail from {clsid:B}");
            if (checkSlicer && result.GetPixel(64, 64).ToArgb() != Color.OrangeRed.ToArgb())
                throw new InvalidDataException("Slicer colour did not survive the Shell bitmap conversion.");
            if (directory is not null)
                Console.WriteLine($"Activated {dll} {clsid:B} and rendered {result.Width} x {result.Height}.");
        }
        finally
        {
            if (init != IntPtr.Zero) Marshal.Release(init);
            Marshal.Release(provider);
            if (stream != IntPtr.Zero) Marshal.Release(stream);
            NativeModule.ReleaseBitmap(bitmap);
        }
    }

    private static T Method<T>(IntPtr self) where T : Delegate =>
        Marshal.GetDelegateForFunctionPointer<T>(Marshal.ReadIntPtr(Marshal.ReadIntPtr(self), 3 * IntPtr.Size));

    private delegate int Initialize(IntPtr self, IntPtr stream, uint mode);
    private delegate int GetThumbnail(IntPtr self, uint size, out IntPtr bitmap, out ThumbnailAlphaType alpha);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ActCtx
    {
        internal int Size, Flags;
        internal string Source;
        internal ushort Architecture, Language;
        internal IntPtr AssemblyDirectory, Resource, Application, Module;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateActCtx(ref ActCtx ctx);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool ActivateActCtx(IntPtr handle, out UIntPtr cookie);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool DeactivateActCtx(uint flags, UIntPtr cookie);
    [DllImport("kernel32.dll")]
    private static extern void ReleaseActCtx(IntPtr handle);
    [DllImport("ole32.dll")]
    private static extern int CoCreateInstance(in Guid clsid, IntPtr outer, uint context, in Guid iid, out IntPtr result);
    [DllImport("shlwapi.dll")]
    private static extern IntPtr SHCreateMemStream(byte[] data, uint length);
}
