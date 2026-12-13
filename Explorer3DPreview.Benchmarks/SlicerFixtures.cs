using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO.Compression;
using System.Text;

namespace Explorer3DPreview.Benchmarks;

internal static partial class Fixtures
{
    // An opt-in suite. All inputs are synthetic, including the two files
    // with padding for measuring random access to a large document.
    internal static void CreateSlicerFiles(string directory)
    {
        if (Directory.Exists(directory) && Directory.EnumerateFileSystemEntries(directory).Any())
            throw new IOException("The slicer fixture directory must be empty.");
        Directory.CreateDirectory(directory);
        string FileAt(string name) => Path.Combine(directory, name);
        var png = TubeImage(512, false);
        var jpeg = TubeImage(256, true);
        var small = TubeImage(32, false);
        File.WriteAllBytes(FileAt("original.png"), png);
        File.WriteAllBytes(FileAt("original.jpg"), jpeg);

        void Package(string name, string? thumbnail, byte[]? image, bool link = false, int padding = 0)
        {
            var path = FileAt(name + ".3mf");
            WriteGrid(path, 300, tube: true);
            if (thumbnail is null) return;
            using var zip = ZipFile.Open(path, ZipArchiveMode.Update);
            void Part(string part, byte[] data)
            {
                var entry = zip.CreateEntry(part, CompressionLevel.NoCompression);
                entry.LastWriteTime = new DateTimeOffset(2000, 1, 1, 0, 0, 0, TimeSpan.Zero);
                using var output = entry.Open();
                output.Write(data);
            }
            if (padding > 0) Part("Metadata/padding.bin", new byte[padding]);
            if (link)
            {
                Part("_rels/.rels", Encoding.UTF8.GetBytes("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">" +
                    "<Relationship Id=\"1\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail\" " +
                    $"Target=\"/{thumbnail}\"/></Relationships>"));
                Part("Metadata/thumbnail.png", small);
            }
            Part(thumbnail, image!);
        }
        Package("mesh", null, null);
        Package("plate", "Metadata/plate_1.png", png);
        Package("opc", "Pictures/custom.jpg", jpeg, true);
        Package("broken", "Metadata/thumbnail.png", png[..100]);
        Package("padded", "Metadata/thumbnail.png", png, padding: 80 << 20);

        const string prime = "G90\nM83\nG1 X2 Y2 Z0.3\nG1 X60 Y2 E2\nG1 X60 Y2.4 E0.1\nG1 X2 Y2.4 E2\n";
        static string Wall(int w, int h)
        {
            var text = new StringBuilder("G90\nM83\n");
            for (var layer = 1; layer <= 40; ++layer)
            {
                text.Append(FormattableString.Invariant($"G1 Z{layer * 0.2:F2}\nG1 X100 Y100\n"));
                text.Append($"G1 X{100 + w} Y100 E1\nG1 X{100 + w} Y{100 + h} E1\nG1 X100 Y{100 + h} E1\nG1 X100 Y100 E1\n");
            }
            return text.ToString();
        }
        static string Block(string marker, int size, byte[] data)
        {
            var code = Convert.ToBase64String(data, Base64FormattingOptions.InsertLineBreaks);
            return $"; {marker} begin {size}x{size} {code.Replace("\r\n", "").Length}\n; " +
                code.Replace("\r\n", "\n; ") + $"\n; {marker} end\n";
        }

        void Write(string name, string text) => File.WriteAllText(FileAt(name), text, Encoding.ASCII);
        Write("square.gcode", Wall(20, 20));
        Write("prime.gcode", prime + Wall(20, 20));
        Write("thin.gco", prime + Wall(100, 1));
        string arcs = "G90\nM83\nG1 X110 Y100 Z0.2\n" +
            string.Concat(Enumerable.Range(1, 80).Select(i => FormattableString.Invariant($"G1 Z{i * 0.2:F2}\nG3 I-10 J0 E1\n")));
        Write("circle.gcode", arcs);
        Write("arcs.gcode", prime + arcs);
        WriteTower(FileAt("tube.gcode"));
        var tube = File.ReadAllText(FileAt("tube.gcode"));
        var full = Block("thumbnail", 512, png);
        var tiny = Block("thumbnail", 32, small);
        var jpg = Block("thumbnail_JPG", 256, jpeg);
        Write("preview.gcode", tiny + full + tube);
        Write("footer.gco", tube + jpg);
        Write("invalid.gcode", "; thumbnail begin 9999999999999999999999999x256 10\n; !!!!\n; thumbnail end\n" + tube);
        // Keep the 1.4 detector able to see the motion commands at the start.
        using (var large = new StreamWriter(FileAt("padded.gcode"), false, Encoding.ASCII, 65536))
        {
            large.Write(tiny);
            large.Write(tube);
            var comment = ";" + new string(' ', 1022) + "\n";
            for (int i = 0; i < 96 * 1024; ++i) large.Write(comment);
            large.Write(jpg);
        }
        foreach (var file in Directory.EnumerateFiles(directory))
            File.SetAttributes(file, File.GetAttributes(file) | FileAttributes.ReadOnly);
        Console.WriteLine($"Generated {Directory.EnumerateFiles(directory).Count()} slicer fixtures in {directory}.");
    }

    private static byte[] TubeImage(int size, bool jpeg)
    {
        using var bitmap = new Bitmap(size, size);
        using (var g = Graphics.FromImage(bitmap))
        {
            g.Clear(jpeg ? Color.White : Color.Transparent);
            g.ScaleTransform(size / 512f, size / 512f);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            using var body = new GraphicsPath();
            body.AddArc(72, 236, 368, 214, 0, 180);
            body.AddArc(72, 62, 368, 214, 180, 180);
            body.CloseFigure();
            using var outside = new LinearGradientBrush(new Point(72, 0), new Point(440, 0), Color.DarkOrange, Color.Sienna);
            outside.InterpolationColors = new ColorBlend
            {
                Colors = new[] { Color.FromArgb(196, 67, 16), Color.FromArgb(255, 172, 46), Color.FromArgb(239, 110, 24), Color.FromArgb(132, 41, 20) },
                Positions = new[] { 0f, 0.28f, 0.63f, 1f }
            };
            g.FillPath(outside, body);
            using var layer = new Pen(Color.FromArgb(52, 104, 43, 12), 1);
            for (var y = 65; y < 236; y += 4) g.DrawArc(layer, 72, y, 368, 214, 0, 180);
            g.FillEllipse(Brushes.Moccasin, 72, 62, 368, 214);
            using var inside = new LinearGradientBrush(new Point(80, 0), new Point(432, 0), Color.FromArgb(100, 34, 11), Color.FromArgb(235, 130, 38));
            g.FillEllipse(inside, 80, 69, 352, 200);
        }
        using var stream = new MemoryStream();
        bitmap.Save(stream, jpeg ? ImageFormat.Jpeg : ImageFormat.Png);
        return stream.ToArray();
    }
}
