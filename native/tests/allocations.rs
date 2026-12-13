//! Dedicated test executable. No concurrent tests may influence the allocator.
//! Count outstanding Rust allocations across complete calls, including the
//! SolidCore workers, without changing the production allocator or ABI.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicIsize, Ordering::Relaxed},
};

struct Counting;
#[global_allocator]
static ALLOCATOR: Counting = Counting;
static BYTES: AtomicIsize = AtomicIsize::new(0);
static BLOCKS: AtomicIsize = AtomicIsize::new(0);

// SAFETY: all allocations and frees are delegated to the same System allocator
// with unchanged pointers and layouts. Accounting does not allocate or unwind.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            BYTES.fetch_add(layout.size() as isize, Relaxed);
            BLOCKS.fetch_add(1, Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        BYTES.fetch_sub(layout.size() as isize, Relaxed);
        BLOCKS.fetch_sub(1, Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, size) };
        if !p.is_null() {
            BYTES.fetch_add(size as isize - layout.size() as isize, Relaxed);
        }
        p
    }
}

fn totals() -> (isize, isize) {
    (BLOCKS.load(Relaxed), BYTES.load(Relaxed))
}

#[test]
fn workers_and_geometry_return_to_warmed_baseline() {
    use base64::Engine;
    use std::io::{Cursor, Write};
    let mut image = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(32, 32, image::Rgba([209, 15, 12, 175]))
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let image = image.into_inner();
    let embedded = format!(
        "; thumbnail begin 32x32\n; {}\n; thumbnail end\n",
        base64::engine::general_purpose::STANDARD.encode(&image)
    );
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    archive
        .start_file(
            "Metadata/thumbnail.png",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    archive.write_all(&image).unwrap();
    let package = archive.finish().unwrap().into_inner();
    let paths = format!("M83\nG1X10\n{}", "G3I-10E1\n".repeat(80));
    let fixtures: &[&[u8]] = &[
        embedded.as_bytes(),
        &package,
        b"v 0 0 0\nv 1 0 0\nv 0 2 0\nf 1 2 3\n",
        include_bytes!("fixtures/flange-pair.stp"),
        include_bytes!(concat!(
            "../../artifacts/rust-preview/solidcraft-src/solidcore/crates/",
            "solidcore-step/tests/fixtures/closed-spline-cylinder.step"
        )),
    ];
    let run = || {
        drop(explorer_stl::render(paths.as_bytes(), 128).unwrap());
        drop(explorer_stl::render(include_bytes!("fixtures/arc.gcode"), 128).unwrap());
        for input in fixtures {
            drop(explorer_stl::render(input, 128).unwrap());
            assert!(explorer_stl::render(&input[..input.len() / 2], 128).is_err());
        }
    };
    run();
    run();
    let baseline = totals();
    let rounds = if cfg!(debug_assertions) { 3 } else { 32 };
    for _ in 0..rounds {
        run();
    }
    let final_count = totals();
    assert_eq!(
        final_count, baseline,
        "(live blocks, live bytes) after {rounds} rounds"
    );
}
