use super::*;

#[test]
fn fits_tiny_paths() {
    let data = b"M83\nG1 X0.1 E1";
    for size in [32, 64, 127, 256, 512, 1024] {
        let frame = crate::render(data, size as u32).unwrap();
        assert_eq!(frame.len(), size * size * 4);
        let mut ink = 0;
        for (i, p) in frame.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(p[3], 255);
            if p[0].saturating_sub(p[2]) > 40 {
                ink += 1;
                assert!((1..size - 1).contains(&(i % size)));
                assert!((1..size - 1).contains(&(i / size)));
            }
        }
        assert!(ink > size);
    }
}

use crate::{picture::encoded, render};
use base64::{Engine, engine::general_purpose::STANDARD};

pub(crate) fn comment(name: &str, w: u32, h: u32, color: [u8; 4], jpeg: bool) -> String {
    let code = STANDARD.encode(encoded(w, h, color, jpeg));
    let mut text = format!("; {name} begin {w} X {h} {}\r\n", code.len());
    for bytes in code.as_bytes().chunks(72) {
        text.push_str(";\t");
        text.push_str(std::str::from_utf8(bytes).unwrap());
        text.push_str("\r\n");
    }
    text + &format!("; {name} end\r\n")
}

#[test]
fn selects_largest_real_image_and_recovers_after_bad_blocks() {
    let small =
        comment("ThUmBnAiL", 16, 16, [231, 8, 7, 255], false).replace("16 X 16", "2000*2000");
    let big = comment("thumbnail_JPG", 48, 32, [8, 221, 6, 255], true);
    let broken = "; thumbnail begin 256x256 13\n; !!bad!!\n; thumbnail end\n";
    let blank = comment("thumbnail_png", 96, 96, [1, 1, 1, 0], false);
    let data = format!("\u{feff}; made by a slicer\n{broken}{small}{big}{blank}{broken}G1X4E1\n");
    let frame = render(data.as_bytes(), 64).unwrap();
    assert!(frame[32 * 64 * 4 + 1].abs_diff(221) < 5);
    for marker in ["png", "JPG", "jpeg", "thumbnail_png", "thumbnail_jpeg"] {
        let block = comment(marker, 32, 32, [245, 0, 10, 255], false).replace("32 X 32", "32*32");
        assert_eq!(
            &render(block.as_bytes(), 32).unwrap()[..4],
            &[10, 0, 245, 255]
        );
    }
}

#[test]
fn malformed_titles_missing_end_and_qoi_use_toolpaths() {
    let path = "M83\nG1 X22 E1\n";
    let reference = render(path.as_bytes(), 64).unwrap();
    let red = comment("thumbnail", 32, 32, [234, 0, 0, 255], false);
    for invalid in [
        red.replace("32 X 32", "999999999999999999999999x5"),
        red.replace("32 X 32", "8000x8000"),
        red.replace("thumbnail", "thumbnail_QOI"),
        red.replace("; thumbnail end", ";"),
        red.replace("; thumbnail end", "; BAD\n; thumbnail end"),
    ] {
        assert_eq!(render((invalid + path).as_bytes(), 64).unwrap(), reference);
    }
    assert!(render(b"; thumbnail begin 16x16\n; 123456\n; thumbnail end", 32).is_err());
}

fn tower(w: usize, h: usize) -> String {
    let mut text = String::from("G90\nM83\n");
    for layer in 1..=40 {
        text.push_str(&format!("G1 Z{:.2}\nG1 X100 Y100\n", layer as f64 * 0.2));
        text.push_str(&format!(
            "G1 X{} E1\nG1 Y{} E1\nG1 X100 E1\nG1 Y100 E1\n",
            100 + w,
            100 + h
        ));
    }
    text
}

const PRIME: &str = "G90\nM83\nG1 X2 Y2 Z0.3\nG1 X60 Y2 E2\nG1 X60 Y2.4 E0.1\nG1 X2 Y2.4 E2\n";

fn parse(text: &str, block: usize) -> Toolpath {
    let mut p = Parser::default();
    for piece in text.as_bytes().chunks(block) {
        p.extend(piece).unwrap();
    }
    p.finish().unwrap()
}

#[test]
fn discards_whole_prime_stroke_preserves_short_walls_and_separate_parts() {
    for (w, h) in [(20, 20), (100, 1)] {
        let model = tower(w, h);
        let primed = format!(";TYPE:Custom\n{PRIME};TYPE:Outer wall\n{model}");
        let geometry = parse(&model, 17);
        assert_eq!(geometry.lines.len(), 160);
        assert_eq!(parse(&primed, 1).lines, geometry.lines);
        let image = geometry.render(128);
        let mut ink = 0;
        let (mut left, mut right) = (128, 0);
        for (i, p) in image.as_chunks::<4>().0.iter().enumerate() {
            if p[0].saturating_sub(p[2]) > 40 {
                ink += 1;
                left = left.min(i % 128);
                right = right.max(i % 128);
            }
        }
        // A 100 x 1 mm wall legitimately covers much less area than a
        // 20 x 20 mm perimeter. Both retain all 160 segments and fill the width.
        let min_percent = if h == 1 { 8 } else { 28 };
        assert!(ink * 100 > 128 * 128 * min_percent);
        assert!(right - left > 100);
        let with_part = model + "G0 X250 Y10 Z0.2\nG1 X260 E1\n";
        assert_eq!(parse(&with_part, 19).lines.len(), 161);
    }
    let labelled = format!(";TYPE:Perimeter\n{PRIME}{}", tower(20, 20));
    assert_eq!(parse(&labelled, 13).lines.len(), 163);
}

