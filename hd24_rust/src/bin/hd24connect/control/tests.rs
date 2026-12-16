#![cfg(unix)]

use super::*;
use hd24_rust::{CopyFormat, DEFAULT_SPLIT_BYTES};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_socket() -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "hd24connect_control_{}_{}.sock",
        std::process::id(),
        id
    ))
}

#[test]
fn parses_tab_commands_with_aliases() {
    assert_eq!(
        parse_command("tab project/song").unwrap(),
        Command::SelectTab(Tab::ProjectSong)
    );
    assert_eq!(
        parse_command("tab copy-to-pc").unwrap(),
        Command::SelectTab(Tab::CopyToPc)
    );
    assert_eq!(
        parse_command("tab DRIVE").unwrap(),
        Command::SelectTab(Tab::Drive)
    );
    assert_eq!(
        parse_command("tab copy-to-hd24").unwrap(),
        Command::SelectTab(Tab::CopyToHd24)
    );
    assert_eq!(
        parse_command("tab tohd24").unwrap(),
        Command::SelectTab(Tab::CopyToHd24)
    );
    assert_eq!(
        parse_command("tab hd24-to-hd24").unwrap(),
        Command::SelectTab(Tab::Hd24ToHd24)
    );
    assert_eq!(Tab::CopyToHd24.index(), 5);
    assert_eq!(Tab::Hd24ToHd24.index(), 6);
}

#[test]
fn parses_track_slip_commands() {
    assert_eq!(
        parse_command("track-slip 3 480").unwrap(),
        Command::TrackSlip(3, 480)
    );
    assert_eq!(
        parse_command("track-slip 24 -8160").unwrap(),
        Command::TrackSlip(24, -8160)
    );
    assert!(parse_command("track-slip 0 1").is_err());
    assert!(parse_command("track-slip 25 1").is_err());
    assert!(parse_command("track-slip 1 nope").is_err());
    assert!(parse_command("track-slip 1").is_err());
}

#[test]
fn snapshot_reports_track_slips() {
    let snapshot = Snapshot {
        track_slips: vec![0, 480, -240],
        ..Snapshot::default()
    };
    assert!(snapshot.text().contains("track_slips=0,480,-240\n"));
}

#[test]
fn parses_copy_to_hd24_commands() {
    assert_eq!(
        parse_command("to-hd24-file 3 /tmp/source.wav").unwrap(),
        Command::ToHd24File(3, PathBuf::from("/tmp/source.wav"))
    );
    assert_eq!(
        parse_command("to-hd24-action 3 mono").unwrap(),
        Command::ToHd24Action(3, 2)
    );
    assert_eq!(
        parse_command("to-hd24-action 3 tr7").unwrap(),
        Command::ToHd24Action(3, 9)
    );
    assert_eq!(
        parse_command("to-hd24-transfer").unwrap(),
        Command::ToHd24Transfer
    );
    assert!(parse_command("to-hd24-file 0 /tmp/source.wav").is_err());
    assert!(parse_command("to-hd24-action 25 erase").is_err());
    assert!(parse_command("to-hd24-action 1 channel27").is_err());
}

#[test]
fn parses_transfer_detail_commands() {
    assert_eq!(
        parse_command("transfer-image /tmp/weekend.h24 Example Weekend").unwrap(),
        Command::TransferImage(
            PathBuf::from("/tmp/weekend.h24"),
            "Example".to_owned(),
            "Weekend".to_owned()
        )
    );
    assert_eq!(
        parse_command("transfer-song weekend_v1 44100 16").unwrap(),
        Command::TransferSong("weekend_v1".to_owned(), 44_100, 16)
    );
    assert_eq!(
        parse_command("transfer-copies 4").unwrap(),
        Command::TransferCopies(4)
    );
    assert_eq!(
        parse_command("transfer-list /tmp/tracks.txt").unwrap(),
        Command::TransferList(PathBuf::from("/tmp/tracks.txt"))
    );
    assert_eq!(
        parse_command("transfer-overwrite on").unwrap(),
        Command::TransferOverwrite(true)
    );
    assert_eq!(parse_command("transfer-run").unwrap(), Command::TransferRun);
    assert_eq!(
        parse_command("transfer-clear").unwrap(),
        Command::TransferClear
    );
    assert!(parse_command("transfer-copies 0").is_err());
    assert!(parse_command("transfer-song song 12345 16").is_err());
    assert!(parse_command("transfer-song song 44100 25").is_err());
    assert!(parse_command("transfer-overwrite maybe").is_err());
}

