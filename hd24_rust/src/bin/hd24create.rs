use std::env;
use std::fmt::Write as _;

use hd24_rust::SECTOR_SIZE;
use hd24_rust::format::{
    FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image, sectors_for_size,
};

const USAGE: &str = "\
Usage: hd24create --size=<size> [--output=<path>] [--volume=<name>] [--project=<name>] [--force]

  --size=<size>      virtual drive size, e.g. 40G, 40GiB, 40000M
  --output=<path>    smart image file to create (default: hd24image.h24)
  --volume=<name>    volume name (default: Drive Name)
  --project=<name>   initial project name (default: Proj Name)
  --force            overwrite an existing output file
  -h, --help         show this help
";

fn main() {
    match run() {
        Ok(message) => print!("{message}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<String, String> {
    let options = parse_args(env::args().skip(1))?;
    if options.help {
        return Ok(USAGE.to_owned());
    }

    let size = options
        .size
        .ok_or_else(|| format!("--size is required\n{USAGE}"))?;
    let total_sectors = sectors_for_size(&size)?;
    if total_sectors < MIN_TOTAL_SECTORS {
        return Err(format!(
            "virtual drive size {size} is below the minimum of {MIN_TOTAL_SECTORS} sectors"
        ));
    }

    let output = options.output.unwrap_or_else(|| "hd24image.h24".to_owned());
    let params = FormatParams {
        total_sectors,
        volume_name: options.volume,
        project_name: options.project,
    };
    let geometry = create_smart_hd24_image(&output, &params, options.force)
        .map_err(|error| format!("Cannot create {output}: {error}"))?;

    let virtual_bytes = u64::from(total_sectors) * SECTOR_SIZE as u64;
    let mut message = String::new();
    let _ = writeln!(message, "Created smart HD24 image {output}");
    let _ = writeln!(
        message,
        "Virtual size           : {total_sectors} sectors ({})",
        format_bytes(virtual_bytes)
    );
    let _ = writeln!(
        message,
        "Audio blocks per cluster: {}",
        geometry.audio_blocks_per_cluster
    );
    let _ = writeln!(
        message,
        "Free clusters          : {}",
        geometry.free_clusters
    );
    let _ = writeln!(message, "Volume                 : {}", params.volume_name);
    let _ = writeln!(message, "Project                : {}", params.project_name);
    Ok(message)
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        return format!("{bytes} B");
    }
    format!("{value:.2} {}", UNITS[unit])
}

#[derive(Debug, Default)]
struct Options {
    size: Option<String>,
    output: Option<String>,
    volume: String,
    project: String,
    force: bool,
    help: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        volume: "Drive Name".to_owned(),
        project: "Proj Name".to_owned(),
        ..Options::default()
    };
    let mut args = args.peekable();
    while let Some(argument) = args.next() {
        if argument == "-h" || argument == "--help" {
            options.help = true;
            continue;
        }
        if argument == "--force" {
            options.force = true;
            continue;
        }
        if let Some(value) = take_value(&argument, "--size", &mut args)? {
            options.size = Some(value);
            continue;
        }
        if let Some(value) = take_value(&argument, "--output", &mut args)? {
            options.output = Some(value);
            continue;
        }
        if let Some(value) = take_value(&argument, "--volume", &mut args)? {
            options.volume = value;
            continue;
        }
        if let Some(value) = take_value(&argument, "--project", &mut args)? {
            options.project = value;
            continue;
        }
        if argument.starts_with('-') {
            return Err(format!("Invalid argument: {argument}\n{USAGE}"));
        }
        if options.output.is_some() {
            return Err(format!(
                "Multiple output files specified: {argument}\n{USAGE}"
            ));
        }
        options.output = Some(argument);
    }
    Ok(options)
}

fn take_value(
    argument: &str,
    name: &str,
    args: &mut impl Iterator<Item = String>,
) -> Result<Option<String>, String> {
    if let Some(value) = argument
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('='))
    {
        return Ok(Some(value.to_owned()));
    }
    if argument == name {
        let value = args
            .next()
            .ok_or_else(|| format!("{name} requires a value"))?;
        return Ok(Some(value));
    }
    Ok(None)
}

#[cfg(test)]
#[path = "hd24create/tests.rs"]
mod tests;
