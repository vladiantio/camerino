fn main() {
    let c_files = ["src/wpe_platform.c"];
    for f in c_files {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-changed=src/wpe_platform.h");

    let mut build = cc::Build::new();
    build.include("src");
    build.flag_if_supported("-Wno-unused-parameter");
    build.flag_if_supported("-O2");

    for lib in ["egl", "wpe-webkit-2.0", "wpe-platform-2.0"] {
        match pkg_config::Config::new().probe(lib) {
            Ok(lib) => {
                for inc in lib.include_paths {
                    build.include(inc);
                }
            }
            Err(e) => {
                panic!("pkg-config failed for {lib}: {e}");
            }
        }
    }

    for f in c_files {
        build.file(f);
    }
    build.compile("camerino_web_shims");
}
