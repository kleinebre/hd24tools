use hd24_rust::devices::detect_fst_drives;
use hd24_rust::fst::WordSwapSource;
use hd24_rust::{DriveInfo, OpenMode, ProjectInfo, SongEntry, Superblock, open_sector_source};
use std::env;
use std::fmt::Write as _;
use std::io::{self, ErrorKind, Write as _};
use std::path::PathBuf;

const USAGE: &str = "\
Usage: hd24info [--dev=<path> | <path>]

  --dev=<path>       drive device, drive image, or smart image
                     (omitted: auto-detect attached HD24 drives)
  -h, --help         show this help
";

fn main() {
    match run() {
        Ok(report) => write_report(&report),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

fn write_report(report: &str) {
    let mut stdout = io::stdout().lock();
    if let Err(error) = stdout.write_all(report.as_bytes()) {
        if error.kind() == ErrorKind::BrokenPipe {
            return;
        }
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<String, String> {
    let options = parse_args(env::args().skip(1))?;
    if options.help {
        return Ok(USAGE.to_owned());
    }
    let devices = match options.device {
        Some(device) => vec![device],
        None => detect_devices()?,
    };

    let mut report = String::new();
    if devices.len() > 1 {
        let _ = writeln!(report, "Number of hd24 devices found: {}", devices.len());
    }
    for (index, device) in devices.iter().enumerate() {
        if devices.len() > 1 {
            let _ = writeln!(report, "Showing info for device #{index} ({device})");
        }
        build_device_report(device, &mut report)?;
    }
    Ok(report)
}

fn detect_devices() -> Result<Vec<String>, String> {
    let drives =
        detect_fst_drives().map_err(|error| format!("Cannot auto-detect HD24 drives: {error}"))?;
    detected_devices(drives)
}

fn detected_devices(drives: Vec<PathBuf>) -> Result<Vec<String>, String> {
    if drives.is_empty() {
        return Err("No HD24 drive found. Use --dev=<path> to select one explicitly.".to_owned());
    }
    Ok(drives
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

fn build_device_report(device: &str, report: &mut String) -> Result<(), String> {
    let source = open_sector_source(device, OpenMode::ReadOnly)
        .map_err(|error| format!("Cannot open {device}: {error}"))?;
    let mut fs = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fs).map_err(|error| {
        format!("{device} does not contain a valid ADAT FST file system: {error}")
    })?;
    let drive = DriveInfo::read(&mut fs).map_err(|error| error.to_string())?;

    let _ = writeln!(report, "Volume name            : {}", drive.volume_name());
    let project_count = drive.project_count.min(superblock.max_projects);
    let _ = writeln!(report, "Number of projects     : {project_count}");

    let max_projects = superblock.max_projects;
    let max_songs = superblock.max_songs_per_project;
    for (index, sector) in drive
        .project_sectors(max_projects)
        .enumerate()
        .take(project_count as usize)
    {
        if sector == 0 {
            continue;
        }
        let project = ProjectInfo::read(&mut fs, sector).map_err(|error| error.to_string())?;
        print_project(index + 1, &project, &mut fs, max_songs, report)?;
    }
    Ok(())
}

fn print_project(
    number: usize,
    project: &ProjectInfo,
    fs: &mut WordSwapSource<Box<dyn hd24_rust::SectorSource>>,
    max_songs: u32,
    report: &mut String,
) -> Result<(), String> {
    let _ = writeln!(
        report,
        "======================================================================"
    );
    let _ = writeln!(report, "Project {number}: {}", project.name());
    let _ = writeln!(
        report,
        "======================================================================"
    );
    let song_count = project.song_count.min(max_songs);
    if song_count == 0 {
        let _ = writeln!(report, "      There are no songs in this project.");
        return Ok(());
    }
    for (index, sector) in project
        .song_sectors(max_songs)
        .enumerate()
        .take(song_count as usize)
    {
        if sector == 0 {
            continue;
        }
        let song = SongEntry::read(fs, sector).map_err(|error| error.to_string())?;
        let _ = writeln!(report, "{}", format_song(index + 1, &song));
    }
    Ok(())
}

fn format_song(number: usize, song: &SongEntry) -> String {
    let duration = song.duration_string(30);
    format!(
        "  {:>2}: {:<20}{duration}, {:>2}ch. {} Hz ",
        number,
        song.name(),
        song.logical_channels(),
        song.sample_rate
    )
}

#[derive(Debug, Default)]
struct Options {
    device: Option<String>,
    help: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.peekable();
    while let Some(argument) = args.next() {
        if argument == "-h" || argument == "--help" {
            options.help = true;
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--dev=") {
            options.device = Some(rest.to_owned());
            continue;
        }
        if argument == "--dev" {
            let value = args.next().ok_or("--dev requires a path")?;
            options.device = Some(value);
            continue;
        }
        if argument.starts_with('-') {
            return Err(format!("Invalid argument: {argument}\n{USAGE}"));
        }
        if options.device.is_some() {
            return Err(format!("Multiple devices specified: {argument}\n{USAGE}"));
        }
        options.device = Some(argument);
    }
    Ok(options)
}

#[cfg(test)]
#[path = "hd24info/tests.rs"]
mod tests;