#[test]
fn parses_drive_safety_commands() {
    assert_eq!(
        parse_command("drive-safety on").unwrap(),
        Command::DriveSafety(true)
    );
    assert_eq!(
        parse_command("drive-safety off").unwrap(),
        Command::DriveSafety(false)
    );
    assert!(parse_command("drive-safety maybe").is_err());
}

#[test]
fn parses_project_and_song_indices() {
    assert_eq!(
        parse_command("project 2").unwrap(),
        Command::SelectProject(2)
    );
    assert_eq!(parse_command("song 0").unwrap(), Command::SelectSong(0));
    assert!(parse_command("song nope").is_err());
}

#[test]
fn parses_lengthen_commands() {
    assert_eq!(
        parse_command("lengthen 96000 silence").unwrap(),
        Command::LengthenSong(96_000, true)
    );
    assert_eq!(
        parse_command("LENGTHEN 48000 keep").unwrap(),
        Command::LengthenSong(48_000, false)
    );
    assert!(parse_command("lengthen 100").is_err());
    assert!(parse_command("lengthen nope silence").is_err());
    assert!(parse_command("lengthen 100 erase").is_err());
}

#[test]
fn parses_image_commands() {
    assert_eq!(
        parse_command("save-image new /tmp/output.h24").unwrap(),
        Command::SaveImage(PathBuf::from("/tmp/output.h24"), false)
    );
    assert_eq!(
        parse_command("save-image OVERWRITE /tmp/output.h24").unwrap(),
        Command::SaveImage(PathBuf::from("/tmp/output.h24"), true)
    );
    assert_eq!(
        parse_command("format-image /tmp/drive.h24 Studio Album").unwrap(),
        Command::FormatImage(
            PathBuf::from("/tmp/drive.h24"),
            "Studio".to_owned(),
            "Album".to_owned()
        )
    );
    assert!(parse_command("save-image maybe /tmp/output.h24").is_err());
    assert!(parse_command("format-image /tmp/drive.h24 Studio").is_err());
}

#[test]
fn parses_header_and_recovery_commands() {
    assert_eq!(
        parse_command("save-header new /tmp/livefix.h24").unwrap(),
        Command::SaveHeader(PathBuf::from("/tmp/livefix.h24"), false)
    );
    assert_eq!(
        parse_command("load-header /tmp/livefix.h24").unwrap(),
        Command::LoadHeader(PathBuf::from("/tmp/livefix.h24"))
    );
    assert_eq!(
        parse_command("recover 96000").unwrap(),
        Command::RecoverSong(96_000)
    );
    assert!(parse_command("load-header").is_err());
    assert!(parse_command("recover nope").is_err());
}

#[test]
fn parses_orphan_commands() {
    assert_eq!(parse_command("orphans").unwrap(), Command::Orphans);
    assert_eq!(
        parse_command("recover-orphans").unwrap(),
        Command::RecoverOrphans
    );
}

