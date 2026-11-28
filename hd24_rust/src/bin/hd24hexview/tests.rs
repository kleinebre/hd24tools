use super::*;

fn args(items: &[&str]) -> impl Iterator<Item = String> {
    items.iter().map(|item| (*item).to_owned())
}

#[test]
fn parses_device_and_flags() {
    let options = parse_args(args(&[
        "--dev=image.h24",
        "--expert",
        "--force",
        "--header=header.dat",
    ]))
    .unwrap();
    assert_eq!(options.device.as_deref(), Some("image.h24"));
    assert!(options.expert);
    assert!(options.force);
    assert_eq!(options.header.as_deref(), Some("header.dat"));

    let options = parse_args(args(&["--dev", "image.h24"])).unwrap();
    assert_eq!(options.device.as_deref(), Some("image.h24"));

    let options = parse_args(args(&["image.h24"])).unwrap();
    assert_eq!(options.device.as_deref(), Some("image.h24"));
}

#[test]
fn accepts_help_and_rejects_bad_arguments() {
    assert!(parse_args(args(&["--help"])).unwrap().help);
    assert!(parse_args(args(&["-h"])).unwrap().help);
    assert!(parse_args(args(&["--unknown"])).is_err());
    assert!(parse_args(args(&["a.h24", "b.h24"])).is_err());
    assert!(parse_args(args(&["--dev"])).is_err());
    assert!(parse_args(args(&["--header"])).is_err());
}

#[test]
fn device_choice_requires_a_drive() {
    let error = device_choice(&[]).err().unwrap();
    assert!(error.contains("No HD24 drive found"));
}

#[test]
fn device_choice_reports_one_or_many_drives() {
    let one = PathBuf::from("/dev/sdb");
    let (selected, message) = device_choice(&[one]).unwrap();
    assert_eq!(selected, "/dev/sdb");
    assert_eq!(message, "Detected HD24 drive /dev/sdb.\n");

    let drives = [PathBuf::from("/dev/sdb"), PathBuf::from("/dev/sdc")];
    let (selected, message) = device_choice(&drives).unwrap();
    assert_eq!(selected, "/dev/sdb");
    assert!(message.contains("Detected 2 HD24 drives:"));
    assert!(message.contains("  /dev/sdb"));
    assert!(message.contains("  /dev/sdc"));
    assert!(message.contains("Using /dev/sdb."));
}
