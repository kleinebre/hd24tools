use std::env;
use std::fs;
use std::io::{self, Write as _};

use hd24_rust::syx::{apply_os_checksum, encode_syx, pad_to_group, set_os_length};

const USAGE: &str = "\
Usage: hd24bin2syx infile outfile

Convert a decoded Alesis HD24 OS binary to a .syx update file.
The OS length and code checksum fields are updated automatically.
";

fn main() {
    match run() {
        Ok(message) => write_stdout(&message),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

fn write_stdout(message: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(message.as_bytes());
}

fn run() -> Result<String, String> {
    let options = parse_args(env::args().skip(1))?;
    if options.help {
        return Ok(USAGE.to_owned());
    }
    let checksum = convert(&options.input, &options.output)?;
    Ok(format!("Checksum={checksum:08x}\n"))
}

fn convert(input: &str, output: &str) -> Result<u32, String> {
    let mut data = fs::read(input)
        .map_err(|error| format!("ERROR : couldn't open {input} for reading: {error}"))?;
    let checksum = prepare_image(input, &mut data)?;
    let syx = encode_syx(&data);
    fs::write(output, &syx)
        .map_err(|error| format!("ERROR : couldn't open {output} for writing: {error}"))?;
    Ok(checksum)
}

fn prepare_image(input: &str, data: &mut Vec<u8>) -> Result<u32, String> {
    set_os_length(data)
        .map_err(|error| format!("ERROR : {input} is not a valid HD24 OS image: {error}"))?;
    let checksum = apply_os_checksum(data)
        .map_err(|error| format!("ERROR : {input} is not a valid HD24 OS image: {error}"))?;
    pad_to_group(data);
    Ok(checksum)
}

#[derive(Debug, Default)]
struct Options {
    input: String,
    output: String,
    help: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut positional = Vec::new();
    for argument in args {
        if argument == "-h" || argument == "--help" {
            return Ok(Options {
                help: true,
                ..Options::default()
            });
        }
        positional.push(argument);
    }

    match positional.as_slice() {
        [input, output] => Ok(Options {
            input: input.clone(),
            output: output.clone(),
            help: false,
        }),
        _ => Err(USAGE.to_owned()),
    }
}

#[cfg(test)]
#[path = "hd24bin2syx/tests.rs"]
mod tests;
