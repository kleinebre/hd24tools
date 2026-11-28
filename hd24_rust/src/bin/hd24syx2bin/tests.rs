use super::*;
use hd24_rust::syx::encode_syx;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const LENGTH_OFFSET: usize = 0x2c;
const LENGTH_END: usize = LENGTH_OFFSET + 4;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str, extension: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24syx2bin_{}_{}_{}.{}",
            std::process::id(),
            tag,
            id,
            extension
        ));
        Self(path)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }

    fn as_str(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn args(items: &[&str]) -> impl Iterator<Item = String> {
    items.iter().map(|item| (*item).to_owned())
}

fn binary_with_length(length: usize) -> Vec<u8> {
    let mut data: Vec<u8> = (0..length).map(|index| (index % 256) as u8).collect();
    data[..8].copy_from_slice(b"HD24CODE");
    let declared = u32::try_from(data.len()).unwrap();
    data[LENGTH_OFFSET..LENGTH_END].copy_from_slice(&declared.to_be_bytes());
    data
}

#[test]
fn parses_two_positional_arguments() {
    let options = parse_args(args(&["in.syx", "out.bin"])).unwrap();
    assert_eq!(options.input, "in.syx");
    assert_eq!(options.output, "out.bin");
    assert!(!options.help);
}

#[test]
fn accepts_help_flags() {
    assert!(parse_args(args(&["--help"])).unwrap().help);
    assert!(parse_args(args(&["-h"])).unwrap().help);
}

#[test]
fn rejects_wrong_argument_count() {
    assert!(parse_args(args(&[])).is_err());
    assert!(parse_args(args(&["in.syx"])).is_err());
    assert!(parse_args(args(&["a", "b", "c"])).is_err());
}

#[test]
fn converts_a_syx_file_to_binary() {
    let payload = binary_with_length(96);
    let syx = encode_syx(&payload);
    let input = TempPath::new("in", "syx");
    let output = TempPath::new("out", "bin");
    std::fs::write(input.path(), &syx).unwrap();

    let checksum = convert(input.as_str(), output.as_str()).unwrap();

    assert_eq!(std::fs::read(output.path()).unwrap(), payload);
    let expected = payload
        .iter()
        .fold(0u8, |sum, &byte| sum.wrapping_add(byte));
    assert_eq!(checksum, expected);
}

#[test]
fn reports_missing_input_file() {
    let input = TempPath::new("missing", "syx");
    let output = TempPath::new("out", "bin");

    let error = convert(input.as_str(), output.as_str()).unwrap_err();

    assert!(error.contains("for reading"));
}

#[test]
fn reports_invalid_syx_file() {
    let input = TempPath::new("invalid", "syx");
    let output = TempPath::new("out", "bin");
    std::fs::write(input.path(), b"not sysex").unwrap();

    let error = convert(input.as_str(), output.as_str()).unwrap_err();

    assert!(error.contains("not a valid HD24 .syx file"));
}
