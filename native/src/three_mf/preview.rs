//! Prefer the OPC thumbnail link over the conventional slicer filenames.
//! Never resolve a reference outside this package or interpret it as a URL.
use super::{Archive, part_name};
use crate::picture::{Decoder, MAX_BYTES, MAX_PICTURES};
use std::io::{Read, Seek};

const DEFAULTS: &[&str] = &[
    "metadata/thumbnail.png",
    "metadata/thumbnail.jpg",
    "metadata/thumbnail.jpeg",
    "metadata/plate_1.png",
    "metadata/plate_1.jpg",
    "metadata/plate_1.jpeg",
    "thumbnails/thumbnail.png",
    "thumbnails/thumbnail.jpg",
    "thumbnails/thumbnail.jpeg",
    "metadata/plate_1_small.png",
];

pub(super) fn find<T>(
    archive: &mut Archive<impl Read + Seek>,
    targets: &[String],
    mut decode: impl FnMut(&mut Decoder, &[u8]) -> Option<T>,
) -> Option<T> {
    let mut candidates = Vec::new();
    for (index, name) in archive.file_names().enumerate() {
        let Ok(path) = part_name(name) else { continue };
        if let Some(rank) = targets
            .iter()
            .map(String::as_str)
            .chain(DEFAULTS.iter().copied())
            .position(|candidate| path == candidate)
        {
            candidates.push((rank, index));
        }
    }
    candidates.sort_unstable();
    let mut decoder = Decoder::default();
    let mut budget = 2 * MAX_BYTES;
    let mut bytes = Vec::new();
    for (_, index) in candidates.into_iter().take(MAX_PICTURES) {
        let Ok(file) = archive.by_index(index) else {
            continue;
        };
        let Ok(size) = usize::try_from(file.size()) else {
            continue;
        };
        if !(1..=MAX_BYTES.min(budget)).contains(&size) {
            continue;
        }
        budget -= size;
        bytes.clear();
        // One extra byte forces an EOF/CRC check and caps expansion even
        // when the declared size of a deflated entry is incorrect.
        bytes.try_reserve_exact(size + 1).ok()?;
        if file.take(size as u64 + 1).read_to_end(&mut bytes).ok() == Some(size)
            && let Some(picture) = decode(&mut decoder, &bytes)
        {
            return Some(picture);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::{Document, document, picture::encoded, render};
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for &(name, data) in parts {
            archive
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    #[test]
    fn opc_beats_metadata_even_without_a_readable_model() {
        let rels = br#"<r:Relationships xmlns:r="http://schemas.openxmlformats.org/package/2006/relationships">
          <r:Relationship Type="example/3dmodel" Target="/missing.model"/>
          <r:Relationship Type="example/metadata/thumbnail" Target="/Images/PR&#69;VIEW.jpg"/>
        </r:Relationships>"#;
        let green = encoded(64, 32, [20, 210, 14, 255], true);
        let red = encoded(64, 64, [240, 0, 0, 255], false);
        let bytes = zip(&[
            ("Metadata/thumbnail.png", &red),
            ("_rels/.rels", rels),
            ("images/preview.JPG", &green),
        ]);
        let pixels = render(&bytes, 64).unwrap();
        assert!(pixels[32 * 64 * 4 + 1].abs_diff(210) < 6);
        for name in [
            "METADATA/THUMBNAIL.PNG",
            "Metadata/plate_1.png",
            "Thumbnails/thumbnail.png",
            "Metadata/thumbnail.jpeg",
        ] {
            let bytes = zip(&[(name, &red)]);
            assert_eq!(&render(&bytes, 64).unwrap()[..4], &[0, 0, 240, 255]);
        }
    }

    #[test]
    fn ignores_external_and_broken_targets_and_falls_back_to_geometry() {
        let rels = br#"<Relationships>
          <Relationship Type="x/metadata/thumbnail" TargetMode="External" Target="ignore.png"/>
          <Relationship Type="x/metadata/thumbnail" Target="../ignore.png"/>
          <Relationship Type="x/metadata/thumbnail" Target="bad.png"/>
        </Relationships>"#;
        let red = encoded(32, 32, [250, 0, 0, 255], false);
        let green = encoded(32, 32, [0, 200, 0, 255], false);
        let bytes = zip(&[
            ("_rels/.rels", rels),
            ("ignore.png", &red),
            ("bad.png", b"bad"),
            ("Metadata/plate_1.png", &green),
        ]);
        assert_eq!(&render(&bytes, 32).unwrap()[..4], &[0, 200, 0, 255]);
        let mesh = br#"<model><resources><object id="1"><mesh><vertices>
            <vertex x="0" y="0" z="0"/><vertex x="2" y="0" z="0"/><vertex x="0" y="3" z="0"/>
            </vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources></model>"#;
        let bytes = zip(&[
            ("3D/main.model", mesh),
            ("Metadata/thumbnail.png", &red[..red.len() / 2]),
        ]);
        assert!(matches!(document(&bytes), Ok(Document::Mesh(_))));
        assert_eq!(
            render(&bytes, 64).unwrap(),
            render(&zip(&[("3D/main.model", mesh)]), 64).unwrap()
        );
    }
}
