//! Random access limited to ZIP metadata and embedded pictures.
//! Never pass the apartment-bound stream to another thread.
use super::{BLOCK, Body, Input, Key, Pass, Preview, cache};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use windows::core::Result;

struct PartStream<'a> {
    fill: &'a mut dyn FnMut(&mut [u8]) -> Result<()>,
    seek: &'a mut dyn FnMut(usize) -> Result<()>,
    len: usize,
    pos: usize,
    budget: usize,
}

impl Read for PartStream<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let n = data.len().min(self.len - self.pos).min(BLOCK);
        if n == 0 {
            return Ok(0);
        }
        self.budget = self
            .budget
            .checked_sub(n)
            .ok_or_else(|| io::Error::other("3MF preview IO limit"))?;
        (self.fill)(&mut data[..n]).map_err(|_| io::Error::other("Cannot read 3MF part"))?;
        self.pos += n;
        Ok(n)
    }
}

impl Seek for PartStream<'_> {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let offset = match target {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => (self.len as u64).checked_add_signed(n),
            SeekFrom::Current(n) => (self.pos as u64).checked_add_signed(n),
        }
        .filter(|&n| n <= self.len as u64)
        .ok_or_else(|| io::Error::other("Invalid 3MF offset"))?;
        if offset != self.pos as u64 {
            (self.seek)(offset as usize)
                .map_err(|_| io::Error::other("Cannot seek in 3MF package"))?;
            self.pos = offset as usize;
        }
        Ok(offset)
    }
}

pub(super) fn picture(
    len: usize,
    pos: usize,
    pass: &Pass,
    fill: &mut dyn FnMut(&mut [u8]) -> Result<()>,
    seek: &mut dyn FnMut(usize) -> Result<()>,
) -> Option<Input> {
    let source = PartStream {
        fill,
        seek,
        len,
        pos,
        budget: 32 * 1024 * 1024,
    };
    let buffered = BufReader::with_capacity(32 * 1024, source);
    crate::three_mf::streamed_picture(buffered, len, |decoder, bytes| {
        // CRC32 alone is not a cache key. Always check the chosen part's
        // full bytes, even if the package metadata did not change.
        let digest = blake3::Hasher::new_derive_key("Explorer3DPreview 3MF thumbnail v1")
            .update(bytes)
            .finalize();
        let body = if matches!(pass,Pass::Probe(size) if cache::has_prefix(digest,*size)) {
            Body::Probe
        } else {
            Body::Ready(Preview::Picture(decoder.decode(bytes)?))
        };
        Some(Input {
            key: Key {
                digest,
                prefix: Some(digest),
            },
            body,
        })
    })
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picture::encoded;
    use std::{
        cell::Cell,
        io::{Cursor, Write},
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    #[test]
    fn large_package_seeks_to_the_picture_and_bounds_reads() {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .start_file(
                "Metadata/padding.bin",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
        archive.write_all(&vec![0; 4 * 1024 * 1024]).unwrap();
        archive
            .start_file("_rels/.rels", SimpleFileOptions::default())
            .unwrap();
        archive.write_all(br#"<Relationships><Relationship Type="test/metadata/thumbnail" Target="Parts/image.png"/></Relationships>"#).unwrap();
        archive
            .start_file("Parts/image.png", SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(&encoded(64, 64, [17, 23, 200, 255], false))
            .unwrap();
        let data = archive.finish().unwrap().into_inner();
        let pos = Cell::new(0);
        let mut total = 0;
        let result = super::super::read_ranges(
            data.len() as u64,
            Pass::Decode,
            |bytes| {
                assert!(bytes.len() <= BLOCK);
                let start = pos.get();
                let n = bytes.len().min(1023);
                bytes[..n].copy_from_slice(&data[start..start + n]);
                pos.set(start + n);
                total += n;
                Ok(n)
            },
            |to| {
                pos.set(to);
                Ok(())
            },
        )
        .unwrap();
        assert!(total < 512 * 1024, "Unexpected {total} bytes");
        let frame = result.body.decode().unwrap().unwrap().render(64).unwrap();
        assert_eq!(&frame[..4], &[200, 23, 17, 255]);
        assert_eq!(frame, crate::render(&data, 64).unwrap());
    }
}