#[test]
fn parses_copy_commands() {
    assert_eq!(
        parse_command("copy new /tmp/export").unwrap(),
        Command::CopyToPc(PathBuf::from("/tmp/export"), false)
    );
    assert_eq!(
        parse_command("copy OVERWRITE /tmp/export").unwrap(),
        Command::CopyToPc(PathBuf::from("/tmp/export"), true)
    );
    assert_eq!(
        parse_command("copy-tracks all").unwrap(),
        Command::CopyTracks(TrackSelection::All)
    );
    assert_eq!(
        parse_command("copy-tracks none").unwrap(),
        Command::CopyTracks(TrackSelection::None)
    );
    assert_eq!(
        parse_command("copy-tracks invert").unwrap(),
        Command::CopyTracks(TrackSelection::Invert)
    );
    assert_eq!(
        parse_command("copy-tracks 1,3,24").unwrap(),
        Command::CopyTracks(TrackSelection::List(vec![1, 3, 24]))
    );
    assert_eq!(
        parse_command("copy-format wav16").unwrap(),
        Command::CopyFormat(CopyFormat::Wav16)
    );
    assert_eq!(
        parse_command("copy-format 32").unwrap(),
        Command::CopyFormat(CopyFormat::Wav32)
    );
    assert_eq!(
        parse_command("copy-rate 96000").unwrap(),
        Command::CopyRate(Some(96_000))
    );
    assert_eq!(
        parse_command("copy-rate none").unwrap(),
        Command::CopyRate(None)
    );
    assert_eq!(
        parse_command("copy-range 10 20").unwrap(),
        Command::CopyRange(Some((10, 20)))
    );
    assert_eq!(
        parse_command("copy-range none").unwrap(),
        Command::CopyRange(None)
    );
    assert_eq!(
        parse_command("copy-split on").unwrap(),
        Command::CopySplit(Some(DEFAULT_SPLIT_BYTES))
    );
    assert_eq!(
        parse_command("copy-split 1000").unwrap(),
        Command::CopySplit(Some(1000))
    );
    assert_eq!(
        parse_command("copy-split off").unwrap(),
        Command::CopySplit(None)
    );
    assert_eq!(
        parse_command("copy-mix left").unwrap(),
        Command::CopyMix(MixdownSelection::Left)
    );
    assert_eq!(
        parse_command("copy-mix BOTH").unwrap(),
        Command::CopyMix(MixdownSelection::Both)
    );
    assert_eq!(
        parse_command("copy-mix none").unwrap(),
        Command::CopyMix(MixdownSelection::None)
    );

    assert!(parse_command("copy maybe /tmp/export").is_err());
    assert!(parse_command("copy-tracks 0").is_err());
    assert!(parse_command("copy-tracks 25").is_err());
    assert!(parse_command("copy-format flac").is_err());
    assert!(parse_command("copy-rate 0").is_err());
    assert!(parse_command("copy-range 10").is_err());
    assert!(parse_command("copy-split 0").is_err());
    assert!(parse_command("copy-split nope").is_err());
    assert!(parse_command("copy-mix middle").is_err());
}

#[test]
fn parses_full_copy_format_variants() {
    assert_eq!(
        parse_command("copy-format 24").unwrap(),
        Command::CopyFormat(CopyFormat::Wav24)
    );
    assert_eq!(
        parse_command("copy-format wav24 stereo").unwrap(),
        Command::CopyFormat(CopyFormat::Wav24Stereo)
    );
    assert_eq!(
        parse_command("copy-format aif-multi").unwrap(),
        Command::CopyFormat(CopyFormat::Aiff24Multi)
    );
    assert_eq!(
        parse_command("copy-format aiff_24_stereo").unwrap(),
        Command::CopyFormat(CopyFormat::Aiff24Stereo)
    );
}

