fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // Installed headless layout:
        //   <prefix>/bin/emb, <prefix>/bin/embd
        //   <prefix>/lib/embeddedbench/libduckdb.so
        // Make direct invocation work without requiring LD_LIBRARY_PATH.
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN/../lib/embeddedbench");
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN");
    }
}