#[test]
fn compact_tabs_inline_comments_retraction_and_offsets() {
    let plain = "G90\nM83\nG1X4Y3\nG1 X6 E1\nG1 Y5 E1\nG1 X8 E1\n";
    let messy = "\u{feff}; slicer\r\nN1\tG90*12\r\nn2m82\rG00\tX4\tY3\r\nG1 E-1\n\
        g01x6(hi)E1 ; outer\nG92 X0 Y0 E0\nG1Y2E0.4\nG91\nM83\nG1 X+2. E.05";
    for intro in ["# header\n", "START_PRINT BED=60\n", "PRINT_START\n"] {
        assert_eq!(
            render(format!("{intro}{plain}").as_bytes(), 64).unwrap(),
            render(plain.as_bytes(), 64).unwrap()
        );
    }
    let expected = parse(plain, 1024).lines;
    assert_eq!(expected.len(), 3);
    for block in [1, 2, 3, 7, 31, 1024] {
        assert_eq!(parse(messy, block).lines, expected);
    }
    let inch = "G20\nM83\nG1X1E1\nG21\nG91\nG1Y25.4E1";
    assert_eq!(
        parse(inch, 5).lines,
        parse("M83\nG1X25.4E1\nG1Y25.4E1", 7).lines
    );
    let feature = "M82\n;TYPE:Skirt\nG1X50E10\n;FEATURE: Prime tower\nG1X100E12\n;TYPE:Outer wall\nG1Y7E11\nG1Y9E13\n";
    assert_eq!(parse(feature, 17).lines, parse("G1Y2E1", 6).lines);
    // One prime gets too close to the job for an unambiguous rejection.
    let close = format!("{PRIME}{}", tower(20, 20).replace("100", "3"));
    assert_eq!(parse(&close, 9).lines.len(), 163);
    let joined = "G90\nM83\nG1X.1234567890123456789E0.0001\nG1Y1.25E1";
    assert_eq!(parse(joined, 12).lines.len(), 2);
    for invalid in [
        "G1 X10\nG1 E-3\nG1 Z4 E7\n",
        "G1 X12 E0",
        "G1 XNaN E1",
        "G1 X100000000000 E1",
        "G1 X0 Y0 E1",
    ] {
        assert!(render(invalid.as_bytes(), 64).is_err());
    }
}

#[test]
fn long_comment_cannot_start_a_fake_move_and_parser_resumes() {
    let data = format!(";{}G1X200E1\nG1X15E2", " ".repeat(120_000));
    assert_eq!(parse(&data, 23).lines, parse("G1X15E2", 3).lines);
}

#[test]
fn interpolates_xy_arcs_including_full_circles_and_helices() {
    let full = parse("G1X10\nG3I-10J0E2", 3);
    assert!(full.lines.len() > 60);
    assert_eq!(
        full.lines.first().unwrap()[0],
        full.lines.last().unwrap()[1]
    );
    let helix = parse("G1 X10\nG2 X10 I-10 Z5 E2", 5);
    assert_ne!(
        helix.lines.last().unwrap()[1],
        full.lines.last().unwrap()[1]
    );
    let short = parse("G1 X10\nG3 X0 Y10 R10 E1", 4);
    let long = parse("G1 X10\nG3 X0 Y10 R-10 E1", 5);
    assert!(long.lines.len() >= short.lines.len() * 2);
    assert_eq!(
        short.lines.last().unwrap()[1],
        long.lines.last().unwrap()[1]
    );
    assert!(render(b"G2 X5 Y100 R3 E1", 32).is_err());
    assert!(render(b"G18\nG2 X10 R8 E1", 32).is_err());
}

#[test]
fn dense_repeating_moves_have_bounded_deterministic_storage_and_rendering() {
    let mut parser = Parser::default();
    // The test printing area is at (0,0), so move the purge away from it.
    parser
        .extend(PRIME.replace("Y2", "Y12").as_bytes())
        .unwrap();
    parser.extend(b"G1X0Y0Z0\n").unwrap();
    let moves = "G1X0.1E1\nG1X0E1\n".repeat(4096);
    for _ in 0..129 {
        parser.extend(moves.as_bytes()).unwrap();
    }
    let path = parser.finish().unwrap();
    assert_eq!(path.lines.len(), (1 << 20) - 3);
    assert_eq!(
        path.render(32),
        parse("M83\nG1X0.1E1\nG1X0E1\n", 32).render(32)
    );
}
