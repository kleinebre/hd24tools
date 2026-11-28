use super::*;
use hd24_rust::syx::{
    OS_CHECKSUM_END, OS_CHECKSUM_OFFSET, SYSEX_END, SYX_HEADER_LEN, SYX_PREFIX, decode_syx,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str, extension: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24bin2syx_{}_{}_{}.{}",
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

fn os_image(code: &[u8]) -> Vec<u8> {
    let mut data = vec![0u8; 0x30];
    data[..8].copy_from_slice(b"HD24CODE");
    data.extend_from_slice(code);
    data
}

fn expected_image(code: &[u8]) -> (Vec<u8>, u32) {
    let mut data = os_image(code);
    set_os_length(&mut data).unwrap();
    let checksum = apply_os_checksum(&mut data).unwrap();
    (data, checksum)
}

#[test]
fn parses_two_positional_arguments() {
    let options = parse_args(args(&["in.bin", "out.syx"])).unwrap();
    assert_eq!(options.input, "in.bin");
    assert_eq!(options.output, "out.syx");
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
    assert!(parse_args(args(&["in.bin"])).is_err());
    assert!(parse_args(args(&["a", "b", "c"])).is_err());
}

#[test]
fn converts_a_binary_to_syx() {
    let code = [0xde, 0xad, 0xbe, 0xef];
    let (expected, expected_checksum) = expected_image(&code);
    let input = TempPath::new("in", "bin");
    let output = TempPath::new("out", "syx");
    std::fs::write(input.path(), os_image(&code)).unwrap();

    let checksum = convert(input.as_str(), output.as_str()).unwrap();

    let syx = std::fs::read(output.path()).unwrap();
    let decoded = decode_syx(&syx).unwrap();
    assert_eq!(checksum, expected_checksum);
    assert_eq!(&syx[..SYX_HEADER_LEN], &SYX_PREFIX);
    assert_eq!(syx.last(), Some(&SYSEX_END));
    assert_eq!(decoded.declared_length, Some(expected.len() as u32));
    assert_eq!(&decoded.data[..expected.len()], &expected[..]);
    assert_eq!(
        &decoded.data[OS_CHECKSUM_OFFSET..OS_CHECKSUM_END],
        &expected_checksum.to_be_bytes()
    );
}

#[test]
fn pads_the_last_group_to_eight_encoded_bytes() {
    let code = [0x01, 0x02, 0x03];
    let input = TempPath::new("in", "bin");
    let output = TempPath::new("out", "syx");
    std::fs::write(input.path(), os_image(&code)).unwrap();

    convert(input.as_str(), output.as_str()).unwrap();

    let syx = std::fs::read(output.path()).unwrap();
    let encoded_len = syx.len() - SYX_HEADER_LEN - 1;
    assert!(encoded_len > 0);
    assert_eq!(encoded_len % 8, 0);
}

#[test]
fn reports_missing_input_file() {
    let input = TempPath::new("missing", "bin");
    let output = TempPath::new("out", "syx");

    let error = convert(input.as_str(), output.as_str()).unwrap_err();

    assert!(error.contains("for reading"));
}

#[test]
fn reports_short_input_file() {
    let input = TempPath::new("short", "bin");
    let output = TempPath::new("out", "syx");
    std::fs::write(input.path(), b"HD24CODE").unwrap();

    let error = convert(input.as_str(), output.as_str()).unwrap_err();

    assert!(error.contains("not a valid HD24 OS image"));
}
