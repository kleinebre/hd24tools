use std::env;
use std::path::{Path, PathBuf};
use std::process;

const SOURCES: [&str; 8] = [
    "ui/fluid/dialog_fromto.fl",
    "ui/fluid/dialog_newsong.fl",
    "ui/fluid/dialog_options.fl",
    "ui/fluid/dialog_setlocate.fl",
    "ui/fluid/dialog_trackslip.fl",
    "ui/fluid/ui_hd24connect.fl",
    "ui/fluid/ui_mixer.fl",
    "ui/fluid/ui_recorder.fl",
];

fn main() {
    println!("cargo:rustc-check-cfg=cfg(jack)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-cfg=jack");
    }
    build_mingw_stat64_shim();
    let Some(out_dir) = env::var_os("OUT_DIR") else {
        eprintln!("OUT_DIR is not set");
        process::exit(1);
    };
    let generator = fl2rust::Generator::default();
    for source in SOURCES {
        println!("cargo:rerun-if-changed={source}");
        let Some(stem) = Path::new(source).file_stem() else {
            eprintln!("invalid FLUID source: {source}");
            process::exit(1);
        };
        let output = PathBuf::from(&out_dir).join(stem).with_extension("rs");
        if let Err(error) = generator.in_out(source, &output.to_string_lossy()) {
            eprintln!("fl2rust failed for {source}: {error}");
            process::exit(1);
        }
    }
}

fn build_mingw_stat64_shim() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }
    let shim = "build/mingw_stat64_shim.c";
    println!("cargo:rerun-if-changed={shim}");
    cc::Build::new()
        .file(shim)
        .compile("mingw_stat64_shim");
    // Build-script link libraries are attached to the library target but are
    // not always forwarded to the package binaries, so add them explicitly.
    println!("cargo:rustc-link-arg-bins=-lmingw_stat64_shim");
    // The shim is appended after the CRT import libraries, so pull msvcrt in
    // again afterwards to resolve the `_stat64` import it uses.
    println!("cargo:rustc-link-arg-bins=-lmsvcrt");
}
