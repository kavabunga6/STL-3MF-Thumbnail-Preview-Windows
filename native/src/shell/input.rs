//! Short IStream reads and binary records are independent boundaries.
//! Keep large STL, G-code and slicer thumbnails streaming even on a cache hit.
mod archive;
use super::{
    Deadline,
    cache::{self, Key, Pixels},
};
#[cfg(not(feature = "reference"))]
use crate::raster::large;
use crate::{Document, Face, Format, Preview, gcode, stl};
use windows::Win32::{
    Foundation::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY},
    System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET},
};
use windows::core::Result;

const MAX_INPUT: u64 = stl::MAX_BYTES as u64;
const BLOCK: usize = (128 * 1024 / stl::RECORD) * stl::RECORD;
const PIPELINE: usize = 2 * 1024 * 1024;

struct Input {
    key: Key,
    body: Body,
}
enum Pass {
    Probe(usize),
    Decode,
    #[cfg(not(feature = "reference"))]
    Paint(Box<large::Painter>),
}

enum Body {
    #[cfg(not(feature = "reference"))]
    Bounds(large::Survey),
    #[cfg(not(feature = "reference"))]
    Image(Vec<u8>),
    Document(Vec<u8>),
    Binary(Vec<Face>),
    Ready(Preview),
    Probe,
}

impl Body {
    fn decode(self) -> std::result::Result<Option<Preview>, &'static str> {
        match self {
            Self::Document(data) => crate::document(&data)?.prepare().map(Some),
            Self::Binary(faces) => Document::Mesh(faces).prepare().map(Some),
            Self::Ready(preview) => Ok(Some(preview)),
            Self::Probe => Ok(None),
            #[cfg(not(feature = "reference"))]
            Self::Bounds(_) | Self::Image(_) => Err("Invalid stream phase"),
        }
    }
}

fn read_stream(stream: &IStream, pass: Pass, deadline: Deadline) -> Result<Input> {
    // An apartment-owned stream must stay on the calling thread. Stop at
    // every COM boundary, including the final short read and retry passes.
    let check = || {
        deadline
            .check()
            .map_err(|_| windows::core::Error::from(E_FAIL))
    };
    check()?;
    let mut stat = STATSTG::default();
    // SAFETY: STATFLAG_NONAME requests no allocation. Verify the rewind.
    unsafe {
        let mut actual = u64::MAX;
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        check()?;
        stream.Seek(0, STREAM_SEEK_SET, Some(&mut actual))?;
        if actual != 0 {
            return Err(E_FAIL.into());
        }
    }
    read_ranges(
        stat.cbSize,
        pass,
        |block| {
            check()?;
            let mut count = 0;
            // SAFETY: block is writable, no larger than BLOCK, and fits a u32.
            unsafe {
                stream
                    .Read(
                        block.as_mut_ptr().cast(),
                        block.len() as u32,
                        Some(&mut count),
                    )
                    .ok()?;
            }
            check()?;
            Ok(count as usize)
        },
        |offset| {
            check()?;
            let mut actual = u64::MAX;
            // SAFETY: absolute positions are within the bounded input. All
            // access to the IStream stays on the calling COM apartment.
            unsafe {
                stream.Seek(offset as i64, STREAM_SEEK_SET, Some(&mut actual))?;
            }
            check()?;
            if actual != offset as u64 {
                return Err(E_FAIL.into());
            }
            Ok(())
        },
    )
}

pub(super) fn thumbnail(stream: &IStream, size: usize) -> Result<Pixels> {
    // When the leading block of a binary STL matches, hash the rest without
    // building a mesh. A different tail or an eviction triggers a fresh read.
    let deadline = Deadline::new();
    thumbnail_with(size, deadline, |pass| read_stream(stream, pass, deadline))
}

