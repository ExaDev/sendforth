//! Gives the shared library a name that does not depend on where it was built, so that another library can be linked to it and find it beside itself.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => println!("cargo::rustc-cdylib-link-arg=-Wl,-soname,libsendforth.so"),
        Ok("macos") => println!("cargo::rustc-cdylib-link-arg=-Wl,-install_name,@rpath/libsendforth.dylib"),
        _ => {}
    }
}
