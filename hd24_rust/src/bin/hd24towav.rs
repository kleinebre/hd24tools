use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use hd24_rust::{
    DriveInfo, OpenMode, ProjectInfo, SongAudio, SongEntry, Superblock, WordSwapSource,
    convert_be_to_le_into, open_sector_source,
};

const USAGE: &str = "\
Usage: hd24towav [options] <input> [output]

Raw mode converts 24-bit big-endian mono samples to WAV:
  hd24towav [--rate=<hz>] [--bits=<16|24|32>] <input.raw> [output.wav]

Image mode extracts one logical track from an HD24 drive or smart image:
  hd24towav --image=<path> --list
  hd24towav --image=<path> --song=<n> [--track=<n>] --output=<path.wav>

Options:
  --image=<path>     drive device, drive image, or smart image
  --song=<n>         1-based song number across projects
  --track=<n>        1-based logical track (default: 1)
  --output=<path>    output WAV file
  --rate=<hz>        raw input sample rate (default: 48000)
  --bits=<16|24|32>  WAV sample width (default: 24)
  --list             list songs in the image and exit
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
    match &options.image {
        Some(image) => run_image(&options, image),
        None => run_raw(&options),
    }
}

fn run_raw(options: &Options) -> Result<String, String> {
    let input = options
        .input
        .as_deref()
        .ok_or_else(|| format!("raw input file is required\n{USAGE}"))?;
    let output = match &options.output {
        Some(output) => PathBuf::from(output),
        None => default_raw_output(Path::new(input)),
    };
    if output == Path::new(input) {
        return Err("output must differ from input".to_owned());
    }
    let rate = options.rate.unwrap_or(48_000);
    let bits = options.bits.unwrap_or(24);

    let result = convert_raw(Path::new(input), &output, rate, bits);
    if result.is_err() {
        let _ = fs::remove_file(&output);
    }
    let frames = result?;
    Ok(format!(
        "Converted {input} -> {} ({frames} samples)\n",
        output.display()
    ))
}

fn default_raw_output(input: &Path) -> PathBuf {
    let output = input.with_extension("wav");
    if output == input {
        input.with_extension("wav.wav")
    } else {
        output
    }
}

fn convert_raw(input: &Path, output: &Path, rate: u32, bits: u16) -> Result<u64, String> {
    let reader =
        File::open(input).map_err(|error| format!("Cannot open {}: {error}", input.display()))?;
    let writer = File::create(output)
        .map_err(|error| format!("Cannot create {}: {error}", output.display()))?;
    let mut reader = BufReader::new(reader);
    let mut wav = hd24_rust::WavWriter::new(BufWriter::new(writer), 1, rate, bits)
        .map_err(|error| format!("Cannot write {}: {error}", output.display()))?;

    let mut buffer = vec![0u8; 3 * 4096];
    let mut pending = Vec::new();
    let mut pcm = Vec::new();
    let mut frames = 0u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| format!("Cannot read {}: {error}", input.display()))?;
        if read == 0 {
            break;
        }
        pending.extend_from_slice(&buffer[..read]);
        let complete = pending.len() - pending.len() % 3;
        if complete == 0 {
            continue;
        }
        convert_be_to_le_into(&pending[..complete], 24, bits, &mut pcm)
            .map_err(|error| format!("Cannot convert {}: {error}", input.display()))?;
        wav.write_pcm(&pcm)
            .map_err(|error| format!("Cannot write {}: {error}", output.display()))?;
        frames += (complete / 3) as u64;
        pending.drain(..complete);
    }
    if !pending.is_empty() {
        return Err(format!(
            "{} length is not a multiple of 3 bytes",
            input.display()
        ));
    }
    let mut writer = wav
        .finish()
        .map_err(|error| format!("Cannot write {}: {error}", output.display()))?;
    writer
        .flush()
        .map_err(|error| format!("Cannot write {}: {error}", output.display()))?;
    Ok(frames)
}