fn thumbnail_with(
    size: usize,
    deadline: Deadline,
    mut fetch: impl FnMut(Pass) -> Result<Input>,
) -> Result<Pixels> {
    for pass in [Pass::Probe(size), Pass::Decode] {
        deadline.check().map_err(|_| E_FAIL)?;
        let input = fetch(pass)?;
        deadline.check().map_err(|_| E_FAIL)?;
        if let Body::Document(bytes) = &input.body {
            let format = Format::detect(bytes, bytes.len());
            if format == Format::Step || bytes.len() >= 8 * 1024 * 1024 {
                return cache::isolated(input.key, size, bytes, deadline)
                    .map_err(|_| E_FAIL.into());
            }
        }
        #[cfg(not(feature = "reference"))]
        if let Body::Bounds(bounds) = input.body {
            // Do not hold a cache lock across the second IStream pass.
            let painter = bounds.start(size).map_err(|_| E_FAIL)?;
            let image = fetch(Pass::Paint(Box::new(painter)))?;
            deadline.check().map_err(|_| E_FAIL)?;
            if image.key != input.key {
                return Err(E_FAIL.into());
            }
            let Body::Image(bytes) = image.body else {
                return Err(E_FAIL.into());
            };
            return Ok(cache::save_frame(image.key, size, bytes));
        }
        if let Some(frame) =
            cache::render(input.key, size, deadline, || input.body.decode()).map_err(|_| E_FAIL)?
        {
            return Ok(frame);
        }
    }
    Err(E_FAIL.into())
}

// Keep IStream on the caller's apartment. A short-lived worker can decode
// the previous block while we read and hash the next. Exactly three buffers
// circulate, and closing either channel wakes the peer on any error.
fn pump<T: Send>(
    mut state: T,
    push: impl Fn(&mut T, &[u8]) -> std::result::Result<(), &'static str> + Send,
    mut data: Vec<u8>,
    mut next: impl FnMut(&mut Vec<u8>) -> Result<bool>,
) -> Result<T> {
    std::thread::scope(|scope| {
        let (ready, records) = std::sync::mpsc::sync_channel::<Vec<u8>>(3);
        let (recycle, free) = std::sync::mpsc::sync_channel(3);
        for _ in 0..2 {
            recycle.send(vec![0; BLOCK]).map_err(|_| E_FAIL)?;
        }
        let worker = std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                for block in records {
                    push(&mut state, &block)?;
                    if recycle.send(block).is_err() {
                        break;
                    }
                }
                Ok::<_, &'static str>(state)
            })
            .map_err(|_| E_OUTOFMEMORY)?;
        loop {
            ready.send(data).map_err(|_| E_FAIL)?;
            data = free.recv().map_err(|_| E_FAIL)?;
            if !next(&mut data)? {
                break;
            }
        }
        drop(ready);
        worker
            .join()
            .map_err(|_| E_FAIL)?
            .map_err(|_| E_FAIL.into())
    })
}