#[test]
fn parses_recorder_commands() {
    assert_eq!(
        parse_command("play").unwrap(),
        Command::Recorder(RecorderCommand::Play)
    );
    assert_eq!(
        parse_command("rec-pause").unwrap(),
        Command::Recorder(RecorderCommand::Pause)
    );
    assert_eq!(
        parse_command("stop").unwrap(),
        Command::Recorder(RecorderCommand::Stop)
    );
    assert_eq!(
        parse_command("rec-seek 96000").unwrap(),
        Command::Recorder(RecorderCommand::Seek(96_000))
    );
    assert_eq!(
        parse_command("rec-loop on").unwrap(),
        Command::Recorder(RecorderCommand::Loop(true))
    );
    assert_eq!(
        parse_command("rec-arm 3 off").unwrap(),
        Command::Recorder(RecorderCommand::Arm(3, false))
    );
    assert_eq!(
        parse_command("rec-arm-toggle 3").unwrap(),
        Command::Recorder(RecorderCommand::ArmToggle(3))
    );
    assert_eq!(
        parse_command("rec-arm-all on").unwrap(),
        Command::Recorder(RecorderCommand::ArmAll(true))
    );
    assert_eq!(
        parse_command("rec-arm-range 2 5 on").unwrap(),
        Command::Recorder(RecorderCommand::ArmRange(2, 5, true))
    );
    assert_eq!(
        parse_command("rec-jog 3").unwrap(),
        Command::Recorder(RecorderCommand::Jog(3))
    );
    assert_eq!(
        parse_command("rec-jog -2").unwrap(),
        Command::Recorder(RecorderCommand::Jog(-2))
    );
    assert_eq!(
        parse_command("rec-auto-input on").unwrap(),
        Command::Recorder(RecorderCommand::AutoInput(true))
    );
    assert_eq!(
        parse_command("rec-all-input off").unwrap(),
        Command::Recorder(RecorderCommand::AllInput(false))
    );
    assert_eq!(
        parse_command("rec-auto-rec on").unwrap(),
        Command::Recorder(RecorderCommand::AutoRec(true))
    );
    assert_eq!(
        parse_command("rec-auto-rec off").unwrap(),
        Command::Recorder(RecorderCommand::AutoRec(false))
    );
    assert_eq!(
        parse_command("rec-rew").unwrap(),
        Command::Recorder(RecorderCommand::Rewind)
    );
    assert_eq!(
        parse_command("rec-ffwd").unwrap(),
        Command::Recorder(RecorderCommand::FastForward)
    );
    assert_eq!(
        parse_command("rec-setloc hold").unwrap(),
        Command::Recorder(RecorderCommand::SetLocate(SetLocateAction::Hold))
    );
    assert_eq!(
        parse_command("rec-setloc click-release").unwrap(),
        Command::Recorder(RecorderCommand::SetLocate(SetLocateAction::ClickRelease))
    );
    assert_eq!(
        parse_command("rec-setloc on").unwrap(),
        Command::Recorder(RecorderCommand::SetLocate(SetLocateAction::Hold))
    );
    assert_eq!(
        parse_command("rec-setloc off").unwrap(),
        Command::Recorder(RecorderCommand::SetLocate(SetLocateAction::Off))
    );
    assert_eq!(
        parse_command("rec-locate loopstart").unwrap(),
        Command::Recorder(RecorderCommand::Locate(RecorderLocatePoint::LoopStart))
    );
    assert_eq!(
        parse_command("rec-locate loopend").unwrap(),
        Command::Recorder(RecorderCommand::Locate(RecorderLocatePoint::LoopEnd))
    );
    assert_eq!(
        parse_command("rec-locate punchin").unwrap(),
        Command::Recorder(RecorderCommand::Locate(RecorderLocatePoint::PunchIn))
    );
    assert_eq!(
        parse_command("rec-locate punchout").unwrap(),
        Command::Recorder(RecorderCommand::Locate(RecorderLocatePoint::PunchOut))
    );
    assert_eq!(
        parse_command("rec-leds on").unwrap(),
        Command::Recorder(RecorderCommand::LedTest(true))
    );
    assert_eq!(
        parse_command("rec-leds off").unwrap(),
        Command::Recorder(RecorderCommand::LedTest(false))
    );
    assert_eq!(
        parse_command("rec-peakmode").unwrap(),
        Command::Recorder(RecorderCommand::PeakMode)
    );
    assert_eq!(
        parse_command("rec-peakclear").unwrap(),
        Command::Recorder(RecorderCommand::PeakClear)
    );
    assert_eq!(
        parse_command("rec-preview /tmp/preview").unwrap(),
        Command::Recorder(RecorderCommand::Preview(PathBuf::from("/tmp/preview")))
    );
    assert!(parse_command("rec-peakmode on").is_err());
    assert!(parse_command("rec-peakclear on").is_err());
    assert!(parse_command("rec-seek nope").is_err());
    assert!(parse_command("rec-loop maybe").is_err());
    assert!(parse_command("rec-arm 0 on").is_err());
    assert!(parse_command("rec-arm-toggle 0").is_err());
    assert!(parse_command("rec-arm-toggle 25").is_err());
    assert!(parse_command("rec-arm-all maybe").is_err());
    assert!(parse_command("rec-arm-range 0 5 on").is_err());
    assert!(parse_command("rec-arm-range 2 25 on").is_err());
    assert!(parse_command("rec-arm-range 2 5 maybe").is_err());
    assert!(parse_command("rec-arm-range 2 on").is_err());
    assert!(parse_command("rec-jog nope").is_err());
    assert!(parse_command("rec-jog 1 2").is_err());
    assert!(parse_command("rec-auto-input maybe").is_err());
    assert!(parse_command("rec-all-input maybe").is_err());
    assert!(parse_command("rec-auto-rec maybe").is_err());
    assert!(parse_command("rec-auto-rec 1 2").is_err());
    assert!(parse_command("rec-rew 1").is_err());
    assert!(parse_command("rec-ffwd 1").is_err());
    assert!(parse_command("rec-setloc maybe").is_err());
    assert!(parse_command("rec-locate editin").is_err());
    assert!(parse_command("rec-leds maybe").is_err());
    assert!(parse_command("rec-preview").is_err());
}

