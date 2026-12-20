//! Sets a `cfg` and writes a file the crate includes.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(built)");
    println!("cargo::rustc-cfg=built");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("generated.rs"), "/// Generated.\npub struct Generated;\n").unwrap();
}
