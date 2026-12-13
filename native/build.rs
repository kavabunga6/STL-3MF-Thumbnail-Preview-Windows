fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rerun-if-changed=shell.def");
        println!(
            "cargo:rustc-cdylib-link-arg=/DEF:{}/shell.def",
            env!("CARGO_MANIFEST_DIR")
        );
    }
}
