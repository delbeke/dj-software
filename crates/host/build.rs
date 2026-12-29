//! A clean Windows does not have `vcruntime140.dll`, and without it the host
//! does not start. Tauri builds it into the window the same way.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    static_vcruntime::metabuild();
}
