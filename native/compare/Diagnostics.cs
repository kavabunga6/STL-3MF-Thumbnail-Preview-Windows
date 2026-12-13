using System.Diagnostics;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

internal static class Diagnostics
{
    // Two warm-up pairs plus seven measured pairs, with the order alternated.
    // COM factories and the provider cache are reset outside each cold interval.
    internal const int Rounds = 9;
    internal static double Median(List<double> v) => v.Skip(2).OrderBy(n => n).ElementAt(3);

    internal static byte[] CheckCache(string output, string stem, int size, string source)
    {
        string FileFor(int px, string label) => Path.Combine(output, $"{stem}-{px}-{label}.png");
        var pixels = Pixels(FileFor(size, source));
        if (!pixels.SequenceEqual(Pixels(FileFor(size, "repeat"))))
            throw new InvalidDataException($"Stale cache: {stem} {size}");
        if (size == 1024 && !pixels.SequenceEqual(Pixels(FileFor(256, "resize"))))
            throw new InvalidDataException($"Cache resize mismatch: {stem}");
        return pixels;
    }

    internal static int Compare(string[] args)
    {
        if (args.Length < 5) throw new ArgumentException("--pair <before.dll> <after.dll> <output> <model> [...]");
        var output = Directory.CreateDirectory(Path.GetFullPath(args[3])).FullName;
        using var before = args[1] == "-" ? null : new NativeModule(args[1]);
        using var after = new NativeModule(args[2]);
        using var csv = new StreamWriter(Path.Combine(output, "pair.csv")) { AutoFlush = true };
        csv.WriteLine("file,px,old_ms,new_ms,repeat_ms,resize_ms,old_over_new,old_over_repeat,silhouette_iou,mean_delta_rgb,identical,old_png,new_png");
        for (var index = 4; index < args.Length; index++)
        {
            var path = NativeModule.ModelPath(args[index]);
            foreach (var size in new[] { 256, 1024 })
            {
                var stem = $"{index - 3:D2}-{Path.GetFileNameWithoutExtension(path)}";
                var prefix = $"{stem}-{size}";
                string FileFor(string run) => Path.Combine(output, $"{prefix}-{run}.png");
                var original = new List<double>();
                var first = new List<double>();
                var repeat = new List<double>();
                var resize = new List<double>();
                for (var i = 0; i < Rounds; ++i)
                {
                    bool capture = i == Rounds - 1;
                    for (int pass = 0; pass <= 1; pass++)
                    {
                        if ((i + pass + index) % 2 == 0)
                        {
                            if (before is null) continue;
                            before.Reset();
                            original.Add(before.Render(path, size, capture ? FileFor("before") : null));
                        }
                        else
                        {
                            after.Reset();
                            first.Add(after.Render(path, size, capture ? FileFor("after") : null));
                        }
                    }
                    repeat.Add(after.Render(path, size, capture ? FileFor("repeat") : null));
                    if (size == 256) resize.Add(after.Render(path, 1024, capture ? FileFor("resize") : null));
                }
                var b = CheckCache(output, stem, size, "after");
                if (before is null)
                {
                    double? scaled = resize.Count > 0 ? Median(resize) : null;
                    var only = $"\"{Path.GetFileName(path)}\",{size},,{Median(first):F5},{Median(repeat):F5},{scaled:F5},,,,,,,\"{prefix}-after.png\"";
                    csv.WriteLine(only);
                    Console.WriteLine(only);
                    continue;
                }
                var a = Pixels(FileFor("before"));
                // Slicer previews can be any colour. The old blue-material
                // silhouette metric only applies to geometric renders.
                var slicer = Path.GetExtension(path).ToLowerInvariant() is ".3mf" or ".gcode" or ".gco";
                int both = 0, either = 0, leftPixels = 0, rightPixels = 0;
                long error = 0;
                for (var p = 0; p < a.Length; p += 4)
                {
                    bool left = a[p] - a[p + 2] > 40, right = b[p] - b[p + 2] > 40;
                    if (left) leftPixels++;
                    if (right) rightPixels++;
                    if (left && right) both++;
                    if (left || right) either++;
                    for (int c = 0; c < 3; c++) error += Math.Abs(a[p + c] - b[p + c]);
                }
                if (!slicer && (leftPixels == 0 || rightPixels == 0)) throw new InvalidDataException($"Empty image: {prefix}");
                double? iou = leftPixels > 0 && rightPixels > 0 ? (double)both / either : null;
                double oldMs = Median(original), newMs = Median(first), hotMs = Median(repeat);
                double? scaledMs = resize.Count == 0 ? null : Median(resize);
                var row = $"\"{Path.GetFileName(path)}\",{size},{oldMs:F5},{newMs:F5},{hotMs:F5},{scaledMs:F5}," +
                          $"{oldMs / newMs:F3},{oldMs / hotMs:F3},{iou:F7},{(double)error / (a.Length / 4 * 3):F6}," +
                          $"{a.SequenceEqual(b)},\"{prefix}-before.png\",\"{prefix}-after.png\"";
                csv.WriteLine(row);
                Console.WriteLine(row);
            }
        }
        return 0;
    }

