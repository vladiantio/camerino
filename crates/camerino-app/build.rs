fn main() {
    let c_files = ["src/audio/pulse.c", "src/engine/video_encoder_shim.c"];
    for f in c_files {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-changed=src/audio/pulse.h");
    println!("cargo:rerun-if-changed=src/engine/video_encoder_shim.h");

    let mut build = cc::Build::new();
    build.include("src/engine");
    build.include("src/audio");
    build.flag_if_supported("-Wno-unused-parameter");
    build.flag_if_supported("-O2");

    for lib in ["libpulse-simple", "libpulse", "ffnvcodec", "x264"] {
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
