//! Build the pinned SolidCore tessellator with a DLL-local scheduling adapter.
//! The source tree remains untouched. Copy the geometry modules verbatim to
//! OUT_DIR and retain upstream's panic guard in front of our ordered map.
use std::{env, fs, io, path::Path};

const UPSTREAM: &str =
    "../../artifacts/rust-preview/solidcraft-src/solidcore/crates/solidcore-tess/src";

fn copy_modules(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for item in fs::read_dir(from)? {
        let item = item?;
        let source = item.path();
        let target = to.join(item.file_name());
        if item.file_type()?.is_dir() {
            copy_modules(&source, &target)?;
        } else if item.file_type()?.is_file() && source.extension().is_some_and(|s| s == "rs") {
            match item.file_name().to_str() {
                Some("lib.rs") => {
                    // include! cannot contain inner module documentation.
                    let text = fs::read_to_string(source)?;
                    fs::write(target, text.replace("//!", "//"))?;
                }
                Some("par.rs") => {
                    let text = fs::read_to_string(source)?;
                    let (guard, _) = text.split_once("/// The mesher's worker pool,").expect(
                        "Review the SolidCore parallel map adapter after an upstream change",
                    );
                    fs::write(
                        target,
                        format!(
                            "{guard}\n// Explorer3DPreview: scoped worker replacement.\n{}",
                            fs::read_to_string("src/scoped.rs")?
                        ),
                    )?;
                }
                _ => {
                    fs::copy(source, target)?;
                }
            }
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed={UPSTREAM}");
    println!("cargo:rerun-if-changed=src/scoped.rs");
    copy_modules(
        Path::new(UPSTREAM),
        Path::new(&env::var_os("OUT_DIR").unwrap()),
    )
}