#[cfg(test)]
fn read_blocks(
    len: u64,
    pass: Pass,
    read: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<Input> {
    read_ranges(len, pass, read, |_| Err(E_FAIL.into()))
}

fn read_ranges(
    len: u64,
    pass: Pass,
    mut read: impl FnMut(&mut [u8]) -> Result<usize>,
    mut seek: impl FnMut(usize) -> Result<()>,
) -> Result<Input> {
    if !(6..=MAX_INPUT).contains(&len) {
        return Err(E_INVALIDARG.into());
    }
    let len = len as usize;
    let mut fill = |mut block: &mut [u8]| -> Result<()> {
        // S_FALSE with bytes read is valid. Complete this block even when
        // IStream::Read stopped midway through a float or the count header.
        while !block.is_empty() {
            let n = read(block)?;
            if n == 0 || n > block.len() {
                return Err(E_FAIL.into());
            }
            block = &mut block[n..];
        }
        Ok(())
    };
    let mut header = [0; stl::HEADER];
    let prefix = len.min(stl::HEADER);
    fill(&mut header[..prefix])?;

    let mut data = Vec::new();
    let format = Format::detect(&header[..prefix], len);
    if len > format.limit() {
        return Err(E_INVALIDARG.into());
    }
    if format == Format::ThreeMf && len >= 1024 * 1024 {
        if let Some(input) = archive::picture(len, prefix, &pass, &mut fill, &mut seek) {
            return Ok(input);
        }
        // Never buffer a large project just because it has no usable image.
        if len > crate::three_mf::MAX_GEOMETRY_FILE {
            return Err(E_INVALIDARG.into());
        }
        seek(prefix)?;
    }
    if format == Format::Gcode && len > gcode::HEAD + gcode::TAIL {
        return read_gcode(&header, len, pass, fill, seek);
    }
    if let Format::BinaryStl(count) = format {
        if count == 0 {
            return Err(E_INVALIDARG.into());
        }
        #[cfg(feature = "reference")]
        if count > crate::mesh::MAX_FACES {
            return Err(E_INVALIDARG.into());
        }
        let mut remaining = len - stl::HEADER;
        let capacity = remaining.min(BLOCK);
        data.try_reserve_exact(capacity)
            .map_err(|_| E_OUTOFMEMORY)?;
        data.resize(capacity, 0);
        let mut hash = blake3::Hasher::new();
        hash.update(&header);
        fill(&mut data)?;
        hash.update(&data);
        let prefix = hash.finalize();
        let probe = matches!(pass, Pass::Probe(size) if cache::has_prefix(prefix, size));
        remaining -= data.len();
        let mut next = |block: &mut Vec<u8>| -> Result<bool> {
            if remaining == 0 {
                return Ok(false);
            }
            block.truncate(remaining);
            fill(block)?;
            hash.update(block);
            remaining -= block.len();
            Ok(true)
        };
        let body = match pass {
            _ if probe => {
                while next(&mut data)? {}
                Body::Probe
            }
            #[cfg(not(feature = "reference"))]
            Pass::Paint(painter) => {
                let frame = pump(*painter, large::Painter::extend, data, next)?;
                Body::Image(frame.finish().map_err(|_| E_FAIL)?)
            }
            #[cfg(not(feature = "reference"))]
            _ if count > stl::RESIDENT_LIMIT => {
                let survey = large::Survey::new(&data).map_err(|_| E_FAIL)?;
                Body::Bounds(pump(survey, large::Survey::extend, data, next)?)
            }
            _ => {
                let mut mesh = stl::Mesh::binary(count).map_err(|_| E_OUTOFMEMORY)?;
                if len >= PIPELINE {
                    mesh = pump(mesh, stl::Mesh::push_records, data, next)?;
                } else {
                    loop {
                        mesh.push_records(&data).map_err(|_| E_FAIL)?;
                        if !next(&mut data)? {
                            break;
                        }
                    }
                }
                Body::Binary(mesh.finish().map_err(|_| E_FAIL)?)
            }
        };
        return Ok(Input {
            key: Key {
                digest: hash.finalize(),
                prefix: Some(prefix),
            },
            body,
        });
    }
    data.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    data.extend_from_slice(&header[..prefix]);
    data.resize(len, 0);
    for block in data[prefix..].chunks_mut(BLOCK) {
        fill(block)?;
    }
    Ok(Input {
        key: Key {
            digest: blake3::hash(&data),
            prefix: None,
        },
        body: Body::Document(data),
    })
}

// The selected embedded image is a pure function of the two windows. Key it
// separately from full toolpaths so edits in the middle cannot reuse old paths.
fn read_gcode(
    header: &[u8],
    len: usize,
    pass: Pass,
    mut fill: impl FnMut(&mut [u8]) -> Result<()>,
    mut seek: impl FnMut(usize) -> Result<()>,
) -> Result<Input> {
    let mut head = vec![0; gcode::HEAD];
    head[..header.len()].copy_from_slice(header);
    for block in head[header.len()..].chunks_mut(BLOCK) {
        fill(block)?;
    }
    let mut tail = vec![0; gcode::TAIL];
    seek(len - gcode::TAIL)?;
    for block in tail.chunks_mut(BLOCK) {
        fill(block)?;
    }

    let mut hash = blake3::Hasher::new();
    hash.update(&head);
    let prefix = hash.finalize();
    let mut windows = blake3::Hasher::new_derive_key("Explorer3DPreview G-code image windows v1");
    windows
        .update(&(len as u64).to_le_bytes())
        .update(prefix.as_bytes())
        .update(&tail);
    let digest = windows.finalize();
    let key = Key {
        digest,
        prefix: Some(digest),
    };
    if matches!(pass, Pass::Probe(size) if cache::has_prefix(digest,size)) {
        return Ok(Input {
            key,
            body: Body::Probe,
        });
    }
    // A cached toolpath for exactly these windows also tells us there
    // was no usable image. Still hash the middle before returning any path.
    let prefix = blake3::Hasher::new_derive_key("Explorer3DPreview G-code path windows v1")
        .update(digest.as_bytes())
        .finalize();
    let probe_path = matches!(pass,Pass::Probe(size) if cache::has_prefix(prefix,size));
    if !probe_path && let Some(pic) = gcode::picture(&head, &tail) {
        return Ok(Input {
            key,
            body: Body::Ready(Preview::Picture(pic)),
        });
    }

    // Only the middle is still unread. Feed head, middle and footer exactly
    // once, in order, while hashing the full stream for path cache validation.
    seek(gcode::HEAD)?;
    let mut remaining = len - gcode::HEAD - gcode::TAIL;
    let mut next = |block: &mut Vec<u8>| -> Result<bool> {
        if remaining == 0 {
            return Ok(false);
        }
        block.truncate(BLOCK.min(remaining));
        fill(block)?;
        hash.update(block);
        remaining -= block.len();
        Ok(true)
    };
    let body = if probe_path {
        while next(&mut head)? {}
        Body::Probe
    } else {
        let mut parser = pump(gcode::Parser::default(), gcode::Parser::extend, head, next)?;
        parser.extend(&tail).map_err(|_| E_FAIL)?;
        Body::Ready(Preview::Toolpath(parser.finish().map_err(|_| E_FAIL)?))
    };
    hash.update(&tail);
    Ok(Input {
        key: Key {
            digest: hash.finalize(),
            prefix: Some(prefix),
        },
        body,
    })
}

// Run inside the single lifetime test so no other test can clear the global
// cache between the read, mutation and eviction assertions.
#[cfg(test)]
pub(super) fn check_mutations() -> Result<()> {
    use windows::Win32::UI::Shell::SHCreateMemStream;
    let count = BLOCK / stl::RECORD + 1;
    let mut bytes = vec![0; stl::HEADER + count * stl::RECORD];
    bytes[80..84].copy_from_slice(&(count as u32).to_le_bytes());
    // The final record carries the only visible triangle. The first
    // block and the input length remain identical through all changes.
    let last = stl::HEADER + BLOCK;
    bytes[last + 24..last + 28].copy_from_slice(&1f32.to_le_bytes());
    bytes[last + 40..last + 44].copy_from_slice(&1f32.to_le_bytes());
    let frame = |bytes: &[u8], size| {
        // SAFETY: SHCreateMemStream copies the entire valid slice.
        let stream = unsafe { SHCreateMemStream(Some(bytes)) }.ok_or(E_FAIL)?;
        thumbnail(&stream, size)
    };
    let first = frame(&bytes, 128)?;
    assert!(std::sync::Arc::ptr_eq(&first, &frame(&bytes, 128)?));
    bytes[last + 24..last + 28].copy_from_slice(&3f32.to_le_bytes());
    let next = frame(&bytes, 128)?;
    assert_ne!(*first, *next);
    assert_eq!(*next, crate::render(&bytes, 128).unwrap());
    assert_eq!(*frame(&bytes, 96)?, crate::render(&bytes, 96).unwrap());
    bytes[last + 24..last + 28].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(frame(&bytes, 128).is_err());

    // Identical head, footer and length. A mutable middle must invalidate
    // a path hit, including on the size-independent scene cache.
    let mut code = vec![b'\n'; gcode::HEAD + gcode::TAIL + BLOCK + 25];
    code[..4].copy_from_slice(b"M83\n");
    let offset = gcode::HEAD + 10;
    let moves = b"G1X12E1\nG1Y20E1\n";
    code[offset..offset + moves.len()].copy_from_slice(moves);
    let before = frame(&code, 64)?;
    assert!(std::sync::Arc::ptr_eq(&before, &frame(&code, 64)?));
    code[offset + 3] = b'5';
    let after = frame(&code, 64)?;
    assert_ne!(*before, *after);
    assert_eq!(*after, crate::render(&code, 64).unwrap());
    assert_eq!(*frame(&code, 128)?, crate::render(&code, 128).unwrap());

    #[cfg(not(feature = "reference"))]
    for count in [stl::RESIDENT_LIMIT, stl::RESIDENT_LIMIT + 1] {
        let mut bytes = vec![0; stl::HEADER + count * stl::RECORD];
        bytes[80..84].copy_from_slice(&(count as u32).to_le_bytes());
        let last = bytes.len() - stl::RECORD;
        bytes[last + 24..last + 28].copy_from_slice(&1f32.to_le_bytes());
        bytes[last + 40..last + 44].copy_from_slice(&1f32.to_le_bytes());
        let at_limit = frame(&bytes, 128)?;
        assert_eq!(*at_limit, *first);
        assert!(std::sync::Arc::ptr_eq(&at_limit, &frame(&bytes, 128)?));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn streamed(input: &[u8], declared: usize, max_read: usize) -> Result<Vec<Face>> {
        let mut bytes = input;
        match read_blocks(declared as u64, Pass::Decode, |buf| {
            assert!(buf.len() <= BLOCK);
            let n = buf.len().min(max_read).min(bytes.len());
            buf[..n].copy_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            Ok(n)
        })?
        .body
        {
            Body::Binary(faces) => Ok(faces),
            Body::Document(bytes) => crate::decode(&bytes).map_err(|_| E_FAIL.into()),
            _ => Err(E_FAIL.into()),
        }
    }

    #[cfg(not(feature = "reference"))]
    #[test]
    fn large_stream_fails_if_it_changes_between_passes() {
        let key = |n| Key {
            digest: blake3::hash(&[n]),
            prefix: None,
        };
        let mut record = [0; stl::RECORD];
        record[24..28].copy_from_slice(&1f32.to_le_bytes());
        record[40..44].copy_from_slice(&1f32.to_le_bytes());
        let mut reads = 0;
        let result = thumbnail_with(64, Deadline::new(), |pass| {
            reads += 1;
            let body = if let Pass::Paint(mut painter) = pass {
                painter.extend(&record).unwrap();
                Body::Image(painter.finish().unwrap())
            } else {
                let mut bounds = large::Survey::new(&record).unwrap();
                bounds.extend(&record).unwrap();
                Body::Bounds(bounds)
            };
            Ok(Input {
                key: key(reads),
                body,
            })
        });
        assert!(result.is_err());
        assert_eq!(reads, 2);
    }

    #[test]
    fn embedded_gcode_reads_only_the_windows_even_with_short_reads() {
        use crate::gcode::tests::comment;
        use std::cell::Cell;
        let mut data = vec![b'\n'; gcode::HEAD + gcode::TAIL + 4 * BLOCK];
        let head = comment("thumbnail", 32, 32, [201, 0, 0, 255], false);
        let footer = comment("jpg", 64, 64, [10, 220, 15, 255], true);
        data[..head.len()].copy_from_slice(head.as_bytes());
        let index = data.len() - footer.len();
        data[index..].copy_from_slice(footer.as_bytes());
        let offset = Cell::new(0);
        let mut read = 0;
        let input = read_ranges(
            data.len() as u64,
            Pass::Decode,
            |buffer| {
                assert!(buffer.len() <= BLOCK);
                let n = 997.min(buffer.len());
                let start = offset.get();
                buffer[..n].copy_from_slice(&data[start..start + n]);
                offset.set(start + n);
                read += n;
                Ok(n)
            },
            |to| {
                offset.set(to);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(read, gcode::HEAD + gcode::TAIL);
        let actual = input.body.decode().unwrap().unwrap().render(64).unwrap();
        assert_eq!(actual, crate::render(&data, 64).unwrap());
        assert!(actual[1].abs_diff(220) < 6);
        assert!(
            read_ranges(
                data.len() as u64,
                Pass::Decode,
                |buffer| {
                    buffer.fill(b';');
                    Ok(buffer.len())
                },
                |_| Err(E_FAIL.into())
            )
            .is_err()
        );
    }

    #[test]
    fn binary_records_cross_short_reads_and_block_boundaries() {
        let per_block = BLOCK / stl::RECORD;
        for count in [
            1,
            per_block - 1,
            per_block,
            per_block + 1,
            2 * per_block + 3,
            PIPELINE / stl::RECORD + 1,
        ] {
            let mut data = vec![0; stl::HEADER + count * stl::RECORD];
            data[..5].copy_from_slice(b"solid");
            data[80..84].copy_from_slice(&(count as u32).to_le_bytes());
            let (records, _) = data[stl::HEADER..].as_chunks_mut::<{ stl::RECORD }>();
            for (i, face) in records.iter_mut().enumerate() {
                face[12..16].copy_from_slice(&(i as f32).to_le_bytes());
                face[28..32].copy_from_slice(&1.0_f32.to_le_bytes());
                face[44..48].copy_from_slice(&1.0_f32.to_le_bytes());
            }
            let expected = stl::read(&data).unwrap();
            for step in [3, 777, BLOCK] {
                assert_eq!(streamed(&data, data.len(), step).unwrap(), expected);
            }
            for cut in [82, data.len() - 1] {
                assert!(streamed(&data[..cut], data.len(), 37).is_err());
            }
            let last = data.len() - stl::RECORD + 12;
            data[last..last + 4].copy_from_slice(&f32::NAN.to_le_bytes());
            assert!(streamed(&data, data.len(), BLOCK).is_err());
        }
    }

    #[test]
    fn identifies_meshes_from_short_stream_reads_without_file_names() {
        let obj = b"\xef\xbb\xbf# triangle\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
        let ply = b"ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\n\
            property float z\nelement face 1\nproperty list uchar int vertex_indices\n\
            end_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n";
        let step = b"ISO-10303-21; HEADER; ENDSEC; DATA;
            #1=COORDINATES_LIST('',3,((0.,0.,0.),(1.,0.,0.),(0.,1.,0.)));
            #2=TRIANGULATED_SURFACE_SET('',#1,3,(),(),((1,2,3)));
            ENDSEC; END-ISO-10303-21;";
        let expected = crate::decode(obj).unwrap();
        for data in [obj.as_slice(), ply.as_slice(), step.as_slice()] {
            assert_eq!(streamed(data, data.len(), 3).unwrap(), expected);
            assert!(streamed(data, data.len() + 1, 3).is_err());
        }
    }

    #[test]
    fn expired_request_performs_no_io() {
        let expired = Deadline(std::time::Instant::now());
        for size in [32, 64, 256, 512, 1024] {
            let result = thumbnail_with(size, expired, |_| panic!("read after deadline"));
            assert!(result.is_err());
        }
    }

    #[test]
    fn short_reads_and_bounds() {
        let ascii = format!(
            "solid {}\nfacet normal 0 0 1 outer loop\n\
            vertex 0 0 0 vertex 1 0 0 vertex 0 1 0 endloop endfacet\nendsolid\n",
            "a".repeat(BLOCK)
        );
        let data = ascii.as_bytes();
        assert_eq!(
            streamed(data, data.len(), 7).unwrap(),
            stl::read(data).unwrap()
        );
        assert!(streamed(&data[..12], 12, 3).is_err());
        for size in [0, MAX_INPUT + 1, u64::MAX] {
            assert!(read_blocks(size, Pass::Decode, |_| panic!("unexpected allocation")).is_err());
        }
        assert!(read_blocks(12, Pass::Decode, |_| Ok(0)).is_err());
        assert!(read_blocks(12, Pass::Decode, |_| Ok(13)).is_err());
        assert!(read_blocks(12, Pass::Decode, |_| Err(E_FAIL.into())).is_err());
    }
}