fn run_image(options: &Options, image: &str) -> Result<String, String> {
    let source = open_sector_source(image, OpenMode::ReadOnly)
        .map_err(|error| format!("Cannot open {image}: {error}"))?;
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).map_err(|error| {
        format!("{image} does not contain a valid ADAT FST file system: {error}")
    })?;
    let drive = DriveInfo::read(&mut fst)
        .map_err(|error| format!("Cannot read drive info from {image}: {error}"))?;
    let songs = collect_songs(&mut fst, &superblock, &drive)?;

    if options.list {
        return Ok(format_song_list(&songs));
    }

    let song_number = options
        .song
        .ok_or_else(|| format!("--song is required in image mode\n{USAGE}"))?;
    let song_index = song_number
        .checked_sub(1)
        .and_then(|number| usize::try_from(number).ok())
        .filter(|index| *index < songs.len())
        .ok_or_else(|| format!("song {song_number} is out of range (1..={})", songs.len()))?;
    let song_ref = &songs[song_index];
    let output = options
        .output
        .as_deref()
        .ok_or_else(|| format!("--output is required in image mode\n{USAGE}"))?;
    let track = options.track.unwrap_or(1);
    let track_index = track
        .checked_sub(1)
        .ok_or_else(|| "track number must be at least 1".to_owned())?;
    let bits = options.bits.unwrap_or(24);

    let allocation = superblock
        .read_file_allocation(&mut fst, song_ref.sector)
        .map_err(|error| format!("Cannot read song allocation: {error}"))?;
    let audio = SongAudio::new(superblock, song_ref.song.clone(), allocation)
        .map_err(|error| format!("Cannot prepare song {}: {error}", song_ref.song.name()))?;
    if !audio.is_complete() {
        return Err(format!(
            "song {} requires {} audio blocks but only {} are allocated",
            song_ref.song.name(),
            audio.required_blocks(),
            audio.available_blocks()
        ));
    }

    let writer =
        File::create(output).map_err(|error| format!("Cannot create {output}: {error}"))?;
    let mut writer = audio
        .write_track_wav(fst.inner_mut(), track_index, bits, BufWriter::new(writer))
        .map_err(|error| {
            format!(
                "Cannot export song {} track {track}: {error}",
                song_ref.song.name()
            )
        })?;
    writer
        .flush()
        .map_err(|error| format!("Cannot write {output}: {error}"))?;
    Ok(format!(
        "Exported song {song_number} ({}) track {track} -> {output}\n",
        song_ref.song.name()
    ))
}

#[derive(Debug, Clone)]
struct SongRef {
    project_name: String,
    song: SongEntry,
    sector: u32,
}

fn collect_songs(
    fst: &mut WordSwapSource<Box<dyn hd24_rust::SectorSource>>,
    superblock: &Superblock,
    drive: &DriveInfo,
) -> Result<Vec<SongRef>, String> {
    let project_count = drive.project_count.min(superblock.max_projects);
    let max_projects = superblock.max_projects;
    let max_songs = superblock.max_songs_per_project;
    let mut songs = Vec::new();

    for project_sector in drive
        .project_sectors(max_projects)
        .take(project_count as usize)
    {
        if project_sector == 0 {
            continue;
        }
        let project = ProjectInfo::read(fst, project_sector)
            .map_err(|error| format!("Cannot read project at sector {project_sector}: {error}"))?;
        let project_name = project.name();
        let song_count = project.song_count.min(max_songs);
        for song_sector in project.song_sectors(max_songs).take(song_count as usize) {
            if song_sector == 0 {
                continue;
            }
            let song = SongEntry::read(fst, song_sector)
                .map_err(|error| format!("Cannot read song at sector {song_sector}: {error}"))?;
            songs.push(SongRef {
                project_name: project_name.clone(),
                song,
                sector: song_sector,
            });
        }
    }
    Ok(songs)
}

