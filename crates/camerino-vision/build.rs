fn main() {
    println!("cargo:rerun-if-changed=src/vision_shim.c");
    let mut build = cc::Build::new();
    build.file("src/vision_shim.c");
    build.flag_if_supported("-Wno-unused-parameter");
    build.flag_if_supported("-O2");
    match pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("libonnxruntime")
    {
        Ok(lib) => {
            for inc in lib.include_paths {
                build.include(inc);
            }
        }
        Err(e) => {
            panic!("pkg-config failed for libonnxruntime: {e}");
        }
    }
    build.compile("camerino_vision_shim");
    println!("cargo:rustc-link-lib=dl");
}