    // Use a fresh process for every engine/model pair. The peak covers the
    // whole host process, including DLL load, COM and the managed runtime.
    internal static int Peak(string[] args)
    {
        if (args.Length != 3) throw new ArgumentException("--peak <native.dll> <model>");
        var file = NativeModule.ModelPath(args[2]);
        using var process = Process.GetCurrentProcess();
        double elapsed;
        using (var module = new NativeModule(args[1]))
        {
            elapsed = module.Render(file, 256);
            process.Refresh();
            Console.WriteLine("file,host_peak_commit_bytes,host_peak_working_set_bytes,first_ms");
            Console.WriteLine($"\"{Path.GetFileName(file)}\",{process.PeakPagedMemorySize64},{process.PeakWorkingSet64},{elapsed:F4}");
        }
        return 0;
    }

    internal static byte[] Pixels(string path)
    {
        using var image = new Bitmap(path);
        var bits = image.LockBits(new Rectangle(0, 0, image.Width, image.Height), ImageLockMode.ReadOnly,
            PixelFormat.Format32bppArgb);
        try
        {
            var pixels = new byte[image.Width * image.Height * 4];
            for (int i = 0; i < image.Height; i++)
                Marshal.Copy(bits.Scan0 + i * bits.Stride, pixels, i * image.Width * 4, image.Width * 4);
            return pixels;
        }
        finally { image.UnlockBits(bits); }
    }

    [DllImport("user32.dll")]
    private static extern uint GetGuiResources(IntPtr process, uint flags);

    [StructLayout(LayoutKind.Sequential)]
    private struct HeapUsage
    {
        internal uint Size;
        internal nuint Allocated, Committed, Reserved, MaxReserve;
    }
    [DllImport("kernel32.dll")]
    private static extern IntPtr GetProcessHeap();
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool HeapSummary(IntPtr heap, uint flags, ref HeapUsage usage);

    internal readonly record struct Usage(int Handles, uint Gdi, uint User, int Threads, long Bytes, nuint Allocated, nuint Committed);

    internal static Usage Sample(Process process)
    {
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        process.Refresh();
        var heap = new HeapUsage { Size = (uint)Marshal.SizeOf<HeapUsage>() };
        if (!HeapSummary(GetProcessHeap(), 0, ref heap)) throw new System.ComponentModel.Win32Exception();
        return new Usage(process.HandleCount, GetGuiResources(process.Handle, 0),
            GetGuiResources(process.Handle, 1), process.Threads.Count, process.PrivateMemorySize64, heap.Allocated, heap.Committed);
    }

    // Exercise both initialization methods, repeated unloads, invalid data and
    // transitions between warm-cache reads and fully released COM factories.
    internal static int Stress(string[] args)
    {
        if (args.Length < 4 || !int.TryParse(args[2], out var iterations) || iterations < 1)
            throw new ArgumentException("--stress <native.dll> <renders> <model> [...]");
        // In the residency control, keep one extra loader reference but still
        // release every factory and bitmap between batches.
        var module = args[0] == "--stress-loaded" ? NativeLibrary.Load(Path.GetFullPath(args[1])) : IntPtr.Zero;
        try { return RunBatches(args, iterations); }
        finally { if (module != IntPtr.Zero) NativeLibrary.Free(module); }
    }

    private static int RunBatches(string[] args, int iterations)
    {
        var paths = args.Skip(3).Select(NativeModule.ModelPath).ToArray();
        using var process = Process.GetCurrentProcess();
        int calls = 0;
        var sizes = new[] { 32, 96, 256, 512, 127 };
        void Batch(int length)
        {
            using var module = new NativeModule(args[1]);
            for (var j = 0; j < length; j++)
            {
                int i = calls++;
                var size = sizes[i % sizes.Length];
                module.Render(paths[i % paths.Length], size, fromFile: i / paths.Length % 2 == 1);
                if (j % 11 == 0) module.Render(null, 256);
                if (j % 19 == 18) module.Reset();
            }
        }
        Batch(Math.Max(paths.Length * 4, 64));
        // Warm the exact CSV formatter before sampling. The first numeric
        // interpolation can open one .NET handle even in a host with no DLL.
        static string Row(int count, Usage u) => $"{count},{u.Handles},{u.Gdi},{u.User},{u.Threads},{u.Bytes},{u.Allocated},{u.Committed}";
        _ = Row(0, Sample(process));
        Batch(Math.Max(paths.Length * 2, 32));
        Console.WriteLine("renders,handles,gdi,user,threads,private_bytes,heap_allocated,heap_committed");
        var start = Sample(process);
        Console.WriteLine(Row(0, start));
        var last = start;
        int growingBatches = 0, longestGrowth = 0;
        int batch = Math.Clamp(iterations / 10, 4, 128);
        for (var done = 0; done < iterations;)
        {
            int n = Math.Min(batch, iterations - done);
            Batch(n);
            done += n;
            var previous = last;
            last = Sample(process);
            Console.WriteLine(Row(done, last));
            // Heap commit can grow while freed blocks remain available for reuse.
            // Look for sustained live allocation growth over successive unloads.
            growingBatches = last.Allocated > previous.Allocated + 4096 ? growingBatches + 1 : 0;
            longestGrowth = Math.Max(longestGrowth, growingBatches);
            if (last.Gdi != start.Gdi || last.User != start.User)
                throw new InvalidOperationException("GDI or USER objects remain live after DLL unload.");
        }
        // Keep the entire trace for the comparison with a known leaking version.
        if (longestGrowth >= 8)
            throw new InvalidOperationException($"The process heap grew by over 4 KiB for {longestGrowth} consecutive batches.");
        if (last.Handles - start.Handles > 8 || last.Threads - start.Threads > 2)
            throw new InvalidOperationException("Check handle or thread growth after unload.");
        return 0;
    }
}
