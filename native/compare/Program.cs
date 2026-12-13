using System.Diagnostics;
using System.Globalization;
using System.Reflection;
using System.Runtime.InteropServices;
using Explorer3DPreview.Shell;

CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
try
{
    if (args.Length == 2 && args[0] == "--activate") return Activation.Test(args[1]);
    if (args.FirstOrDefault() == "--covers") return Covers.Check(args);
    if (args.FirstOrDefault() == "--peak") return Diagnostics.Peak(args);
    if (args.FirstOrDefault() is "--stress" or "--stress-loaded") return Diagnostics.Stress(args);
    if (args.FirstOrDefault() == "--pair") return Diagnostics.Compare(args);
    return CompareManaged(args);
}
catch (Exception error)
{
    Console.Error.WriteLine(error.GetBaseException().Message);
    return 1;
}

static int CompareManaged(string[] args)
{
    var fileMode = args.LastOrDefault() == "--file";
    if (fileMode) args = args[..^1];
    if (args.Length < 4)
    {
        Console.Error.WriteLine("Compare <managed.dll> <native.dll> <out-dir> <local-model> [more models ...] [--file]");
        return 2;
    }

    var output = Directory.CreateDirectory(Path.GetFullPath(args[2])).FullName;
    var managed = Assembly.LoadFrom(Path.GetFullPath(args[0])).GetType("Explorer3DPreview.Shell.MeshThumbnailProvider", true)!;
    var initStream = managed.GetInterface(nameof(IInitializeWithStream))!.GetMethod("Initialize")!;
    var initFile = managed.GetMethod("Initialize", new[] { typeof(string), typeof(uint) })!;
    var thumbnail = managed.GetMethod("GetThumbnail")!;
    using var module = new NativeModule(args[1]);
    using var csv = new StreamWriter(Path.Combine(output, "comparison.csv")) { AutoFlush = true };
    csv.WriteLine("file,size,managed_first_ms,managed_median_ms,native_first_ms,native_median_ms,speedup,managed_png,native_png,input,native_repeat_ms,native_resize_ms");
    for (var index = 3; index < args.Length; index++)
    {
        var path = NativeModule.ModelPath(args[index]);
        foreach (var size in new[] { 256, 1024 })
        {
            var stem = $"{index - 2:D2}-{Path.GetFileNameWithoutExtension(path)}";
            var prefix = $"{stem}-{size}";
            var repeat = new List<double>();
            var resize = new List<double>();
            string FileFor(string run) => Path.Combine(output, $"{prefix}-{run}.png");
            var images = new[] { $"{prefix}-managed.png", $"{prefix}-native.png" };
            var times = new[] { new List<double>(), new List<double>() };
            var baseline = true;
            // Alternate order. First call per case is included in the two warmups.
            for (var run = 0; run < Diagnostics.Rounds; run++)
            {
                bool capture = run == Diagnostics.Rounds - 1;
                for (var pass = 0; pass < 2; pass++)
                {
                    var mode = (run + pass + index - 3) % 2;
                    var png = capture ? images[mode] : null;
                    if (mode == 1)
                    {
                        module.Reset(); // Include parsing and tessellation in every measured sample.
                        times[1].Add(module.Render(path, size, png is null ? null : Path.Combine(output, png), fileMode));
                    }
                    else if (baseline)
                    {
                        if (TryManaged(path, size, png, fileMode) is double elapsed) times[0].Add(elapsed);
                        else baseline = false;
                    }
                }
                repeat.Add(module.Render(path, size, capture ? FileFor("repeat") : null, fileMode));
                if (size == 256) resize.Add(module.Render(path, 1024, capture ? FileFor("resize") : null, fileMode));
            }
            Diagnostics.CheckCache(output, stem, size, "native");
            // A partial sample cannot provide a comparable median or speedup.
            double? first = baseline ? times[0][0] : null;
            double? cs = baseline ? Diagnostics.Median(times[0]) : null;
            var managedPng = baseline ? $"\"{images[0]}\"" : "";
            var rust = Diagnostics.Median(times[1]);
            double? scaledMs = resize.Count > 0 ? Diagnostics.Median(resize) : null;
            var row = $"\"{Path.GetFileName(path)}\",{size},{first:F4},{cs:F4},{times[1][0]:F4},{rust:F4}," +
                      $"{cs / rust:F4},{managedPng},\"{images[1]}\",{(fileMode ? "file" : "stream")},{Diagnostics.Median(repeat):F4},{scaledMs:F4}";
            csv.WriteLine(row);
            Console.WriteLine(row);
        }
        TryManaged(path, 256, fromFile: !fileMode);
        module.Render(path, 256, fromFile: !fileMode);
    }
    RenderManaged(null, 256);
    module.Render(null, 256);
    Console.WriteLine("Native stream/file initialization and both invalid STL checks passed.");
    return 0;

    double? TryManaged(string path, int size, string? png = null, bool fromFile = false)
    {
        try { return RenderManaged(path, size, png, fromFile); }
        catch (Exception error) when (error is COMException or InvalidDataException or TargetInvocationException)
        {
            var mode = fromFile ? "file" : "stream";
            Console.Error.WriteLine($"C# baseline failed ({mode}, {size}px) for {path}: {error.GetBaseException().Message}");
            return null;
        }
    }

    double RenderManaged(string? path, int size, string? png = null, bool fromFile = false)
    {
        System.Runtime.InteropServices.ComTypes.IStream? input = null;
        var bitmap = IntPtr.Zero;
        try
        {
            var timer = Stopwatch.StartNew();
            if (!fromFile) input = NativeModule.OpenStream(path);
            var instance = Activator.CreateInstance(managed)!;
            NativeModule.Check((int)(fromFile ? initFile : initStream).Invoke(instance, new object?[] { fromFile ? path : input, 0u })!);
            var parameters = new object?[] { (uint)size, IntPtr.Zero, null };
            var hr = (int)thumbnail.Invoke(instance, parameters)!;
            bitmap = (IntPtr)parameters[1]!;
            timer.Stop();
            if (path is null)
            {
                if (hr >= 0 || bitmap != IntPtr.Zero) throw new InvalidDataException("Malformed STL accepted.");
                return 0;
            }
            NativeModule.Check(hr);
            NativeModule.Inspect(bitmap, path, size, png is null ? null : Path.Combine(output, png));
            return timer.Elapsed.TotalMilliseconds;
        }
        finally
        {
            if (input is not null) Marshal.FinalReleaseComObject(input);
            NativeModule.ReleaseBitmap(bitmap);
        }
    }
}
