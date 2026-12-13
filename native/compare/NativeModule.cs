using System.Diagnostics;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;
using Explorer3DPreview.Shell;

// No registration, Explorer cache or surrogate. The factory lives between
// requests, while each request opens a new Shell stream and COM provider.
internal sealed class NativeModule : IDisposable
{
    private readonly IntPtr _module;
    private readonly GetClassObject _get;
    private readonly CanUnloadNow _idle;
    private IClassFactory? _factory;
    private bool _disposed;

    internal NativeModule(string path)
    {
        _module = NativeLibrary.Load(Path.GetFullPath(path));
        try
        {
            _get = Marshal.GetDelegateForFunctionPointer<GetClassObject>(NativeLibrary.GetExport(_module, "DllGetClassObject"));
            _idle = Marshal.GetDelegateForFunctionPointer<CanUnloadNow>(NativeLibrary.GetExport(_module, "DllCanUnloadNow"));
            Reset();
        }
        catch
        {
            if (_factory is not null) Marshal.FinalReleaseComObject(_factory);
            NativeLibrary.Free(_module);
            throw;
        }
    }

    private void ReleaseFactory()
    {
        if (_factory is not null)
        {
            Marshal.FinalReleaseComObject(_factory);
            _factory = null;
        }
        if (_idle() != 0) throw new InvalidOperationException("Native provider still holds COM references.");
    }

    internal void Reset()
    {
        if (_disposed) throw new ObjectDisposedException(nameof(NativeModule));
        ReleaseFactory();
        Check(_get(new Guid("A6363CB0-45E3-4E0C-B7E8-35D82D88AC72"), typeof(IClassFactory).GUID, out _factory));
        if (_idle() != 1) throw new InvalidOperationException("Live factory did not pin the DLL.");
    }

    public void Dispose()
    {
        if (_disposed) return;
        ReleaseFactory();
        NativeLibrary.Free(_module);
        _disposed = true;
    }

    internal double Render(string? path, int size, string? png = null, bool fromFile = false, IStream? source = null)
    {
        IStream? input = null;
        IThumbnailProvider? provider = null;
        var bitmap = IntPtr.Zero;
        try
        {
            var timer = Stopwatch.StartNew();
            if (!fromFile && source is null) input = OpenStream(path);
            Check(_factory!.CreateInstance(IntPtr.Zero, typeof(IThumbnailProvider).GUID, out provider));
            Check(fromFile ? ((IInitializeWithFile)provider).Initialize(path!, 0)
                           : ((IInitializeWithStream)provider).Initialize(source ?? input!, 0));
            var hr = provider.GetThumbnail((uint)size, out bitmap, out var alpha);
            timer.Stop();
            if (path is null)
            {
                if (hr >= 0 || bitmap != IntPtr.Zero || (int)alpha != 0) throw new InvalidDataException("Malformed STL accepted.");
                return 0;
            }
            Check(hr);
            if ((int)alpha != 1) throw new InvalidDataException("Expected opaque bitmap.");
            Inspect(bitmap, path, size, png);
            return timer.Elapsed.TotalMilliseconds;
        }
        finally
        {
            try
            {
                if (provider is not null) Marshal.FinalReleaseComObject(provider);
                if (input is not null) Marshal.FinalReleaseComObject(input);
            }
            finally { ReleaseBitmap(bitmap); }
        }
    }

    internal static void Inspect(IntPtr handle, string path, int size, string? png)
    {
        if (handle == IntPtr.Zero) throw new InvalidDataException($"Missing bitmap: {path}");
        if (png is null) return;
        using var image = Image.FromHbitmap(handle);
        if (image.Width != size || image.Height != size) throw new InvalidDataException($"Wrong image size: {path}");
        image.Save(png, ImageFormat.Png);
    }

    internal static void ReleaseBitmap(IntPtr bitmap)
    {
        if (bitmap != IntPtr.Zero && !DeleteObject(bitmap)) throw new InvalidOperationException("DeleteObject failed.");
    }

    internal static IStream OpenStream(string? path)
    {
        if (path is null) return SHCreateMemStream(new byte[84], 84);
        Check(SHCreateStreamOnFileEx(path, 0x20, 0, false, null, out var stream));
        return stream;
    }

    internal static void Check(int hr)
    {
        if (hr != 0) throw new COMException($"Unexpected HRESULT 0x{hr:X8}", hr);
    }

    internal static string ModelPath(string input)
    {
        var path = Path.GetFullPath(input);
        var extension = Path.GetExtension(path).ToLowerInvariant();
        if (new Uri(path).IsUnc || !File.Exists(path) || extension is not (".stl" or ".3mf" or ".obj" or ".ply" or ".step" or ".stp" or ".gcode" or ".gco"))
            throw new ArgumentException($"Expected an existing local STL, 3MF, OBJ, PLY, STEP or G-code: {path}");
        return path;
    }

    [DllImport("shlwapi.dll", CharSet = CharSet.Unicode)]
    private static extern int SHCreateStreamOnFileEx(string path, uint mode, uint attributes, [MarshalAs(UnmanagedType.Bool)] bool create,
        IStream? template, out IStream stream);

    [DllImport("shlwapi.dll")]
    [return: MarshalAs(UnmanagedType.Interface)]
    private static extern IStream SHCreateMemStream(byte[] data, uint length);

    [DllImport("gdi32.dll")]
    private static extern bool DeleteObject(IntPtr handle);
}

[UnmanagedFunctionPointer(CallingConvention.StdCall)]
delegate int GetClassObject(in Guid clsid, in Guid iid, [MarshalAs(UnmanagedType.Interface)] out IClassFactory factory);

[UnmanagedFunctionPointer(CallingConvention.StdCall)]
delegate int CanUnloadNow();

[ComImport, Guid("00000001-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IClassFactory
{
    [PreserveSig]
    int CreateInstance(IntPtr outer, in Guid iid, [MarshalAs(UnmanagedType.Interface)] out IThumbnailProvider provider);
    [PreserveSig]
    int LockServer([MarshalAs(UnmanagedType.Bool)] bool locked);
}
