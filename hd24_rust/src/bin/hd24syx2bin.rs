use std::env;
use std::fs;
use std::io::{self, Write as _};

use hd24_rust::syx::decode_syx;

const USAGE: &str = "\
Usage: hd24syx2bin infile outfile

Convert an Alesis HD24 .syx OS update file to binary.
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
    Ok(format!("Checksum={checksum:x}\n"))
}

fn convert(input: &str, output: &str) -> Result<u8, String> {
    let bytes = fs::read(input)
        .map_err(|error| format!("ERROR : couldn't open {input} for reading: {error}"))?;
    let decoded = decode_syx(&bytes)
        .map_err(|error| format!("ERROR : {input} is not a valid HD24 .syx file: {error}"))?;
    fs::write(output, &decoded.data)
        .map_err(|error| format!("ERROR : couldn't open {output} for writing: {error}"))?;
    Ok(decoded.checksum)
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
#[path = "hd24syx2bin/tests.rs"]
mod tests;
