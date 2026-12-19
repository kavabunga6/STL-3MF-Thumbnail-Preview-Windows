//! One decoded request per process. No file paths or environment options in the protocol.
use std::{
    io::{self, Read, Write},
    process::ExitCode,
};

fn run() -> Option<()> {
    let mut input = io::stdin().lock();
    let mut word = [0; 4];
    input.read_exact(&mut word).ok()?;
    let size = u32::from_le_bytes(word);
    input.read_exact(&mut word).ok()?;
    let len = u32::from_le_bytes(word) as usize;
    if !(32..=1024).contains(&size) || !(6..=128 << 20).contains(&len) {
        return None;
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes).ok()?;
    let pixels = explorer_stl::render(&bytes, size).ok()?;
    if pixels.len() != (size * size * 4) as usize {
        return None;
    }
    let mut output = io::stdout().lock();
    output.write_all(&pixels).ok()?;
    output.flush().ok()
}

fn main() -> ExitCode {
    if run().is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
