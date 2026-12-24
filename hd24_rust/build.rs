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
    build_windows_icon(Path::new(&out_dir));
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

fn build_windows_icon(out_dir: &Path) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let resource = "assets/hd24connect.rc";
    println!("cargo:rerun-if-changed={resource}");
    println!("cargo:rerun-if-changed=assets/hd24connect.ico");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let extension = if target_env == "msvc" { "res" } else { "o" };
    let output = out_dir.join("hd24connect_icon").with_extension(extension);
    for tool in resource_compilers(&target_env, &target_arch) {
        let status = if target_env == "msvc" {
            process::Command::new(&tool)
                .arg("/fo")
                .arg(&output)
                .arg("/I")
                .arg("assets")
                .arg(resource)
                .status()
        } else {
            process::Command::new(&tool)
                .arg("--include-dir")
                .arg("assets")
                .arg("-O")
                .arg("coff")
                .arg("-o")
                .arg(&output)
                .arg(resource)
                .status()
        };
        match status {
            Ok(status) if status.success() => {
                println!("cargo:rustc-link-arg-bin=hd24connect={}", output.display());
                if target_env == "msvc" {
                    println!("cargo:rustc-link-arg-bin=hd24connect=/SUBSYSTEM:CONSOLE");
                }
                return;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    eprintln!("failed to compile Windows icon resource; install mingw-w64 or set WINDRES");
    process::exit(1);
}

fn resource_compilers(target_env: &str, target_arch: &str) -> Vec<String> {
    if target_env == "msvc" {
        let mut tools = Vec::new();
        if let Ok(tool) = env::var("WINDRES")
            && !tool.is_empty()
        {
            tools.push(tool);
        }
        tools.push("llvm-rc".to_string());
        tools.push("rc.exe".to_string());
        return tools;
    }
    if let Ok(tool) = env::var("WINDRES")
        && !tool.is_empty()
    {
        return vec![tool];
    }
    let prefix = match target_arch {
        "x86_64" => Some("x86_64-w64-mingw32"),
        "x86" | "i686" => Some("i686-w64-mingw32"),
        "aarch64" => Some("aarch64-w64-mingw32"),
        _ => None,
    };
    prefix
        .map(|prefix| vec![format!("{prefix}-windres"), "windres".to_string()])
        .unwrap_or_else(|| vec!["windres".to_string()])
}

fn build_mingw_stat64_shim() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }
    let shim = "build/mingw_stat64_shim.c";
    println!("cargo:rerun-if-changed={shim}");
    cc::Build::new().file(shim).compile("mingw_stat64_shim");
    // Build-script link libraries are attached to the library target but are
    // not always forwarded to the package binaries, so add them explicitly.
    println!("cargo:rustc-link-arg-bins=-lmingw_stat64_shim");
    // The shim is appended after the CRT import libraries, so pull msvcrt in
    // again afterwards to resolve the `_stat64` import it uses.
    println!("cargo:rustc-link-arg-bins=-lmsvcrt");
}
