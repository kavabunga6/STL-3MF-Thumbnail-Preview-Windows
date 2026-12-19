using System.Diagnostics;
using System.Runtime.InteropServices.ComTypes;

namespace Explorer3DPreview.Shell;

internal sealed class ComReadStream : Stream
{
    private const int BufferSize = 64 * 1024;
    private readonly IStream _stream;
    private readonly long _deadline;

    private void CheckDeadline()
    {
        if (Stopwatch.GetTimestamp() >= _deadline) throw new IOException("Shell stream read timed out.");
    }
    private readonly byte[] _buffer;
    private long _position;
    private long _bufferStart;
    private int _bufferLength;

    internal ComReadStream(IStream stream) : this(stream, Stopwatch.GetTimestamp() + 8 * Stopwatch.Frequency) { }

    internal ComReadStream(IStream stream, long deadline)
    {
        _deadline = deadline;
        CheckDeadline();
        _stream = stream;
        stream.Stat(out var stat, 1);
        CheckDeadline();
        if (stat.cbSize < 0) throw new IOException("Invalid Shell stream size.");
        Length = stat.cbSize;
        _buffer = new byte[(int)Math.Min(BufferSize, Length)];
        _position = _bufferStart = SeekSource(0, SeekOrigin.Current);
    }

    public override bool CanRead => true;
    public override bool CanSeek => true;
    public override bool CanWrite => false;
    public override long Length { get; }

    public override long Position
    {
        get => _position;
        set => Seek(value, SeekOrigin.Begin);
    }

    public override int Read(byte[] buffer, int offset, int count)
    {
        ValidateBufferArguments(buffer, offset, count);
        return Read(buffer.AsSpan(offset, count));
    }

    public override int Read(Span<byte> destination)
    {
        var total = 0;
        while (total < destination.Length && _position < Length)
        {
            if (_position < _bufferStart || _position >= _bufferStart + _bufferLength)
            {
                Refill();
                if (_bufferLength == 0) break;
            }
            var index = (int)(_position - _bufferStart);
            var count = Math.Min(_bufferLength - index, destination.Length - total);
            _buffer.AsSpan(index, count).CopyTo(destination[total..]);
            total += count;
            _position += count;
        }
        return total;
    }

    public override int ReadByte()
    {
        Span<byte> value = stackalloc byte[1];
        return Read(value) == 1 ? value[0] : -1;
    }

    private unsafe void Refill()
    {
        // The COM cursor stays at the end of the buffer while STL sampling skips records locally.
        if (_position != _bufferStart + _bufferLength && SeekSource(_position, SeekOrigin.Begin) != _position)
            throw new IOException("Shell stream did not seek to the requested position.");
        _bufferStart = _position;
        _bufferLength = 0;
        var count = (int)Math.Min(_buffer.Length, Length - _position);
        // IStream::Read writes a ULONG synchronously. A local avoids one
        // unmanaged allocation on every refill, including short reads.
        var read = 0;
        CheckDeadline();
        _stream.Read(_buffer, count, (IntPtr)(&read));
        CheckDeadline();
        if ((uint)read > (uint)count) throw new IOException("Invalid Shell stream read count.");
        _bufferLength = read;
    }

    public override long Seek(long offset, SeekOrigin origin)
    {
        var start = origin switch
        {
            SeekOrigin.Begin => 0L,
            SeekOrigin.Current => _position,
            SeekOrigin.End => Length,
            _ => throw new ArgumentOutOfRangeException(nameof(origin))
        };
        if (offset < -start || offset > long.MaxValue - start)
            throw new IOException("Invalid stream position.");
        return _position = start + offset;
    }

    private unsafe long SeekSource(long offset, SeekOrigin origin)
    {
        long position = -1;
        CheckDeadline();
        _stream.Seek(offset, (int)origin, (IntPtr)(&position));
        CheckDeadline();
        if (position < 0) throw new IOException("Invalid Shell stream position.");
        return position;
    }

    public override void Flush() { }
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
}
