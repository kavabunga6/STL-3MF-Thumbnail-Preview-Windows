using System.Numerics;

namespace Explorer3DPreview.Mesh;

internal static class OffReader
{
    internal static MeshData Read(string path)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        return Read(stream);
    }

    internal static MeshData Read(Stream stream)
    {
        using var reader = new StreamReader(stream, leaveOpen: true);
        IEnumerable<string> Lines()
        {
            while (reader.ReadLine() is { } line) yield return line;
        }
        using var tokens = Lines()
            .Select(line => line.Split('#')[0])
            .SelectMany(line => line.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries))
            .GetEnumerator();
        string Next() => tokens.MoveNext() ? tokens.Current : throw new InvalidDataException("Неожиданный конец OFF.");
        if (!Next().Equals("OFF", StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("Отсутствует заголовок OFF.");
        int Count(int maximum)
        {
            if (!int.TryParse(Next(), out var value) || value < 0 || value > maximum)
                throw new InvalidDataException("Недопустимый размер элемента OFF.");
            return value;
        }

        // Even "0 0 0" needs five bytes. Cap initial reservations separately
        // so a truncated header cannot reserve the declared mesh in advance.
        var vertexCount = Count(MeshFactory.MaxTriangles * 3);
        var faceCount = Count(MeshFactory.MaxTriangles);
        if (stream.CanSeek && 5L * vertexCount + faceCount > stream.Length)
            throw new InvalidDataException("Заголовок OFF не соответствует размеру файла.");
        _ = Next();
        var vertices = new List<Vector3>(Math.Min(vertexCount, 4096));
        for (var i = 0; i < vertexCount; i++)
            vertices.Add(new Vector3(MeshFactory.ParseFloat(Next()), MeshFactory.ParseFloat(Next()), MeshFactory.ParseFloat(Next())));
        var triangles = new List<Triangle>();
        for (var i = 0; i < faceCount; i++)
        {
            var count = Count(MeshFactory.MaxTriangles - triangles.Count + 2);
            if (stream.CanSeek && 2L * count - 1 > stream.Length)
                throw new InvalidDataException("Грань OFF не соответствует размеру файла.");
            var indices = new List<int>(Math.Min(count, 64));
            for (var j = 0; j < count; j++) indices.Add(Count(vertexCount - 1));
            MeshFactory.AddFace(triangles, vertices, indices);
        }
        return new MeshData(triangles);
    }
}
