use hd24_rust::devices::detect_fst_drives;
use hd24_rust::header::HeaderSectorSource;
use hd24_rust::hexview::{HexSession, Step};
use hd24_rust::{OpenMode, SectorError, open_sector_source};
use std::fmt::Write as _;
use std::io::{self, BufRead, ErrorKind, Write};
use std::path::PathBuf;

const USAGE: &str = "\
Usage: hd24hexview [--dev=<path>] [--expert] [--force] [--header=<path>]

  --dev=<path>       drive device, drive image, or smart image
                     (omitted: auto-detect attached HD24 drives)
  --expert           allow writes to the opened source
  --force            accepted for compatibility; has no effect
  --header=<path>    overlay an FST header file on the leading sectors
  -h, --help         show this help
";

#[derive(Debug, Default)]
struct Options {
    device: Option<String>,
    expert: bool,
    force: bool,
    header: Option<String>,
    help: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let options = parse_args(std::env::args().skip(1))?;
    if options.help {
        print!("{USAGE}");
        return Ok(());
    }
    let device = match options.device {
        Some(device) => device,
        None => match detect_device()? {
            Some(device) => device,
            None => return Ok(()),
        },
    };
    let mut expert = options.expert;
    let mode = if expert {
        OpenMode::ReadWrite
    } else {
        OpenMode::ReadOnly
    };
    let source = match open_sector_source(&device, mode) {
        Ok(source) => source,
        Err(SectorError::ReadOnlyDevice) if expert => {
            eprintln!("Write access is unavailable; reopening read-only.");
            expert = false;
            open_sector_source(&device, OpenMode::ReadOnly)
                .map_err(|error| format!("Cannot open {device}: {error}"))?
        }
        Err(SectorError::ReadOnly) if expert => {
            eprintln!("The source is read-only; writes are disabled.");
            expert = false;
            open_sector_source(&device, OpenMode::ReadOnly)
                .map_err(|error| format!("Cannot open {device}: {error}"))?
        }
        Err(error) => return Err(format!("Cannot open {device}: {error}")),
    };
    let source: Box<dyn hd24_rust::SectorSource> = match options.header {
        Some(path) => {
            let header = open_sector_source(&path, OpenMode::ReadWrite)
                .map_err(|error| format!("Cannot open header file {path}: {error}"))?;
            Box::new(HeaderSectorSource::new(header, source))
        }
        None => source,
    };

    if !write_stdout(&format!(
        "Using device {device} ({})\n",
        source.description()
    ))? {
        return Ok(());
    }
    if expert
        && !write_stdout(
            "Expert mode enabled.\nWarning! Disk writes are enabled.\n\
         You now have the capability to destroy.\nProceed with extreme caution!\n",
        )?
    {
        return Ok(());
    }
    if options.force && !write_stdout("--force is accepted for compatibility but has no effect.\n")?
    {
        return Ok(());
    }

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut session = HexSession::new(source, expert);
    let mut step = Step {
        quit: false,
        read: true,
        dump: true,
    };
    while !step.quit {
        let mut readable = true;
        if step.read
            && let Err(error) = session.read_current()
        {
            eprintln!("Cannot read sector {}: {error}", session.sector());
            readable = false;
        }
        let mut frame = String::new();
        if step.dump && readable {
            frame.push_str(&session.display());
        }
        frame.push('-');
        if !write_stdout(&frame)? {
            break;
        }

        let mut line = String::new();
        let bytes = stdin
            .lock()
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        if bytes == 0 {
            break;
        }
        match session.execute(&line, &mut stdout) {
            Ok(next) => step = next,
            Err(SectorError::Io(error)) if error.kind() == ErrorKind::BrokenPipe => break,
            Err(error) => {
                eprintln!("Error: {error}");
                step = Step {
                    quit: false,
                    read: false,
                    dump: false,
                };
            }
        }
    }
    Ok(())
}

fn detect_device() -> Result<Option<String>, String> {
    let drives =
        detect_fst_drives().map_err(|error| format!("Cannot auto-detect HD24 drives: {error}"))?;
    let (device, message) = device_choice(&drives)?;
    if !write_stdout(&message)? {
        return Ok(None);
    }
    Ok(Some(device))
}

fn device_choice(drives: &[PathBuf]) -> Result<(String, String), String> {
    let Some(first) = drives.first() else {
        return Err("No HD24 drive found. Use --dev=<path> to select one explicitly.".to_owned());
    };
    let selected = first.to_string_lossy().into_owned();
    let mut message = String::new();
    if drives.len() == 1 {
        let _ = writeln!(message, "Detected HD24 drive {}.", first.display());
    } else {
        let _ = writeln!(message, "Detected {} HD24 drives:", drives.len());
        for drive in drives {
            let _ = writeln!(message, "  {}", drive.display());
        }
        let _ = writeln!(message, "Using {}.", first.display());
    }
    Ok((selected, message))
}

fn write_stdout(text: &str) -> Result<bool, String> {
    let mut stdout = io::stdout().lock();
    match stdout.write_all(text.as_bytes()) {
        Ok(()) => stdout
            .flush()
            .map(|()| true)
            .map_err(|error| error.to_string()),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.peekable();
    while let Some(argument) = args.next() {
        if let Some(rest) = argument.strip_prefix("--dev=") {
            options.device = Some(rest.to_owned());
        } else if argument == "--dev" {
            let value = args.next().ok_or("--dev requires a path")?;
            options.device = Some(value);
        } else if let Some(rest) = argument.strip_prefix("--header=") {
            options.header = Some(rest.to_owned());
        } else if argument == "--header" {
            let value = args.next().ok_or("--header requires a path")?;
            options.header = Some(value);
        } else if argument == "--expert" {
            options.expert = true;
        } else if argument == "--force" {
            options.force = true;
        } else if argument == "-h" || argument == "--help" {
            options.help = true;
        } else if argument.starts_with('-') {
            return Err(format!("Invalid argument: {argument}\n{USAGE}"));
        } else if options.device.is_some() {
            return Err(format!("Multiple devices specified: {argument}\n{USAGE}"));
        } else {
            options.device = Some(argument);
        }
    }
    Ok(options)
}

#[cfg(test)]
#[path = "hd24hexview/tests.rs"]
mod tests;