#[test]
fn parses_mixer_commands() {
    assert_eq!(
        parse_command("mix-select 4").unwrap(),
        Command::Mixer(MixerCommand::Select(4))
    );
    assert_eq!(
        parse_command("mix-fader 2 84.5").unwrap(),
        Command::Mixer(MixerCommand::Fader(2, 84.5))
    );
    assert_eq!(
        parse_command("mix-pan 2 -0.5").unwrap(),
        Command::Mixer(MixerCommand::Pan(2, -0.5))
    );
    assert_eq!(
        parse_command("mix-mute 2 true").unwrap(),
        Command::Mixer(MixerCommand::Mute(2, true))
    );
    assert_eq!(
        parse_command("mix-solo 2 1").unwrap(),
        Command::Mixer(MixerCommand::Solo(2, true))
    );
    assert_eq!(
        parse_command("mix-bypass 2 off").unwrap(),
        Command::Mixer(MixerCommand::Bypass(2, false))
    );
    assert_eq!(
        parse_command("mix-load /tmp/settings.mix").unwrap(),
        Command::Mixer(MixerCommand::Load(PathBuf::from("/tmp/settings.mix")))
    );
    assert_eq!(
        parse_command("mix-save /tmp/settings.mix").unwrap(),
        Command::Mixer(MixerCommand::Save(PathBuf::from("/tmp/settings.mix")))
    );
    assert!(parse_command("mix-select 25").is_err());
    assert!(parse_command("mix-fader 1 nan").is_err());
    assert!(parse_command("mix-pan 1").is_err());
    assert!(parse_command("mix-save").is_err());
}

#[test]
fn rejects_unknown_commands() {
    assert!(parse_command("").is_err());
    assert!(parse_command("tab unknown").is_err());
    assert!(parse_command("jump 1").is_err());
}

#[test]
fn parses_transfer_cancel() {
    assert_eq!(
        parse_command("transfer-cancel").unwrap(),
        Command::TransferCancel
    );
    assert!(parse_command("transfer-cancel now").is_err());
}

#[test]
fn snapshot_renders_none_and_values() {
    let snapshot = Snapshot {
        tab: "Project/Song".to_owned(),
        tab_visible: true,
        project: Some(1),
        song: Some(2),
        project_count: 4,
        song_count: 5,
        status_message: "Ready".to_owned(),
        drive_write_enabled: true,
        audio_backend: "null".to_owned(),
        audio_running: true,
        copy_format: CopyFormat::Aiff24Stereo,
        ..Snapshot::default()
    };

    let text = snapshot.text();
    assert!(text.contains("tab=Project/Song"));
    assert!(text.contains("tab_visible=true"));
    assert!(text.contains("project=1"));
    assert!(text.contains("song=2"));
    assert!(text.contains("projects=4"));
    assert!(text.contains("songs=5"));
    assert!(text.contains("transport=STOP"));
    assert!(text.contains("position_wample=0"));
    assert!(text.contains("loop_enabled=false"));
    assert!(text.contains("set_locate=false"));
    assert!(text.contains("auto_input=false"));
    assert!(text.contains("auto_rec=false"));
    assert!(text.contains("all_input=false"));
    assert!(text.contains("selected_channel=0"));

    assert!(text.contains("mixer_bypass=true"));
    assert!(text.contains("master_fader=90"));
    assert!(text.contains("status_message=Ready"));
    assert!(text.contains("drive_write_enabled=true"));
    assert!(text.contains("audio_backend=null"));
    assert!(text.contains("audio_running=true"));
    assert!(text.contains("copy_format=aiff_24_stereo"));
    assert!(text.contains("transfer_image=none"));
    assert!(text.contains("transfer_volume=Drive Name"));
    assert!(text.contains("transfer_project=Proj Name"));
    assert!(text.contains("transfer_song=Song Name"));
    assert!(text.contains("transfer_rate=48000"));
    assert!(text.contains("transfer_tracks=24"));
    assert!(text.contains("transfer_copies=4"));
    assert!(text.contains("transfer_list=none"));
    assert!(text.contains("transfer_sources=0"));
    assert!(text.contains("transfer_overwrite=false"));
    assert!(text.contains("transfer_running=false"));
    assert!(text.contains("transfer_percent=0"));
    assert!(text.contains("transfer_cancelled=false"));
}

