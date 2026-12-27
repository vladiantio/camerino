fn main() {
    let c_files = ["src/gl_compositor.c", "src/render_util.c"];
    for f in c_files {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-changed=src/gl_compositor.h");

    let mut build = cc::Build::new();
    build.include("src");
    build.flag_if_supported("-Wno-unused-parameter");
    build.flag_if_supported("-O2");

    for lib in [
        "egl",
        "glesv2",
        "gbm",
        "cairo",
        "pangocairo",
        "gdk-pixbuf-2.0",
        "glib-2.0",
    ] {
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
    build.compile("camerino_render_shims");
}
