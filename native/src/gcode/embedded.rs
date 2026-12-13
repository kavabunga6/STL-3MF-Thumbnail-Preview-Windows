//! PrusaSlicer, OrcaSlicer, Bambu Studio and Cura comment blocks.
//! Treat dimensions and byte counts in comments as hints only.
use crate::picture::{Decoder, MAX_PICTURES, Picture, valid_size};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

pub(super) fn best(head: &[u8], tail: &[u8]) -> Option<Picture> {
    let mut decoder = Decoder::default();
    let mut best: Option<Picture> = None;
    let mut encoded = Vec::new();
    let mut attempts = 0;
    for window in [head, tail] {
        // Most motion files have no block at all. Skip the line-by-line
        // pass when the begin keyword is absent, including mixed case.
        if !memchr::memchr2_iter(b'b', b'B', window).any(|i| {
            window[i..]
                .get(..5)
                .is_some_and(|w| w.eq_ignore_ascii_case(b"begin"))
        }) {
            continue;
        }
        let mut active = false;
        for line in window.split(|b| matches!(b, b'\r' | b'\n')) {
            let line = line.trim_ascii();
            if line.is_empty() {
                continue;
            }
            let Some(text) = line.strip_prefix(b";") else {
                active = false;
                continue;
            };
            let text = text.trim_ascii_start();
            match marker(text) {
                Some(Marker::Begin(valid)) => {
                    active = valid;
                    encoded.clear();
                }
                Some(Marker::End) if active => {
                    active = false;
                    attempts += 1;
                    if let Ok(bytes) = STANDARD
                        .decode(&encoded)
                        .or_else(|_| STANDARD_NO_PAD.decode(&encoded))
                        && let Some(pic) = decoder.decode(&bytes)
                        && best.as_ref().is_none_or(|old| pic.area() > old.area())
                    {
                        best = Some(pic);
                    }
                    if attempts >= MAX_PICTURES {
                        return best;
                    }
                }
                None if active => {
                    // Input is already bounded by the header/footer scan.
                    for chunk in text.split(u8::is_ascii_whitespace) {
                        encoded.extend_from_slice(chunk);
                    }
                }
                _ => (),
            }
        }
    }
    best
}

enum Marker {
    Begin(bool),
    End,
}

fn marker(line: &[u8]) -> Option<Marker> {
    if !matches!(line.first()?.to_ascii_lowercase(), b't' | b'p' | b'j') {
        return None;
    }
    let (name, rest) = word(line);
    if ![
        b"thumbnail".as_slice(),
        b"thumbnail_png",
        b"thumbnail_jpg",
        b"thumbnail_jpeg",
        b"png",
        b"jpg",
        b"jpeg",
    ]
    .iter()
    .any(|key| name.eq_ignore_ascii_case(key))
    {
        return None;
    }
    let (verb, rest) = word(rest);
    if verb.eq_ignore_ascii_case(b"end") {
        Some(Marker::End)
    } else if verb.eq_ignore_ascii_case(b"begin") {
        Some(Marker::Begin(
            dimensions(rest).is_some_and(|(x, y)| valid_size(x, y)),
        ))
    } else {
        None
    }
}

fn word(text: &[u8]) -> (&[u8], &[u8]) {
    let end = text
        .iter()
        .position(u8::is_ascii_whitespace)
        .unwrap_or(text.len());
    (&text[..end], text[end..].trim_ascii_start())
}

fn dimensions(text: &[u8]) -> Option<(u32, u32)> {
    fn number(text: &[u8]) -> Option<(u32, &[u8])> {
        let len = text.iter().take_while(|b| b.is_ascii_digit()).count();
        let value = std::str::from_utf8(&text[..len]).ok()?.parse().ok()?;
        Some((value, text[len..].trim_ascii_start()))
    }
    let (width, rest) = number(text)?;
    let [b'x' | b'X' | b'*', rest @ ..] = rest else {
        return None;
    };
    let (height, _) = number(rest.trim_ascii_start())?;
    Some((width, height))
}