#[test]
fn socket_server_forwards_commands_and_reports_state() {
    let path = temp_socket();
    let (sender, receiver) = mpsc::channel();
    let (cancel_sender, cancel_receiver) = mpsc::channel();
    let server = start_socket_server(
        &path,
        move |command| {
            let _ = sender.send(command);
        },
        move || {
            let _ = cancel_sender.send(());
        },
        || Snapshot {
            tab: "Drive".to_owned(),
            tab_visible: true,
            project: None,
            song: None,
            project_count: 4,
            song_count: 0,
            ..Snapshot::default()
        },
    )
    .unwrap();

    let mut stream = UnixStream::connect(&path).unwrap();
    writeln!(stream, "tab project/song").unwrap();
    stream.flush().unwrap();
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
        Command::SelectTab(Tab::ProjectSong)
    );

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader.read_line(&mut response).unwrap();
    assert_eq!(response, "ok\n");

    writeln!(reader.get_mut(), "state").unwrap();
    reader.get_mut().flush().unwrap();
    let mut state = String::new();
    for _ in 0..6 {
        state.clear();
        reader.read_line(&mut state).unwrap();
    }
    assert!(state.starts_with("songs="));
    for _ in 0..60 {
        state.clear();
        reader.read_line(&mut state).unwrap();
        if state.starts_with("transfer_cancelled=") {
            break;
        }
    }
    assert!(state.starts_with("transfer_cancelled="));

    writeln!(reader.get_mut(), "transfer-cancel").unwrap();
    reader.get_mut().flush().unwrap();
    let mut response = String::new();
    reader.read_line(&mut response).unwrap();
    assert_eq!(response, "ok\n");
    assert_eq!(
        receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
        Command::TransferCancel
    );
    assert_eq!(cancel_receiver.recv_timeout(Duration::from_secs(1)), Ok(()));

    drop(server);
    assert!(!path.exists());
}

#[test]
fn snapshot_includes_realtime_recording_fields() {
    let text = Snapshot::default().text();
    let keys = [
        "record_ready",
        "recording",
        "rehearse",
        "punch_enabled",
        "punch_in_wample",
        "punch_out_wample",
        "input_routing",
        "armed_tracks",
        "capture_rate",
        "rate_mismatch",
        "drive_bytes_per_second",
        "capture_bytes_per_second",
        "drive_speed_ok",
    ];

    for key in keys {
        assert!(text.contains(&format!("{key}=")), "missing {key}");
    }
}

#[test]
fn parses_realtime_recording_commands() {
    assert!(parse_command("rec-record on").is_ok());
    assert!(parse_command("rec-record off").is_ok());
    assert!(parse_command("rec-rehearse on").is_ok());
    assert!(parse_command("rec-punch on").is_ok());
    assert!(parse_command("rec-route l-odd-r-even").is_ok());
    assert!(parse_command("rec-route r-odd-l-even").is_ok());
    assert!(parse_command("rec-route mix-to-mono").is_ok());
    assert!(parse_command("rec-route left-only").is_ok());
    assert!(parse_command("rec-route right-only").is_ok());
    assert!(parse_command("rec-route sideways").is_err());
}

#[test]
fn parses_track_selection_commands() {
    assert_eq!(
        parse_command("track-select 3").unwrap(),
        Command::Recorder(RecorderCommand::TrackSelectToggle(3))
    );
    assert_eq!(
        parse_command("rec-track-select 24").unwrap(),
        Command::Recorder(RecorderCommand::TrackSelectToggle(24))
    );
    assert!(parse_command("track-select 0").is_err());
    assert!(parse_command("rec-track-select 25").is_err());
    assert!(parse_command("track-select").is_err());
}