fn format_song_list(songs: &[SongRef]) -> String {
    if songs.is_empty() {
        return "No songs found.\n".to_owned();
    }
    let mut output = String::new();
    for (index, song_ref) in songs.iter().enumerate() {
        let song = &song_ref.song;
        let _ = writeln!(
            output,
            "{:>3}: {} / {}  {} Hz, {} ch, {}-bit, {}",
            index + 1,
            song_ref.project_name,
            song.name(),
            song.sample_rate,
            song.logical_channels(),
            song.bit_depth_value(),
            song.duration_string(30)
        );
    }
    output
}

#[derive(Debug, Default)]
struct Options {
    input: Option<String>,
    output: Option<String>,
    image: Option<String>,
    song: Option<u32>,
    track: Option<u32>,
    rate: Option<u32>,
    bits: Option<u16>,
    list: bool,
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
        if argument == "--list" {
            options.list = true;
            continue;
        }
        if let Some(value) = take_value(&argument, "--image", &mut args)? {
            options.image = Some(value);
            continue;
        }
        if let Some(value) = take_value(&argument, "--song", &mut args)? {
            options.song = Some(parse_number("--song", &value)?);
            continue;
        }
        if let Some(value) = take_value(&argument, "--track", &mut args)? {
            options.track = Some(parse_number("--track", &value)?);
            continue;
        }
        if let Some(value) = take_value(&argument, "--rate", &mut args)? {
            options.rate = Some(parse_number("--rate", &value)?);
            continue;
        }
        if let Some(value) = take_value(&argument, "--bits", &mut args)? {
            options.bits = Some(parse_number("--bits", &value)?);
            continue;
        }
        if let Some(value) = take_value(&argument, "--input", &mut args)? {
            options.input = Some(value);
            continue;
        }
        if let Some(value) = take_value(&argument, "--output", &mut args)? {
            options.output = Some(value);
            continue;
        }
        if argument.starts_with('-') {
            return Err(format!("Invalid argument: {argument}\n{USAGE}"));
        }
        if options.image.is_some() {
            return Err(format!(
                "Unexpected positional argument in image mode: {argument}\n{USAGE}"
            ));
        }
        if options.input.is_none() {
            options.input = Some(argument);
            continue;
        }
        if options.output.is_none() {
            options.output = Some(argument);
            continue;
        }
        return Err(format!(
            "Too many positional arguments: {argument}\n{USAGE}"
        ));
    }
    validate_options(&options)?;
    Ok(options)
}

fn validate_options(options: &Options) -> Result<(), String> {
    if let Some(bits) = options.bits
        && !matches!(bits, 16 | 24 | 32)
    {
        return Err("--bits must be 16, 24 or 32".to_owned());
    }
    if options.rate == Some(0) {
        return Err("--rate must be greater than zero".to_owned());
    }
    if options.song == Some(0) {
        return Err("--song must be at least 1".to_owned());
    }
    if options.track == Some(0) {
        return Err("--track must be at least 1".to_owned());
    }

    if options.image.is_some() {
        if options.input.is_some() {
            return Err("--input cannot be combined with --image".to_owned());
        }
        if options.rate.is_some() {
            return Err("--rate is only valid in raw mode".to_owned());
        }
        if options.list && options.song.is_some() {
            return Err("--list cannot be combined with --song".to_owned());
        }
        if options.list && options.track.is_some() {
            return Err("--list cannot be combined with --track".to_owned());
        }
        if !options.list && options.song.is_none() {
            return Err(format!("--song is required in image mode\n{USAGE}"));
        }
        if !options.list && options.output.is_none() {
            return Err(format!("--output is required in image mode\n{USAGE}"));
        }
        return Ok(());
    }

    if options.list {
        return Err("--list requires --image".to_owned());
    }
    if options.song.is_some() {
        return Err("--song requires --image".to_owned());
    }
    if options.track.is_some() {
        return Err("--track requires --image".to_owned());
    }
    if options.input.is_none() {
        return Err(format!("raw input file is required\n{USAGE}"));
    }
    Ok(())
}

fn parse_number<T>(name: &str, value: &str) -> Result<T, String>
where
    T: std::str::FromStr,
{
    value
        .parse()
        .map_err(|_| format!("invalid value for {name}: {value}"))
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
#[path = "hd24towav/tests.rs"]
mod tests;
