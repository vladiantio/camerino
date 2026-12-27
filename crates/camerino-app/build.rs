fn main() {
    let c_files = [
        "src/engine/gl_compositor.c",
        "src/engine/render_util.c",
        "src/audio/pulse.c",
        "src/capture/pw_capture.c",
        "src/capture/v4l2_camera.c",
        "src/web/wpe_platform.c",
        "src/engine/video_encoder_shim.c",
    ];
    for f in c_files {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-changed=src/engine/gl_compositor.h");
    println!("cargo:rerun-if-changed=src/audio/pulse.h");
    println!("cargo:rerun-if-changed=src/capture/v4l2_camera.h");
    println!("cargo:rerun-if-changed=src/web/wpe_platform.h");
    println!("cargo:rerun-if-changed=src/engine/video_encoder_shim.h");

    let mut build = cc::Build::new();
    build.include("src/engine");
    build.include("src/audio");
    build.include("src/capture");
    build.include("src/web");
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
        "libpulse-simple",
        "libpulse",
        "libpipewire-0.3",
        "libspa-0.2",
        "wpe-webkit-2.0",
        "wpe-platform-2.0",
        "ffnvcodec",
        "x264",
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
    build.compile("camerino_shims");

    if let Err(e) = pkg_config::Config::new().probe("fdk-aac") {
        panic!("pkg-config failed for fdk-aac: {e}");
    }
    println!("cargo:rustc-link-lib=rnnoise");
    println!("cargo:rustc-link-lib=cuda");
    println!("cargo:rustc-link-lib=nvidia-encode");
    println!("cargo:rustc-link-lib=pthread");
}
