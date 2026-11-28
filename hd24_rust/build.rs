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
