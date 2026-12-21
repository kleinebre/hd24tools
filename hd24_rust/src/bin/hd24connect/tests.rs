use super::*;
use crate::control::{PeakMode, parse_command};
use fltk::app::prefs::Root;
use hd24_rust::catalog::SongCatalog;
use hd24_rust::format::{
    AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image,
};
use hd24_rust::{
    BitTable, CaptureSink, CopyFormat, ImportWarning, LOCATE_EDIT_IN, LOCATE_EDIT_OUT,
    LOCATE_LOOP_END, LOCATE_LOOP_START, LOCATE_POINT_COUNT, LOCATE_PUNCH_IN, LOCATE_PUNCH_OUT,
    SECTOR_SIZE, SampleFormat, SectorSource, Superblock, WavWriter, WordSwapSource,
    decode_be_sample, encode_le_sample, open_sector_source, required_capture_bytes_per_second,
    sample_bytes, set_song_locate_position,
};
use std::fs::File;
use std::panic::{self, AssertUnwindSafe};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct GuiThread {
    jobs: mpsc::Sender<Box<dyn FnOnce() + Send>>,
}

fn gui_thread() -> &'static GuiThread {
    static GUI: OnceLock<GuiThread> = OnceLock::new();
    GUI.get_or_init(|| {
        let (jobs, receiver) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || {
            let _app = app::App::default();
            for job in receiver {
                job();
                if let Some(windows) = app::windows() {
                    for mut window in windows {
                        window.hide();
                    }
                }
            }
        });
        GuiThread { jobs }
    })
}

fn on_gui_thread<F>(test: F)
where
    F: FnOnce() + Send + 'static,
{
    let (done_tx, done_rx) = mpsc::channel();
    let job = Box::new(move || {
        let outcome = panic::catch_unwind(AssertUnwindSafe(test));
        let _ = done_tx.send(outcome);
    });
    gui_thread().jobs.send(job).expect("GUI thread stopped");
    match done_rx.recv().expect("GUI thread stopped") {
        Ok(()) => {}
        Err(payload) => panic::resume_unwind(payload),
    }
}

struct LcdRestoreGuard;

impl Drop for LcdRestoreGuard {
    fn drop(&mut self) {
        fluid_setup::lcd_restore_song_info();
    }
}

struct RecorderRestoreGuard(hd24_rust::RecorderState);

impl RecorderRestoreGuard {
    fn new(state: hd24_rust::RecorderState) -> Self {
        let previous = recorder::state();
        recorder::replace_state_without_refresh(state);
        Self(previous)
    }
}

impl Drop for RecorderRestoreGuard {
    fn drop(&mut self) {
        recorder::replace_state_without_refresh(self.0.clone());
    }
}

fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("missing function: {signature}"));
    let open = source[start..]
        .find('{')
        .unwrap_or_else(|| panic!("missing body: {signature}"));
    let body_start = start + open;
    let mut depth = 0usize;
    for (offset, character) in source[body_start..].char_indices() {
        if character == '{' {
            depth += 1;
        }
        if character == '}' {
            depth -= 1;
            if depth == 0 {
                return &source[body_start..body_start + offset + 1];
            }
        }
    }
    panic!("unterminated body: {signature}");
}

fn enable_drive_write_mode() {
    apply_command(Command::DriveSafety(true));
}

fn reset_mixer_state() {
    mixer::set_global_bypass(true);
    mixer::set_global_eq(true);
    mixer::set_mono(false);
    mixer::set_master_fader(90.0);
    mixer::select_channel(0).unwrap();
    let frequencies = [100.0, 600.0, 1600.0, 6000.0];
    for track in 0..hd24_rust::MIXER_CHANNELS {
        mixer::set_fader(track, 90.0).unwrap();
        mixer::set_pan(track, 0.0).unwrap();
        mixer::set_mute(track, false).unwrap();
        mixer::set_solo(track, false).unwrap();
        mixer::set_channel_bypass(track, false).unwrap();
        for (band, frequency) in frequencies
            .into_iter()
            .take(hd24_rust::EQ_BANDS)
            .enumerate()
        {
            mixer::set_eq_gain(track, band, 0.0).unwrap();
            mixer::set_eq_frequency(track, band, frequency).unwrap();
            mixer::set_eq_band_enabled(track, band, true).unwrap();
        }
    }
}

fn recv_control_command(receiver: &app::Receiver<Command>) -> Command {
    for _ in 0..100 {
        if let Some(command) = receiver.recv() {
            return command;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("control command was not sent");
}

fn recv_control_command_with_wait(receiver: &app::Receiver<Command>) -> Command {
    for _ in 0..200 {
        if let Some(command) = receiver.recv() {
            return command;
        }
        app::wait();
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("control command was not sent");
}

fn lcd_matrix_char(gif: &str) -> char {
    match gif {
        "HD24_matrix_writeprotected.gif" => '\u{1}',
        "HD24_matrix_writeenabled.gif" => '\u{2}',
        "HD24_matrix_arrowleft.gif" => '\u{3}',
        "HD24_matrix_arrowright.gif" => '\u{4}',
        _ => {
            let digits = gif
                .strip_prefix("HD24_matrix_")
                .and_then(|value| value.strip_suffix(".gif"))
                .unwrap_or_else(|| panic!("unexpected LCD gif: {gif}"));
            let code = digits
                .parse::<u8>()
                .unwrap_or_else(|_| panic!("unexpected LCD code: {gif}"));
            char::from(code)
        }
    }
}

fn recorder_lcd_lines() -> [String; 2] {
    let mut lines = [String::new(), String::new()];
    for (index, line) in lines.iter_mut().enumerate() {
        let line_number = index + 1;
        for column in 0..16 {
            let id = format!("recorder_visual_lcd_l{line_number}c{column:x}");
            let gif = fluid_setup::visual_gif(&id)
                .unwrap_or_else(|| panic!("missing LCD cache entry: {id}"));
            line.push(lcd_matrix_char(&gif));
        }
    }
    lines
}

fn recorder_lcd_text() -> String {
    recorder_lcd_lines().concat()
}

fn widget_screen_x<W: WidgetExt>(widget: &W) -> i32 {
    let mut x = widget.x();
    let mut parent = widget.parent();
    while let Some(widget) = parent {
        x += widget.x();
        parent = widget.parent();
    }
    x
}

struct GuiCatalog {
    _image: TempPath,
    catalog: DriveCatalog,
}

impl std::ops::Deref for GuiCatalog {
    type Target = DriveCatalog;

    fn deref(&self) -> &Self::Target {
        &self.catalog
    }
}

fn gui_test_image(prefix: &str) -> TempPath {
    let image = TempPath::new(prefix);
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 40;
    create_new_image(image.path(), total_sectors, "GUI", "Project").unwrap();
    create_song(image.path(), 1, "GUI Song", 48_000, 24).unwrap();
    let initial = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
    let song = &initial.projects[0].songs[0];
    let bytes_per_wample = song.bit_depth / 8 * song.logical_channels;
    let wamples = AUDIO_BLOCK_SECTORS * u32::try_from(SECTOR_SIZE).unwrap() / bytes_per_wample;
    let length = wamples * 2 + 1;
    set_song_length(image.path(), 1, 1, length, true).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_LOOP_START, 0).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_LOOP_END, length).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_PUNCH_IN, wamples).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_PUNCH_OUT, length).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 0).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, length).unwrap();
    set_last_project(image.path(), 1).unwrap();
    set_last_song(image.path(), 1, 1).unwrap();
    image
}

fn gui_test_catalog() -> GuiCatalog {
    let image = gui_test_image("gui_catalog");
    let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
    GuiCatalog {
        _image: image,
        catalog,
    }
}

fn select_first_fixture_song(catalog: &DriveCatalog) -> bool {
    let Some(project) = catalog.projects.first() else {
        return false;
    };
    if project.songs.is_empty() {
        return false;
    }
    apply_command(Command::SelectProject(1));
    apply_command(Command::SelectSong(1));
    true
}

fn assert_fixture_song_on_lcd() {
    let (id, name, _, _, present) = recorder::lcd_song_info();
    assert!(present, "fixture song was not selected");
    let [line1, line2] = recorder_lcd_lines();
    assert_eq!(
        line1,
        format!("{:<16}", recorder::lcd_song_line1(id, &name))
    );
    assert_ne!(line2, "   Selected     ");
}

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24connect_{prefix}_{}_{}.h24",
            std::process::id(),
            id
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24connect_{prefix}_{}_{}",
            std::process::id(),
            id
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn gui_test_catalog_owns_and_removes_its_image() {
    let catalog = gui_test_catalog();
    let path = catalog.path.clone();
    assert!(path.exists());
    drop(catalog);
    assert!(!path.exists());
}

#[test]
fn gui_test_catalog_is_independent_of_shared_fixture() {
    let catalog = gui_test_catalog();
    assert_eq!(catalog.projects.len(), 1);
    assert_eq!(catalog.projects[0].songs.len(), 1);
    assert_eq!(catalog.projects[0].songs[0].name, "GUI Song");
}

#[test]
fn creates_a_new_smart_image_from_gui_helper() {
    let path = TempPath::new("new_image");
    create_new_image(path.path(), MIN_TOTAL_SECTORS, "Studio", "Album").unwrap();
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(catalog.volume_name, "Studio");
    assert_eq!(catalog.projects[0].name, "Album");
}

#[test]
fn converts_seconds_to_wamples_with_interlaced_rate() {
    assert_eq!(wamples_from_seconds(48_000, 2), Some(96_000));
    assert_eq!(wamples_from_seconds(96_000, 2), Some(96_000));
    assert_eq!(wamples_from_seconds(96_000, u32::MAX), None);
}

fn parse(values: &[&str]) -> Result<Options, String> {
    parse_args(values.iter().map(|value| (*value).to_owned()))
}

#[test]
fn parse_args_accepts_positional_device() {
    let options = parse(&["/dev/sdb"]).unwrap();
    assert_eq!(options.device, Some(PathBuf::from("/dev/sdb")));
    assert!(!options.help);
}

#[test]
fn parse_args_accepts_dev_equals_form() {
    let options = parse(&["--dev=/images/drive.h24"]).unwrap();
    assert_eq!(options.device, Some(PathBuf::from("/images/drive.h24")));
}

#[test]
fn parse_args_accepts_dev_separate_form() {
    let options = parse(&["--dev", "/images/drive.h24"]).unwrap();
    assert_eq!(options.device, Some(PathBuf::from("/images/drive.h24")));
}

#[test]
fn initial_selection_uses_explicit_device() {
    let options = Options {
        device: Some(PathBuf::from("/dev/sdb")),
        control_socket: None,
        audio_backend: None,
        force: false,
        header: None,
        help: false,
    };

    assert_eq!(
        initial_selection(&options),
        InitialSelection::Device(PathBuf::from("/dev/sdb"))
    );
}

#[test]
fn initial_selection_uses_explicit_device_over_detected_and_saved() {
    let options = Options {
        device: Some(PathBuf::from("/dev/sdb")),
        ..Options::default()
    };
    let selection = choose_initial_selection(
        &options,
        Some(PathBuf::from("/dev/sdc")),
        Some(PathBuf::from("/images/last.h24")),
    );

    assert_eq!(
        selection,
        InitialSelection::Device(PathBuf::from("/dev/sdb"))
    );
}

#[test]
fn initial_selection_prefers_detected_drive_over_saved_image() {
    let selection = choose_initial_selection(
        &Options::default(),
        Some(PathBuf::from("/dev/sdb")),
        Some(PathBuf::from("/images/last.h24")),
    );

    assert_eq!(
        selection,
        InitialSelection::Device(PathBuf::from("/dev/sdb"))
    );
}

#[test]
fn initial_selection_uses_saved_image_when_no_drive_detected() {
    let selection = choose_initial_selection(
        &Options::default(),
        None,
        Some(PathBuf::from("/images/last.h24")),
    );

    assert_eq!(
        selection,
        InitialSelection::SavedImage(PathBuf::from("/images/last.h24"))
    );
}

#[test]
fn initial_selection_has_no_path_without_drive_or_saved_image() {
    let selection = choose_initial_selection(&Options::default(), None, None);
    assert_eq!(selection, InitialSelection::None);
}

#[test]
fn open_initial_catalog_ignores_stale_saved_image() {
    let path = TempPath::new("stale_default");
    let selection = InitialSelection::SavedImage(path.path().to_path_buf());

    assert_eq!(
        open_initial_catalog_with_options(&selection, &Options::default()).unwrap(),
        None
    );
}

#[test]
fn open_initial_catalog_reports_explicit_open_failure() {
    let path = TempPath::new("explicit_failure");
    let selection = InitialSelection::Device(path.path().to_path_buf());

    assert!(open_initial_catalog_with_options(&selection, &Options::default()).is_err());
}

#[test]
fn open_persisted_catalog_prefers_last_active_and_falls_back() {
    on_gui_thread(|| {
        let drive_1 = TempPath::new("persisted_drive_1");
        create_smart_hd24_image(drive_1.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        let drive_2 = TempPath::new("persisted_drive_2");
        create_smart_hd24_image(drive_2.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        let missing = TempPath::new("persisted_missing");
        let drive_1_source = DriveSource {
            path: drive_1.path().to_path_buf(),
            header_path: None,
            force: true,
        };
        let drive_2_source = DriveSource {
            path: drive_2.path().to_path_buf(),
            header_path: None,
            force: true,
        };
        let missing_source = DriveSource {
            path: missing.path().to_path_buf(),
            header_path: None,
            force: true,
        };

        set_drive_source(0, Some(drive_1_source));
        set_drive_source(1, Some(drive_2_source));
        set_active_drive(None);
        let catalog = open_persisted_catalog(1).expect("Drive 2 should open");
        assert_eq!(catalog.path, *drive_2.path());
        assert_eq!(active_drive(), Some(1));

        set_drive_source(1, Some(missing_source));
        set_active_drive(None);
        let catalog = open_persisted_catalog(1).expect("Drive 1 should be the fallback");
        assert_eq!(catalog.path, *drive_1.path());
        assert_eq!(active_drive(), Some(0));
    });
}

#[test]
fn open_catalog_mounts_the_active_drive() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let image = TempPath::new("active_slot_mount");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        set_drive_source(0, None);
        set_drive_source(1, None);
        set_active_drive(Some(1));

        open_catalog_with_options(image.path(), CatalogOpenOptions::forced(OpenMode::ReadOnly))
            .unwrap();

        assert_eq!(active_drive(), Some(1));
        assert_eq!(
            drive_source(1).map(|source| source.path),
            Some(image.path().to_path_buf())
        );
        assert_eq!(drive_source(0), None);
        assert_eq!(
            stored_catalog().map(|catalog| catalog.path),
            Some(image.path().to_path_buf())
        );
    });
}

#[test]
fn drive_buttons_are_side_by_side_and_right_aligned() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let drive_1 = app::widget_from_id::<button::LightButton>("drive1button").unwrap();
        let drive_2 = app::widget_from_id::<button::LightButton>("drive2button").unwrap();

        assert_eq!(drive_1.label(), "Drive 1");
        assert_eq!(drive_2.label(), "Drive 2");
        assert_eq!(drive_1.y(), drive_2.y());
        assert!(drive_1.x() < drive_2.x());
        assert!(drive_1.x() + drive_1.w() <= drive_2.x());
        assert_eq!(drive_2.x() + drive_2.w(), 595);
    });
}

#[test]
fn drive_buttons_select_and_deselect_drives() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let image = TempPath::new("drive_button_toggle");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        set_drive_source(0, None);
        set_drive_source(
            1,
            Some(DriveSource {
                path: image.path().to_path_buf(),
                header_path: None,
                force: true,
            }),
        );
        recorder::apply_state(hd24_rust::RecorderState::new(MAX_TRACKS, 48_000));
        set_active_drive(Some(1));
        update_widgets(&catalog);
        apply_command(Command::Recorder(RecorderCommand::TrackSelectToggle(2)));
        assert!(recorder::state().is_track_selected(1));

        let first = app::widget_from_id::<button::LightButton>("drive1button").unwrap();
        let second = app::widget_from_id::<button::LightButton>("drive2button").unwrap();
        assert!(!first.value());
        assert!(second.value());

        drive_button_clicked(1);
        assert!(!recorder::state().is_track_selected(1));
        assert_eq!(active_drive(), None);
        assert_eq!(
            stored_catalog().map(|catalog| catalog.path),
            Some(PathBuf::new())
        );
        assert!(!first.value());
        assert!(!second.value());

        drive_button_clicked(1);
        assert_eq!(active_drive(), Some(1));
        assert_eq!(
            stored_catalog().map(|catalog| catalog.path),
            Some(image.path().to_path_buf())
        );
        assert!(!first.value());
        assert!(second.value());
    });
}

#[test]
fn dismount_label_names_drives_from_one() {
    assert_eq!(dismount_label(0), "Dismount HD 1");
    assert_eq!(dismount_label(1), "Dismount HD 2");
}

#[test]
fn report_dismount_progress_updates_status_bar_and_song_info_progress_bar() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let _restore = LcdRestoreGuard;

        report_dismount_progress("Dismount HD 2", 50);

        assert_eq!(output_value("status_message"), "Dismount HD 2: 50%");
        for column in 0..5 {
            let id = format!("recorder_visual_lcd_l2c{column:x}");
            assert_eq!(
                fluid_setup::visual_gif(&id).as_deref(),
                Some("HD24_matrix_progress_5.gif")
            );
        }
        for column in 5..fluid_setup::LCD_PROGRESS_CELLS {
            let id = format!("recorder_visual_lcd_l2c{column:x}");
            assert_eq!(
                fluid_setup::visual_gif(&id).as_deref(),
                Some("HD24_matrix_32.gif")
            );
        }
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l1c0"),
            Some(fluid_setup::lcd_gif_name(b'D'))
        );
    });
}

#[test]
fn deselect_drive_reports_dismount_then_ready() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let _restore = LcdRestoreGuard;
        let image = TempPath::new("dismount_status");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        set_drive_source(0, None);
        set_drive_source(
            1,
            Some(DriveSource {
                path: image.path().to_path_buf(),
                header_path: None,
                force: true,
            }),
        );
        set_active_drive(Some(1));
        update_widgets(&catalog);

        deselect_drive();

        assert_eq!(active_drive(), None);
        assert_eq!(output_value("status_message"), "Ready");
        assert_eq!(recorder_lcd_text(), " No Disk Drive     Selected     ");
    });
}

#[test]
fn no_drive_lcd_message_persists_until_an_image_is_mounted() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let _restore = LcdRestoreGuard;
        set_drive_source(0, None);
        set_drive_source(1, None);
        set_active_drive(None);
        update_widgets(&DriveCatalog::empty());

        fluid_setup::lcd_restore_song_info();
        assert_eq!(recorder_lcd_text(), " No Disk Drive     Selected     ");

        set_active_drive(Some(1));
        update_widgets(&DriveCatalog::empty());
        fluid_setup::sync_recorder();
        assert_eq!(recorder_lcd_text(), " No Disk Drive     Selected     ");
    });
}

#[test]
fn last_image_preferences_round_trip() {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let vendor = format!("HD24_test_{id}");
    let path = PathBuf::from("/images/last.h24");

    let mut prefs = settings::preferences(Root::MEMORY, &vendor, "hd24connect").unwrap();
    assert_eq!(settings::read_last_image(&mut prefs), None);
    settings::write_last_image(&mut prefs, &path);
    assert_eq!(settings::read_last_image(&mut prefs), Some(path));
}

#[test]
fn remember_image_if_file_saves_existing_file() {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let vendor = format!("HD24_test_{id}");
    let path = TempPath::new("remembered");
    std::fs::write(path.path(), b"image").unwrap();

    let mut prefs = settings::preferences(Root::MEMORY, &vendor, "hd24connect").unwrap();
    settings::remember_image_if_file(&mut prefs, path.path());
    assert_eq!(
        settings::read_last_image(&mut prefs),
        Some(path.path().to_path_buf())
    );
}

#[test]
fn remember_image_if_file_ignores_missing_file() {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let vendor = format!("HD24_test_{id}");
    let path = TempPath::new("missing");
    let saved = PathBuf::from("/images/kept.h24");

    let mut prefs = settings::preferences(Root::MEMORY, &vendor, "hd24connect").unwrap();
    settings::write_last_image(&mut prefs, &saved);
    settings::remember_image_if_file(&mut prefs, path.path());
    assert_eq!(settings::read_last_image(&mut prefs), Some(saved));
}

#[test]
fn parse_args_accepts_control_socket() {
    let options = parse(&["--control-socket=/tmp/hd24connect.sock"]).unwrap();
    assert_eq!(
        options.control_socket,
        Some(PathBuf::from("/tmp/hd24connect.sock"))
    );

    let options = parse(&["--control-socket", "/tmp/other.sock"]).unwrap();
    assert_eq!(
        options.control_socket,
        Some(PathBuf::from("/tmp/other.sock"))
    );
    assert!(parse(&["--control-socket"]).is_err());
}

#[test]
fn parse_args_accepts_audio_backend() {
    let options = parse(&["--audio-backend=null"]).unwrap();
    assert_eq!(options.audio_backend, Some(AudioBackendKind::Null));

    let options = parse(&["--audio-backend=auto"]).unwrap();
    assert_eq!(options.audio_backend, Some(AudioBackendKind::Auto));

    let options = parse(&["--audio-backend", "portaudio"]).unwrap();
    assert_eq!(options.audio_backend, Some(AudioBackendKind::PortAudio));

    #[cfg(jack)]
    {
        let options = parse(&["--audio-backend=jack"]).unwrap();
        assert_eq!(options.audio_backend, Some(AudioBackendKind::Jack));
    }

    assert!(parse(&["--audio-backend"]).is_err());
}

#[test]
fn parse_args_rejects_unknown_audio_backend() {
    assert!(parse(&["--audio-backend=bogus"]).is_err());
}

#[test]
fn audio_backend_defaults_to_null_in_tests() {
    assert_eq!(audio_backend().name(), "null");
}

#[test]
fn auto_backend_prefers_jack_when_available() {
    #[cfg(jack)]
    assert_eq!(choose_auto_backend(true), AudioBackendKind::Jack);
    assert_eq!(choose_auto_backend(false), AudioBackendKind::PortAudio);
}

#[test]
fn stop_backend_redetects_only_for_auto_selection() {
    #[cfg(jack)]
    let auto_expected = Some(AudioBackendKind::Jack);
    #[cfg(not(jack))]
    let auto_expected = None;
    assert_eq!(
        backend_kind_after_stop(None, AudioBackendKind::Auto, true),
        auto_expected
    );
    assert_eq!(
        backend_kind_after_stop(
            Some(AudioBackendKind::PortAudio),
            AudioBackendKind::Auto,
            true
        ),
        auto_expected
    );
    assert_eq!(
        backend_kind_after_stop(
            Some(AudioBackendKind::PortAudio),
            AudioBackendKind::Auto,
            false
        ),
        Some(AudioBackendKind::PortAudio)
    );
    assert_eq!(
        backend_kind_after_stop(
            Some(AudioBackendKind::PortAudio),
            AudioBackendKind::PortAudio,
            true
        ),
        Some(AudioBackendKind::PortAudio)
    );
    assert_eq!(
        backend_kind_after_stop(Some(AudioBackendKind::Null), AudioBackendKind::Null, false),
        None
    );
    #[cfg(jack)]
    {
        assert_eq!(
            backend_kind_after_stop(Some(AudioBackendKind::Jack), AudioBackendKind::Auto, true),
            Some(AudioBackendKind::Jack)
        );
        assert_eq!(
            backend_kind_after_stop(Some(AudioBackendKind::Jack), AudioBackendKind::Auto, false),
            None
        );
    }
}

#[cfg(jack)]
mod auto_fallback {
    use super::*;

    #[derive(Clone, Default)]
    struct StartLog(Arc<Mutex<Vec<(AudioBackendKind, u32)>>>);

    impl StartLog {
        fn record(&self, kind: AudioBackendKind, sample_rate: u32) {
            self.0.lock().unwrap().push((kind, sample_rate));
        }

        fn entries(&self) -> Vec<(AudioBackendKind, u32)> {
            self.0.lock().unwrap().clone()
        }
    }

    struct ScriptedBackend {
        kind: AudioBackendKind,
        name: &'static str,
        fail: bool,
        log: StartLog,
        running: bool,
    }

    impl ScriptedBackend {
        fn new(kind: AudioBackendKind, name: &'static str, fail: bool, log: StartLog) -> Self {
            Self {
                kind,
                name,
                fail,
                log,
                running: false,
            }
        }
    }

    impl AudioBackend for ScriptedBackend {
        fn name(&self) -> &'static str {
            self.name
        }

        fn start(
            &mut self,
            sample_rate: u32,
            _source: Arc<Mutex<dyn AudioSource>>,
        ) -> Result<(), AudioBackendError> {
            self.log.record(self.kind, sample_rate);
            if self.fail {
                return Err(AudioBackendError::Failed(format!(
                    "{} unavailable",
                    self.name
                )));
            }
            self.running = true;
            Ok(())
        }

        fn stop(&mut self) -> Result<(), AudioBackendError> {
            self.running = false;
            Ok(())
        }

        fn is_running(&self) -> bool {
            self.running
        }
    }

    fn scripted_backend(
        kind: AudioBackendKind,
        name: &'static str,
        fail: bool,
        log: StartLog,
    ) -> Box<dyn AudioBackend> {
        Box::new(ScriptedBackend::new(kind, name, fail, log))
    }

    #[test]
    fn auto_candidates_include_portaudio_after_jack() {
        assert_eq!(
            backend_candidates_for(AudioBackendKind::Auto, true),
            vec![AudioBackendKind::Jack, AudioBackendKind::PortAudio]
        );
        assert_eq!(
            backend_candidates_for(AudioBackendKind::Auto, false),
            vec![AudioBackendKind::PortAudio]
        );
        assert_eq!(
            backend_candidates_for(AudioBackendKind::Jack, true),
            vec![AudioBackendKind::Jack]
        );
    }

    #[test]
    fn auto_backend_falls_back_to_portaudio_when_jack_start_fails() {
        let log = StartLog::default();
        let source: Arc<Mutex<dyn AudioSource>> = Arc::new(Mutex::new(PlaybackRenderer::idle()));
        let candidates = backend_candidates_for(AudioBackendKind::Auto, true);
        let started = start_backend_candidates(&candidates, 48_000, source, |kind| match kind {
            AudioBackendKind::Jack => scripted_backend(kind, "jack", true, log.clone()),
            AudioBackendKind::PortAudio => scripted_backend(kind, "portaudio", false, log.clone()),
            other => scripted_backend(other, "null", false, log.clone()),
        })
        .unwrap();

        assert_eq!(started.kind, AudioBackendKind::PortAudio);
        assert_eq!(started.name, "portaudio");
        assert!(started.backend.is_running());
        assert_eq!(
            log.entries(),
            vec![
                (AudioBackendKind::Jack, 0),
                (AudioBackendKind::PortAudio, 48_000),
            ]
        );
    }

    #[test]
    fn explicit_backend_does_not_fall_back_when_jack_start_fails() {
        let log = StartLog::default();
        let source: Arc<Mutex<dyn AudioSource>> = Arc::new(Mutex::new(PlaybackRenderer::idle()));
        let result = start_backend_candidates(&[AudioBackendKind::Jack], 0, source, |kind| {
            scripted_backend(kind, "jack", true, log.clone())
        });
        let error = match result {
            Ok(_) => panic!("explicit JACK backend should not fall back"),
            Err(error) => error,
        };

        assert_eq!(
            error,
            AudioBackendError::Failed("jack unavailable".to_owned())
        );
        assert_eq!(log.entries(), vec![(AudioBackendKind::Jack, 0)]);
    }

    struct ReuseBackend {
        running: bool,
    }

    impl AudioBackend for ReuseBackend {
        fn name(&self) -> &'static str {
            "jack"
        }

        fn start(
            &mut self,
            _sample_rate: u32,
            _source: Arc<Mutex<dyn AudioSource>>,
        ) -> Result<(), AudioBackendError> {
            self.running = true;
            Ok(())
        }

        fn stop(&mut self) -> Result<(), AudioBackendError> {
            self.running = false;
            Ok(())
        }

        fn is_running(&self) -> bool {
            self.running
        }
    }

    fn jack_session(running: bool) -> PlaybackSession {
        PlaybackSession {
            backend: Box::new(ReuseBackend { running }),
            renderer: Arc::new(Mutex::new(PlaybackRenderer::idle())),
            name: "jack",
            kind: AudioBackendKind::Jack,
        }
    }

    fn monitor_session(running: bool, armed: bool, all_input: bool) -> PlaybackSession {
        let mut renderer = PlaybackRenderer::idle();
        let mut state = renderer.recorder();
        if armed {
            state.set_arm(0, true).unwrap();
        }
        state.set_all_input(all_input);
        renderer.set_recorder_state(state);
        PlaybackSession {
            backend: Box::new(ReuseBackend { running }),
            renderer: Arc::new(Mutex::new(renderer)),
            name: "portaudio",
            kind: AudioBackendKind::PortAudio,
        }
    }

    #[test]
    fn stale_jack_session_is_not_reused_in_auto_mode() {
        let session = jack_session(false);
        assert!(!should_reuse_jack_session(
            AudioBackendKind::Auto,
            Some(&session),
            false
        ));
    }

    #[test]
    fn running_jack_session_is_not_reused_when_portaudio_requested() {
        let session = jack_session(true);
        assert!(!should_reuse_jack_session(
            AudioBackendKind::PortAudio,
            Some(&session),
            true
        ));
    }

    #[test]
    fn running_jack_session_is_reused_for_auto_when_jack_available() {
        let session = jack_session(true);
        assert!(should_reuse_jack_session(
            AudioBackendKind::Auto,
            Some(&session),
            true
        ));
    }

    #[test]
    fn stopped_meters_sync_for_armed_running_session() {
        let session = monitor_session(true, true, false);
        assert!(should_sync_stopped_meters(Some(&session)));
    }

    #[test]
    fn stopped_meters_sync_for_all_input_without_arm() {
        let session = monitor_session(true, false, true);
        assert!(should_sync_stopped_meters(Some(&session)));
    }

    #[test]
    fn stopped_meters_do_not_sync_for_stopped_backend() {
        let session = monitor_session(false, true, false);
        assert!(!should_sync_stopped_meters(Some(&session)));
    }
}

#[test]
fn parse_args_accepts_help() {
    let options = parse(&["--help"]).unwrap();
    assert!(options.help);
    assert_eq!(options.device, None);
}

#[test]
fn parse_args_rejects_unknown_option() {
    assert!(parse(&["--unknown"]).is_err());
}

#[test]
fn parse_args_rejects_missing_dev_value() {
    assert!(parse(&["--dev"]).is_err());
}

#[test]
fn parse_args_rejects_multiple_devices() {
    assert!(parse(&["/dev/sdb", "/dev/sdc"]).is_err());
}

#[test]
fn parse_args_accepts_force_and_header() {
    let options = parse(&["--force", "--header=/tmp/header.h24"]).unwrap();
    assert!(options.force);
    assert_eq!(options.header, Some(PathBuf::from("/tmp/header.h24")));

    let options = parse(&["--header", "/tmp/other.h24"]).unwrap();
    assert_eq!(options.header, Some(PathBuf::from("/tmp/other.h24")));
    assert!(parse(&["--header"]).is_err());
}

#[test]
fn startup_options_force_open_non_fst_source() {
    let path = TempPath::new("forced_startup");
    std::fs::write(path.path(), vec![0u8; 512 * 64]).unwrap();
    let options = Options {
        device: Some(path.path().to_path_buf()),
        force: true,
        ..Options::default()
    };

    let catalog = open_initial_catalog_with_options(
        &InitialSelection::Device(path.path().to_path_buf()),
        &options,
    )
    .unwrap()
    .unwrap();

    assert!(catalog.forced);
    assert_eq!(catalog.path, *path.path());
}

#[test]
fn cpp_recovery_messages_match_reference() {
    assert_eq!(
        INVALID_IMAGE_MESSAGE,
        "File does not appear to be a valid HD24 device image.\n\
         Do you want to try using it anyway?\n\
         Warning: Choosing 'Yes' may result in\n\
         crashes and other unpredictable behavior."
    );
    assert_eq!(
        INVALID_DEVICE_MESSAGE,
        "Device does not appear to be a valid HD24 device.\n\
         Do you want to try using it anyway?\n\
         Warning: Choosing 'Yes' may result in\n\
         crashes and other unpredictable behavior."
    );
    assert_eq!(LOAD_HEADER_QUESTION, "Do you want to load a header file?");
    assert_eq!(
        LOAD_HEADER_FAILURE_MESSAGE,
        "Couldn't load headerfile. Possible causes: \n\
         - Most likely you haven't selected a device or drive image yet.\n\
         - Maybe you have no read access to the file."
    );
    assert_eq!(
        CREATE_HEADER_OVERWRITE_MESSAGE,
        "A file with this name already exists. Do you wish to overwrite it?"
    );
    assert_eq!(
        CREATE_HEADER_SUCCESS_MESSAGE,
        "Header file created successfully."
    );
    assert_eq!(
        CREATE_HEADER_FAILURE_MESSAGE,
        "Could not write header file. Access denied? Disk full?"
    );
    assert_eq!(
        RECOVER_FIRST_SELECT_MESSAGE,
        "First select the song to recover."
    );
    assert_eq!(
        RECOVER_HEADER_FAILURE_MESSAGE,
        "Couldn't create a temporary header file, cannot continue. Sorry."
    );
    assert_eq!(
        CANNOT_OPEN_DEVICE_IMAGE_MESSAGE,
        "Cannot open HD24 device image."
    );
    assert_eq!(
        CANNOT_OPEN_DEVICE_MESSAGE,
        "Cannot open HD24 device. Access denied?"
    );
}

fn song(name: &str) -> SongCatalog {
    SongCatalog {
        name: name.to_owned(),
        duration: "00:00:00.00".to_owned(),
        logical_channels: 2,
        sample_rate: 48_000,
        bit_depth: 24,
        write_protected: false,
        track_slips: vec![0, 0],
        locate_points: Vec::new(),
        locate_point_names: Vec::new(),
        locate_point_wamples: Vec::new(),
        recorded_size_mb: 0,
        allocated_size_mb: 0,
    }
}

#[test]
fn song_choice_labels_include_all_songs_entry() {
    let project = ProjectCatalog {
        name: "Project".to_owned(),
        songs: vec![song("First"), song("Second")],
    };

    assert_eq!(
        song_choice_labels(&project),
        vec![
            "-- All songs --".to_owned(),
            "1: First".to_owned(),
            "2: Second".to_owned(),
        ]
    );
}

#[test]
fn song_choice_labels_show_empty_project() {
    let project = ProjectCatalog {
        name: "Project".to_owned(),
        songs: Vec::new(),
    };

    assert_eq!(
        song_choice_labels(&project),
        vec!["-- Empty project --".to_owned()]
    );
}

#[test]
fn write_protect_prompt_matches_cpp_messages() {
    assert_eq!(write_protect_prompt(true), "Write-protect song on disk?");
    assert_eq!(write_protect_prompt(false), "Write-enable song on disk?");
}

#[test]
fn write_protect_confirmation_requires_the_first_choice() {
    assert!(write_protect_confirmed(Some(0)));
    assert!(!write_protect_confirmed(Some(1)));
    assert!(!write_protect_confirmed(None));
}

#[test]
fn song_write_protected_checkbox_enabled_for_selected_song() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        let mut protected_song = song("Protected");
        protected_song.write_protected = true;
        let catalog = DriveCatalog {
            projects: vec![ProjectCatalog {
                name: "Project".to_owned(),
                songs: vec![protected_song],
            }],
            ..DriveCatalog::empty()
        };
        store_catalog(catalog);
        refresh_song_choice();

        let widget = app::widget_from_id::<button::CheckButton>("song_write_protected").unwrap();
        assert!(widget.active());
        assert!(widget.value());
    });
}

#[test]
fn song_write_protected_checkbox_disabled_without_song() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        store_catalog(DriveCatalog::empty());
        clear_song_info();

        let widget = app::widget_from_id::<button::CheckButton>("song_write_protected").unwrap();
        assert!(!widget.active());
        assert!(!widget.value());
    });
}

#[test]
fn song_write_protected_checkbox_callback_is_wired() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut _win = build_window(&DriveCatalog::empty());
        _win.show();
        app::flush();
        if let Ok(mut guard) = CURRENT_CATALOG.get_or_init(|| Mutex::new(None)).lock() {
            *guard = None;
        }

        let mut widget =
            app::widget_from_id::<button::CheckButton>("song_write_protected").unwrap();
        widget.activate();
        widget.set_checked(true);
        widget.do_callback();

        assert!(!widget.value());
        assert!(!widget.active());
    });
}

#[test]
fn recorder_is_idle_only_when_stopped_and_not_recording() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Idle", 48_000, 96_000, 1, 2, false);

        let mut state = recorder::state();
        state.transport = TransportState::Stopped;
        state.recording = false;
        recorder::apply_state(state);
        assert!(recorder_is_idle());

        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        recorder::apply_state(state);
        assert!(!recorder_is_idle());

        let mut state = recorder::state();
        state.transport = TransportState::Stopped;
        state.recording = true;
        recorder::apply_state(state);
        assert!(!recorder_is_idle());
    });
}

#[test]
fn padlock_toggle_target_requires_idle_and_selected_song() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        assert_eq!(padlock_toggle_target(), None);

        let catalog = DriveCatalog {
            projects: vec![ProjectCatalog {
                name: "Project".to_owned(),
                songs: vec![song("Lockable")],
            }],
            ..DriveCatalog::empty()
        };
        store_catalog(catalog);
        refresh_song_choice();
        assert_eq!(padlock_toggle_target(), Some(true));

        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        recorder::apply_state(state);
        assert_eq!(padlock_toggle_target(), None);
    });
}

#[test]
fn padlock_click_consumes_event_and_ignores_non_idle_state() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        let catalog = DriveCatalog {
            projects: vec![ProjectCatalog {
                name: "Project".to_owned(),
                songs: vec![song("Lockable")],
            }],
            ..DriveCatalog::empty()
        };
        store_catalog(catalog);
        refresh_song_choice();
        let before = app::widget_from_id::<button::CheckButton>("song_write_protected")
            .unwrap()
            .value();

        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        recorder::apply_state(state);

        let mut padlock = app::widget_from_id::<frame::Frame>("recorder_visual_lcd_l2cc").unwrap();
        assert!(padlock.handle_event(enums::Event::Push));

        let after = app::widget_from_id::<button::CheckButton>("song_write_protected")
            .unwrap()
            .value();
        assert_eq!(after, before);
    });
}

#[test]
fn padlock_click_is_ignored_while_message_displayed() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        let catalog = DriveCatalog {
            projects: vec![ProjectCatalog {
                name: "Project".to_owned(),
                songs: vec![song("Lockable")],
            }],
            ..DriveCatalog::empty()
        };
        store_catalog(catalog);
        refresh_song_choice();
        let before = app::widget_from_id::<button::CheckButton>("song_write_protected")
            .unwrap()
            .value();

        fluid_setup::lcd_show_timed("Please wait");
        let mut padlock = app::widget_from_id::<frame::Frame>("recorder_visual_lcd_l2cc").unwrap();
        assert!(padlock.handle_event(enums::Event::Push));

        let after = app::widget_from_id::<button::CheckButton>("song_write_protected")
            .unwrap()
            .value();
        assert_eq!(after, before);
        fluid_setup::lcd_cancel_timed();
        fluid_setup::lcd_restore_song_info();
    });
}

#[test]
fn last_project_dir_preferences_round_trip() {
    let vendor = format!("HD24-test-{}", COUNTER.fetch_add(1, Ordering::Relaxed));
    let mut prefs = settings::preferences(Root::MEMORY, &vendor, "hd24connect").unwrap();
    assert_eq!(settings::read_project_dir(&mut prefs), None);
    settings::write_project_dir(&mut prefs, "/tmp/hd24/");
    assert_eq!(
        settings::read_project_dir(&mut prefs),
        Some("/tmp/hd24/".to_owned())
    );
}

#[test]
fn project_dir_callback_normalizes_input() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut _win = build_window(&DriveCatalog::empty());
        _win.show();
        app::flush();

        let mut widget = app::widget_from_id::<input::Input>("copy_project_dir").unwrap();
        widget.set_value("/tmp/hd24");
        widget.do_callback();

        assert_eq!(
            widget.value(),
            format!("/tmp/hd24{}", std::path::MAIN_SEPARATOR)
        );
    });
}

#[test]
fn go_locate_button_seeks_to_selected_locate_point() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut locate_song = song("Locate song");
        locate_song.locate_points = vec!["START".to_owned(), "PUNCH".to_owned(), "END".to_owned()];
        locate_song.locate_point_wamples = vec![0, 96_000, 192_000];
        let image = gui_test_image("go_locate");
        let mut catalog = DriveCatalog::empty();
        catalog.path = image.path().to_path_buf();
        catalog.projects.push(ProjectCatalog {
            name: "Project".to_owned(),
            songs: vec![locate_song],
        });
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        apply_command(Command::SelectSong(1));

        let mut choice = app::widget_from_id::<menu::Choice>("song_locate_points").unwrap();
        choice.set_value(1);
        recorder::seek(0);
        let mut button = app::widget_from_id::<button::Button>("song_go_locate").unwrap();
        assert!(button.active());
        button.do_callback();

        assert_eq!(recorder::position_wample(), 96_000);
    });
}

#[test]
fn go_locate_button_disabled_without_song() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut _win = build_window(&DriveCatalog::empty());
        _win.show();
        app::flush();

        clear_song_info();

        let button = app::widget_from_id::<button::Button>("song_go_locate").unwrap();
        assert!(!button.active());
    });
}

#[test]
fn copy_to_hd24_tab_matches_cpp_widgets() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        let tabs = app::widget_from_id::<group::Tabs>("main_tabs").unwrap();
        assert_eq!(tabs.children(), 7);
        let tab = app::widget_from_id::<group::Group>("to_hd24_tab").unwrap();
        assert_eq!(tab.label(), "PC→HD24");

        apply_command(Command::SelectTab(Tab::CopyToHd24));
        assert_eq!(tabs.value().unwrap().label(), "PC→HD24");
        assert!(tab.visible());

        for id in ["to_hd24_transfer", "to_hd24_load", "to_hd24_clear"] {
            assert!(
                app::widget_from_id::<button::Button>(id).is_some(),
                "missing widget {id}"
            );
        }
        for id in ["to_hd24_move_up", "to_hd24_move_down"] {
            let button = app::widget_from_id::<button::RepeatButton>(id)
                .unwrap_or_else(|| panic!("missing widget {id}"));
            assert!(button.image().is_some(), "missing image on {id}");
        }
        assert!(app::widget_from_id::<output::Output>("to_hd24_offset").is_some());

        for number in 1..=MAX_TRACKS {
            let file_id = format!("to_hd24_file_{number:02}");
            let action_id = format!("to_hd24_action_{number:02}");
            let file = app::widget_from_id::<output::Output>(&file_id).unwrap();
            assert_eq!(file.value(), "");
            let choice = app::widget_from_id::<menu::Choice>(&action_id).unwrap();
            assert_eq!(choice.value(), 2);
            assert_eq!(choice.size(), 28);
            assert_eq!(choice.text(0).as_deref(), Some("Erase"));
            assert_eq!(choice.text(1).as_deref(), Some("SMPTE"));
            assert_eq!(choice.text(2).as_deref(), Some("Mono"));
            assert_eq!(choice.text(26).as_deref(), Some("Tr.24"));
        }

        apply_command(Command::ToHd24File(
            3,
            Path::new("/tmp/source.wav").to_path_buf(),
        ));
        let file = app::widget_from_id::<output::Output>("to_hd24_file_03").unwrap();
        assert_eq!(file.value(), "/tmp/source.wav");
        apply_command(Command::ToHd24Action(3, 9));
        let choice = app::widget_from_id::<menu::Choice>("to_hd24_action_03").unwrap();
        assert_eq!(choice.value(), 9);
        apply_command(Command::ToHd24Transfer);
        let status = app::widget_from_id::<output::Output>("status_message").unwrap();
        assert_eq!(status.value(), "No drive selected for Copy to HD24");
    });
}

#[test]
fn hd24_to_hd24_tab_has_target_selection_fields() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();

        let tabs = app::widget_from_id::<group::Tabs>("main_tabs").unwrap();
        assert_eq!(tabs.children(), 7);
        let tab = app::widget_from_id::<group::Group>("hd24_to_hd24_tab").unwrap();
        assert_eq!(tab.label(), "HD24→HD24");
        assert_eq!(tab.children(), 7);

        for (id, label) in [
            ("hd24_to_hd24_source_drive", "Source drive:"),
            ("hd24_to_hd24_source_project", "Source project:"),
            ("hd24_to_hd24_source_song", "Source song:"),
        ] {
            let widget = app::widget_from_id::<output::Output>(id).unwrap();
            assert_eq!(widget.label(), label);
            assert_eq!(widget.align(), enums::Align::Left, "{id} label align");
        }
        for (id, label) in [
            ("hd24_to_hd24_target_drive", "Target drive:"),
            ("hd24_to_hd24_target_project", "Target project:"),
            ("hd24_to_hd24_target_song", "Target song:"),
        ] {
            let widget = app::widget_from_id::<menu::Choice>(id).unwrap();
            assert_eq!(widget.label(), label);
            assert_eq!(widget.align(), enums::Align::Left, "{id} label align");
        }
        let transfer = app::widget_from_id::<button::Button>("hd24_to_hd24_transfer").unwrap();
        assert_eq!(transfer.label(), "Transfer");

        apply_command(Command::SelectTab(Tab::Hd24ToHd24));
        assert_eq!(tabs.value().unwrap().label(), "HD24→HD24");
        assert!(tab.visible());
    });
}

#[test]
fn hd24_to_hd24_target_choices_follow_mounted_drive() {
    let catalog = gui_test_catalog();
    if catalog.path.as_os_str().is_empty() {
        return;
    }
    let Some(first_project) = catalog.projects.first() else {
        return;
    };
    if first_project.songs.is_empty() {
        return;
    }
    on_gui_thread(move || {
        set_active_drive(None);
        set_drive_source(0, None);
        set_drive_source(1, None);
        let _app = app::App::default();
        let _window = build_window(&catalog);

        let drive = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_drive").unwrap();
        assert_eq!(drive.size(), 2);
        assert_eq!(drive.text(0).as_deref(), Some("Drive 1"));
        assert_eq!(drive.value(), 0);

        let project = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_project").unwrap();
        assert_eq!(project.size(), catalog.projects.len() as i32 + 1);
        assert_eq!(
            project.text(0).as_deref(),
            catalog
                .projects
                .first()
                .map(|project| project.name.as_str())
        );

        let song = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_song").unwrap();
        let first_project_songs = catalog
            .projects
            .first()
            .map_or(0, |project| project.songs.len());
        assert_eq!(song.size(), first_project_songs as i32 + 2);
        assert_eq!(song.text(0).as_deref(), Some(HD24_TO_HD24_CREATE_SONG));
        assert_eq!(song.value(), 1);
        assert_eq!(
            song.text(1),
            Some(format!("1: {}", catalog.projects[0].songs[0].name))
        );

        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        set_active_drive(Some(0));
        refresh_hd24_to_hd24_targets();
        let source_drive =
            app::widget_from_id::<output::Output>("hd24_to_hd24_source_drive").unwrap();
        let source_project =
            app::widget_from_id::<output::Output>("hd24_to_hd24_source_project").unwrap();
        let source_song =
            app::widget_from_id::<output::Output>("hd24_to_hd24_source_song").unwrap();
        assert_eq!(source_drive.value(), "Drive 1");
        assert_eq!(source_project.value(), catalog.projects[0].name);
        assert_eq!(source_song.value(), catalog.projects[0].songs[0].name);
    });
}

#[test]
fn hd24_to_hd24_required_bytes_uses_song_geometry() {
    let catalog = gui_test_catalog();
    let Some(mut song) = catalog
        .projects
        .first()
        .and_then(|project| project.songs.first())
        .cloned()
    else {
        return;
    };
    song.logical_channels = 24;
    song.bit_depth = 24;
    song.locate_point_wamples = vec![0, 10];
    assert_eq!(hd24_to_hd24_required_bytes(&song), 720);
}

#[test]
fn hd24_to_hd24_transfer_copies_song_to_target_drive() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let source = TempPath::new("hd24_copy_source");
        let target = TempPath::new("hd24_copy_target");
        create_smart_hd24_image(source.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        create_smart_hd24_image(target.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        create_song(source.path(), 1, "Transfer", 48_000, 2).unwrap();
        set_song_length(source.path(), 1, 1, 96_000, true).unwrap();

        set_drive_source(
            0,
            Some(DriveSource {
                path: source.path().to_path_buf(),
                header_path: None,
                force: false,
            }),
        );
        set_drive_source(
            1,
            Some(DriveSource {
                path: target.path().to_path_buf(),
                header_path: None,
                force: false,
            }),
        );
        set_active_drive(Some(0));
        apply_command(Command::DriveSafety(true));
        open_catalog_with_options(source.path(), CatalogOpenOptions::new(OpenMode::ReadWrite))
            .unwrap();
        let catalog = stored_catalog().unwrap();
        let source_song = catalog.projects[0].songs[0].clone();
        let _window = build_window(&catalog);

        let mut drive = app::widget_from_id::<menu::Choice>("hd24_to_hd24_target_drive").unwrap();
        let drive_index = (0..drive.size())
            .find(|index| drive.text(*index).as_deref() == Some("Drive 2"))
            .expect("target drive listed");
        drive.set_value(drive_index);
        refresh_hd24_to_hd24_target_projects();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut transfer = app::widget_from_id::<button::Button>("hd24_to_hd24_transfer").unwrap();
        transfer.do_callback();
        let status = app::widget_from_id::<output::Output>("status_message")
            .unwrap()
            .value();
        assert!(status.contains("Copied 1 song(s)"), "{status}");

        let target_catalog = DriveCatalog::open(target.path(), OpenMode::ReadOnly).unwrap();
        let copied = target_catalog.projects[0]
            .songs
            .first()
            .expect("target song created");
        assert_eq!(copied.name, "Transfer");
        assert_eq!(copied.logical_channels, source_song.logical_channels);
        assert_eq!(copied.sample_rate, source_song.sample_rate);
        assert_eq!(
            copied.locate_point_wamples.last(),
            source_song.locate_point_wamples.last()
        );

        apply_command(Command::DriveSafety(false));
        set_drive_source(0, None);
        set_drive_source(1, None);
        set_active_drive(None);
    });
}

#[test]
fn copy_to_hd24_entries_keep_action_rows_without_files() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        apply_command(Command::ToHd24Action(1, 0));
        apply_command(Command::ToHd24Action(2, 1));

        let entries = to_hd24_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].track, 1);
        assert_eq!(entries[0].action, 0);
        assert_eq!(entries[1].track, 2);
        assert_eq!(entries[1].action, 1);
    });
}

#[test]
fn copy_to_hd24_load_chooser_selects_multiple_files() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn choose_to_hd24_file()");
    assert!(body.contains("NativeFileChooserType::BrowseMultiFile"));
    assert!(body.contains("chooser.filenames()"));
    assert!(body.contains("insert_to_hd24_files"));
}

#[test]
fn copy_to_hd24_load_inserts_all_chosen_files() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        let paths: Vec<PathBuf> = (1..=5)
            .map(|number| PathBuf::from(format!("/tmp/track_{number}.wav")))
            .collect();

        insert_to_hd24_files(&paths);

        for (index, path) in paths.iter().enumerate() {
            let widget =
                app::widget_from_id::<output::Output>(&to_hd24_file_id(index as u32 + 1)).unwrap();
            assert_eq!(widget.value(), path.to_string_lossy());
        }
        let unused = app::widget_from_id::<output::Output>(&to_hd24_file_id(6)).unwrap();
        assert_eq!(unused.value(), "");
    });
}

#[test]
fn copy_to_hd24_track_list_controls_move_and_clear() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        insert_to_hd24_files(&[
            PathBuf::from("/tmp/first.wav"),
            PathBuf::from("/tmp/second.wav"),
        ]);
        apply_command(Command::ToHd24Action(1, 0));
        apply_command(Command::ToHd24Action(2, 9));

        move_to_hd24_files(1);
        let first = app::widget_from_id::<output::Output>("to_hd24_file_01").unwrap();
        let second = app::widget_from_id::<output::Output>("to_hd24_file_02").unwrap();
        let third = app::widget_from_id::<output::Output>("to_hd24_file_03").unwrap();
        assert_eq!(first.value(), "");
        assert_eq!(second.value(), "/tmp/first.wav");
        assert_eq!(third.value(), "/tmp/second.wav");
        let second_action = app::widget_from_id::<menu::Choice>("to_hd24_action_02").unwrap();
        let third_action = app::widget_from_id::<menu::Choice>("to_hd24_action_03").unwrap();
        assert_eq!(second_action.value(), 0);
        assert_eq!(third_action.value(), 9);

        move_to_hd24_files(-1);
        assert_eq!(first.value(), "/tmp/first.wav");
        assert_eq!(second.value(), "/tmp/second.wav");

        clear_to_hd24_files();
        for number in 1..=MAX_TRACKS {
            let file = app::widget_from_id::<output::Output>(&format!("to_hd24_file_{number:02}"))
                .unwrap();
            assert_eq!(file.value(), "");
        }
    });
}

#[test]
fn copy_to_hd24_transfer_imports_and_erases() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let directory = TempDir::new("to_hd24_wav");
        let wav_path = directory.path().join("source.wav");
        let mut wav = WavWriter::new(File::create(&wav_path).unwrap(), 1, 48_000, 24).unwrap();
        wav.write_pcm(&[0x11; 12]).unwrap();
        wav.finish().unwrap();

        let image = TempPath::new("to_hd24_image");
        let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
        create_smart_hd24_image(image.path(), &FormatParams::new(total_sectors), false).unwrap();
        create_song(image.path(), 1, "Import", 48_000, 24).unwrap();
        set_song_length(image.path(), 1, 1, 40, true).unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadWrite).unwrap();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        apply_command(Command::ToHd24File(1, wav_path.clone()));
        apply_command(Command::ToHd24Action(1, 2));
        apply_command(Command::ToHd24Transfer);
        let status = app::widget_from_id::<output::Output>("status_message").unwrap();
        assert_eq!(status.value(), "Copied to HD24: 1 imported, 0 erased");

        apply_command(Command::ToHd24File(1, PathBuf::new()));
        apply_command(Command::ToHd24Action(1, 0));
        apply_command(Command::ToHd24Transfer);
        assert_eq!(status.value(), "Copied to HD24: 0 imported, 1 erased");

        apply_command(Command::ToHd24Action(1, 1));
        apply_command(Command::ToHd24Transfer);
        assert_eq!(
            status.value(),
            "Copied to HD24: 0 imported, 1 striped, 0 erased"
        );
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn recorder_buttons_drive_playback_through_control_layer() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let receiver = app::channel::<Command>().1;

        let mut play = app::widget_from_id::<button::Button>("recorder_visual_play").unwrap();
        assert!(play.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, parse_command("play").unwrap());
        assert!(play.handle_event(enums::Event::Released));
        apply_command(command);
        assert!(
            current_snapshot().audio_running,
            "status: {}",
            output_value("status_message")
        );

        let mut stop = app::widget_from_id::<button::Button>("recorder_visual_stop").unwrap();
        assert!(stop.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, parse_command("stop").unwrap());
        apply_command(command);
        assert!(!current_snapshot().audio_running);

        let mut rewind =
            app::widget_from_id::<button::RepeatButton>("recorder_visual_rew").unwrap();
        assert!(rewind.handle_event(enums::Event::Push));
        assert_eq!(
            recv_control_command(&receiver),
            parse_command("rec-rew").unwrap()
        );

        let mut slider =
            app::widget_from_id::<valuator::Slider>("recorder_visual_location").unwrap();
        slider.set_value(1234.0);
        slider.do_callback();
        assert_eq!(
            recv_control_command(&receiver),
            parse_command("rec-seek 1234").unwrap()
        );

        let mut loopmode =
            app::widget_from_id::<button::Button>("recorder_visual_loopmode").unwrap();
        assert!(!loopmode.value(), "AUTO LOOP must start up");
        assert!(loopmode.handle_event(enums::Event::Push));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopmode").as_deref(),
            Some("button_lrc_dn.gif"),
            "AUTO LOOP must show the down image while the mouse is down"
        );
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::LoopToggle));
        apply_command(command);
        assert!(recorder::loop_enabled());
        assert!(loopmode.handle_event(enums::Event::Released));
        assert!(!loopmode.value(), "AUTO LOOP must spring back up");
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopmode").as_deref(),
            Some("button_lrc.gif"),
            "AUTO LOOP must show the up image after release"
        );
        assert!(loopmode.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::LoopToggle));
        apply_command(command);
        assert!(!recorder::loop_enabled());
        assert!(loopmode.handle_event(enums::Event::Released));
        assert!(!loopmode.value(), "AUTO LOOP must spring back up");
        assert!(receiver.recv().is_none(), "release must not toggle loop");

        recorder::set_locate_mode(true);
        assert!(recorder::set_locate_mode_active());
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            receiver.recv().is_none(),
            "SET LOC emitted a control command"
        );
    });
}

#[test]
fn auto_loop_button_is_momentary_and_toggles_on_press() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectSong(1));
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));
        let receiver = app::channel::<Command>().1;
        let mut loopmode =
            app::widget_from_id::<button::Button>("recorder_visual_loopmode").unwrap();

        assert!(!loopmode.value(), "AUTO LOOP must start up");
        assert!(loopmode.handle_event(enums::Event::Push));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopmode").as_deref(),
            Some("button_lrc_dn.gif"),
            "AUTO LOOP must show its down image while pressed"
        );
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::LoopToggle));
        apply_command(command);
        assert!(recorder::loop_enabled());
        assert!(!loopmode.value(), "AUTO LOOP must not latch its value");

        assert!(loopmode.handle_event(enums::Event::Released));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopmode").as_deref(),
            Some("button_lrc.gif"),
            "AUTO LOOP must spring back to its up image"
        );
        assert!(!loopmode.value(), "AUTO LOOP must not latch its value");
        assert!(receiver.recv().is_none(), "release must not toggle loop");

        assert!(loopmode.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::LoopToggle));
        apply_command(command);
        assert!(!recorder::loop_enabled());
        assert!(loopmode.handle_event(enums::Event::Released));
        assert!(!loopmode.value());
    });
}

#[test]
fn locate_zero_button_is_momentary() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectSong(1));
        let receiver = app::channel::<Command>().1;
        let mut locate0 = app::widget_from_id::<button::Button>("recorder_visual_locate0").unwrap();

        assert!(!locate0.value(), "LOC 0 must start up");
        assert!(locate0.handle_event(enums::Event::Push));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_locate0").as_deref(),
            Some("button_lrc_dn.gif"),
            "LOC 0 must show its down image while pressed"
        );
        assert_eq!(
            recv_control_command(&receiver),
            Command::Recorder(RecorderCommand::Seek(0))
        );
        assert!(!locate0.value(), "LOC 0 must not latch its value");

        assert!(locate0.handle_event(enums::Event::Released));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_locate0").as_deref(),
            Some("button_lrc.gif"),
            "LOC 0 must spring back to its up image"
        );
        assert!(!locate0.value(), "LOC 0 must not latch its value");
        assert!(receiver.recv().is_none(), "release must not seek again");
    });
}

#[test]
fn lone_rec_left_click_carries_out_no_action() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::None);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let before = recorder::state();
        let mut record = app::widget_from_id::<button::Button>("recorder_visual_rec").unwrap();
        assert!(record.handle_event(enums::Event::Push));
        record.set_value(!record.value());
        record.do_callback();
        assert!(record.handle_event(enums::Event::Released));

        assert!(
            receiver.recv().is_none(),
            "lone REC left-click must not send a record command"
        );
        assert_eq!(
            recorder::state(),
            before,
            "lone REC left-click must not change the record state"
        );
        assert!(!recorder::state().record_ready);
        assert!(!recorder::state().recording);
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn right_click_rec_without_armed_tracks_sets_no_record_state() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Empty", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::None);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let before = recorder::state();
        recorder::toggle_hold(recorder::HeldButton::Record);
        let mut record = app::widget_from_id::<button::Button>("recorder_visual_rec").unwrap();
        record.set_value(true);
        record.do_callback();

        assert!(
            receiver.recv().is_none(),
            "right-click REC must not send a record command"
        );
        assert_eq!(
            recorder::state(),
            before,
            "right-click REC must not change the record state"
        );
        assert!(!recorder::state().record_ready);
        assert!(!recorder::state().recording);

        recorder::play_button_press();

        assert!(
            receiver.recv().is_none(),
            "unarmed REC+PLAY pair must not send a record command"
        );
        assert_eq!(
            recorder::state(),
            before,
            "unarmed REC+PLAY pair must not change the record state"
        );
        assert!(!recorder::state().record_ready);
        assert!(!recorder::state().recording);
        assert_eq!(recorder::held_button(), recorder::HeldButton::None);
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn rec_button_artwork_only_lights_when_recording() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let rec = app::widget_from_id::<button::Button>("recorder_visual_rec")
            .unwrap_or_else(|| panic!("no rec button"));

        let mut state = recorder::state();
        state.record_ready = true;
        state.recording = false;
        recorder::apply_state(state);
        assert!(
            !rec.value(),
            "armed but not recording must leave the LED off"
        );
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");

        let mut state = recorder::state();
        state.record_ready = true;
        state.recording = true;
        recorder::apply_state(state);
        assert!(rec.value());
        assert_state_gif("recorder_visual_rec", "button_rec_dn_on.gif");

        let mut state = recorder::state();
        state.record_ready = false;
        state.recording = false;
        recorder::apply_state(state);
        assert!(!rec.value());
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");
    });
}

#[test]
fn arm_buttons_toggle_arming_without_changing_their_own_image() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Four", 48_000, 96_000, 1, 4, false);

        let arm = app::widget_from_id::<button::Button>("recorder_visual_arm_01").unwrap();
        assert!(arm.visible());
        let command = fluid_setup::arm_click_command(1, Duration::ZERO);
        assert_eq!(command, parse_command("rec-arm-toggle 1").unwrap());
        apply_command(command);

        assert!(recorder::state().armed[0]);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_arm_01").as_deref(),
            Some("button_small.gif")
        );
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_arm_01"),
            Some(false)
        );
    });
}

#[test]
fn arm_all_dot_arms_then_clears_logical_tracks() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Three", 48_000, 96_000, 1, 3, false);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut dot = app::widget_from_id::<frame::Frame>("recorder_visual_arm_all").unwrap();
        dot.do_callback();
        apply_command(recv_control_command(&receiver));
        let state = recorder::state();
        assert_eq!(
            state.armed.iter().take(3).copied().collect::<Vec<_>>(),
            vec![true, true, true]
        );
        assert!(!state.armed[3]);

        dot.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().armed.iter().all(|armed| !armed));
    });
}

#[test]
fn arm_range_fires_during_hold_before_release() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut window = build_window(&catalog);
        window.show();
        recorder::set_song("Six", 48_000, 96_000, 1, 6, false);
        apply_command(Command::Recorder(RecorderCommand::ArmAll(false)));
        apply_command(parse_command("rec-arm 2 on").unwrap());
        let receiver = app::channel::<Command>().1;
        let mut arm = app::widget_from_id::<button::Button>("recorder_visual_arm_05").unwrap();

        assert!(arm.handle_event(enums::Event::Push));
        let command = recv_control_command_with_wait(&receiver);
        assert_eq!(command, parse_command("rec-arm-range 2 5 on").unwrap());

        apply_command(command);
        assert!(!arm.value());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_arm_05").as_deref(),
            Some("button_small_range.gif")
        );

        assert!(arm.handle_event(enums::Event::Released));
        assert!(!arm.value());
        assert!(receiver.recv().is_none());
    });
}

#[test]
fn arm_release_before_hold_sends_single_toggle() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("One", 48_000, 96_000, 1, 1, false);
        let receiver = app::channel::<Command>().1;
        let mut arm = app::widget_from_id::<button::Button>("recorder_visual_arm_01").unwrap();

        assert!(arm.handle_event(enums::Event::Push));
        std::thread::sleep(Duration::from_millis(10));
        assert!(arm.handle_event(enums::Event::Released));

        let command = recv_control_command(&receiver);
        assert_eq!(command, parse_command("rec-arm-toggle 1").unwrap());
        std::thread::sleep(Duration::from_millis(100));
        assert!(receiver.recv().is_none());
        assert!(!arm.value());
    });
}

#[test]
fn click_hold_arms_range_from_last_arm_click() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Six", 48_000, 96_000, 1, 6, false);
        apply_command(Command::Recorder(RecorderCommand::ArmAll(false)));
        apply_command(parse_command("rec-arm 2 on").unwrap());

        assert_eq!(
            fluid_setup::arm_click_command(5, Duration::ZERO),
            parse_command("rec-arm-toggle 5").unwrap()
        );
        let command = fluid_setup::arm_click_command(5, Duration::from_secs(3));
        assert_eq!(command, parse_command("rec-arm-range 2 5 on").unwrap());
        apply_command(command);

        let armed = recorder::state().armed;
        assert_eq!(
            armed.iter().take(6).copied().collect::<Vec<_>>(),
            vec![false, true, true, true, true, false]
        );
    });
}

#[test]
fn click_hold_uses_last_clicked_track_after_unarming() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Six", 48_000, 96_000, 1, 6, false);
        apply_command(Command::Recorder(RecorderCommand::ArmAll(false)));
        apply_command(parse_command("rec-arm 5 on").unwrap());
        apply_command(parse_command("rec-arm 3 off").unwrap());

        let command = fluid_setup::arm_click_command(2, Duration::from_secs(3));
        assert_eq!(command, parse_command("rec-arm-range 2 3 on").unwrap());
    });
}

#[test]
fn click_hold_unarms_range_and_marks_endpoints() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Six", 48_000, 96_000, 1, 6, false);
        apply_command(Command::Recorder(RecorderCommand::ArmAll(false)));
        apply_command(parse_command("rec-arm-range 2 5 on").unwrap());

        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_arm_02").as_deref(),
            Some("button_small_range.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_arm_05").as_deref(),
            Some("button_small_range.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_arm_03").as_deref(),
            Some("button_small.gif")
        );

        let command = fluid_setup::arm_click_command(2, Duration::from_secs(3));
        assert_eq!(command, parse_command("rec-arm-range 2 5 off").unwrap());
        apply_command(command);
        assert!(recorder::state().armed.iter().take(6).all(|armed| !armed));
    });
}

#[test]
fn armed_track_rec_led_blinks_like_cpp() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("One", 48_000, 96_000, 1, 1, false);
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));

        fluid_setup::set_recorder_blink_counter_for_test(0);
        fluid_setup::sync_recorder();
        assert!(!fluid_setup::led_visible("recorder_visual_recled_01"));

        fluid_setup::set_recorder_blink_counter_for_test(8);
        fluid_setup::sync_recorder();
        assert!(fluid_setup::led_visible("recorder_visual_recled_01"));
    });
}

#[test]
fn armed_track_rec_led_is_solid_while_recording() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("One", 48_000, 96_000, 1, 1, false);
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));

        let mut state = recorder::state();
        state.recording = true;
        recorder::apply_state(state);

        fluid_setup::set_recorder_blink_counter_for_test(0);
        fluid_setup::sync_recorder();
        assert!(fluid_setup::led_visible("recorder_visual_recled_01"));
    });
}

#[test]
fn armed_track_rec_led_keeps_blinking_while_rehearsing() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("One", 48_000, 96_000, 1, 1, false);
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));

        let mut state = recorder::state();
        state.recording = true;
        state.rehearsal = true;
        recorder::apply_state(state);

        fluid_setup::set_recorder_blink_counter_for_test(0);
        fluid_setup::sync_recorder();
        assert!(!fluid_setup::led_visible("recorder_visual_recled_01"));

        fluid_setup::set_recorder_blink_counter_for_test(8);
        fluid_setup::sync_recorder();
        assert!(fluid_setup::led_visible("recorder_visual_recled_01"));
    });
}

#[test]
fn jog_drag_tracks_pointer_deltas() {
    on_gui_thread(|| {
        fluid_setup::set_jog_last_x(120);
        assert_eq!(fluid_setup::jog_drag_delta(127), 7);
        assert_eq!(fluid_setup::jog_drag_delta(123), -4);
    });
}

#[test]
fn jog_ignores_pointer_travel_before_drag() {
    fluid_setup::set_jog_last_x(0);
    assert_eq!(fluid_setup::jog_event_delta(enums::Event::Push, 310), None);
    assert_eq!(fluid_setup::jog_event_delta(enums::Event::Move, 312), None);
    assert_eq!(
        fluid_setup::jog_event_delta(enums::Event::Drag, 315),
        Some(3)
    );
}

#[test]
fn jog_command_seeks_three_hundred_wamples_per_pixel() {
    on_gui_thread(|| {
        recorder::set_song("Jog", 48_000, 96_000, 1, 24, false);
        recorder::seek(48_000);
        apply_command(parse_command("rec-jog 3").unwrap());
        assert_eq!(recorder::position_wample(), 48_900);
        apply_command(parse_command("rec-jog -2").unwrap());
        assert_eq!(recorder::position_wample(), 48_300);
    });
}

#[test]
fn scrub_commands_parse() {
    assert_eq!(
        parse_command("rec-scrub forward").unwrap(),
        Command::Recorder(RecorderCommand::ScrubStart(
            hd24_rust::ScrubDirection::Forward
        ))
    );
    assert_eq!(
        parse_command("rec-scrub rew").unwrap(),
        Command::Recorder(RecorderCommand::ScrubStart(
            hd24_rust::ScrubDirection::Backward
        ))
    );
    assert_eq!(
        parse_command("rec-scrub stop").unwrap(),
        Command::Recorder(RecorderCommand::ScrubStop)
    );
}

#[test]
fn scrub_shows_play_led_up_and_direction_button_down() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        recorder::set_held_button(recorder::HeldButton::None);
        recorder::set_pressed_button(recorder::HeldButton::None);
        *playback_sessions() = None;

        recorder::set_song("Scrub", 48_000, 96_000, 1, 24, false);
        recorder::seek(48_000);
        recorder::stop_button_right_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }

        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(96_000);
        state.seek(48_000);
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            hd24_rust::MixerState::new(tracks, 48_000),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        backend.start(48_000, source).unwrap();
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });

        recorder::rewind_button_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        fluid_setup::sync_recorder();

        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_play").as_deref(),
            Some("button_play_uplit.gif"),
            "PLAY should show lit-up-but-not-down during scrub"
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rew").as_deref(),
            Some("button_rew_dn.gif"),
            "held REW should be down during scrub"
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_ffwd").as_deref(),
            Some("button_ffwd.gif")
        );

        recorder::rewind_button_release();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        fluid_setup::sync_recorder();
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rew").as_deref(),
            Some("button_rew.gif")
        );

        recorder::stop();
        *playback_sessions() = None;
        recorder::set_held_button(recorder::HeldButton::None);
        while receiver.recv().is_some() {}
    });
}

#[test]
fn rew_release_does_not_unhold_stop_latch() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        recorder::set_held_button(recorder::HeldButton::None);
        *playback_sessions() = None;

        recorder::set_song("Scrub", 48_000, 96_000, 1, 24, false);
        recorder::seek(48_000);
        recorder::stop_button_right_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        assert_eq!(recorder::held_button(), recorder::HeldButton::Stop);

        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(96_000);
        state.seek(48_000);
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            hd24_rust::MixerState::new(tracks, 48_000),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        backend.start(48_000, source).unwrap();
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });

        recorder::rewind_button_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        recorder::rewind_button_release();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }

        assert_eq!(
            recorder::held_button(),
            recorder::HeldButton::Stop,
            "REW release must not unlatch STOP"
        );

        recorder::fast_forward_button_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        recorder::fast_forward_button_release();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        assert_eq!(
            recorder::held_button(),
            recorder::HeldButton::Stop,
            "FFWD release must not unlatch STOP"
        );

        recorder::stop();
        *playback_sessions() = None;
        recorder::set_held_button(recorder::HeldButton::None);
        while receiver.recv().is_some() {}
    });
}

#[test]
fn stop_latch_scrubs_rew_and_ffwd_and_releases() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        recorder::set_held_button(recorder::HeldButton::None);
        // clear pressed state by releasing any transient press
        let _ = recorder::pressed_button();
        *playback_sessions() = None;

        recorder::set_song("Scrub", 48_000, 96_000, 1, 24, false);
        recorder::seek(48_000);
        recorder::stop_button_right_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        assert_eq!(recorder::held_button(), recorder::HeldButton::Stop);

        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(96_000);
        state.seek(48_000);
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            hd24_rust::MixerState::new(tracks, 48_000),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        backend.start(48_000, source).unwrap();
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });

        recorder::rewind_button_press();
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::Rewind);
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        {
            let sessions = playback_sessions();
            let session = sessions.as_ref().unwrap();
            let renderer = renderer_lock(session).unwrap();
            assert!(renderer.is_scrubbing());
            assert_eq!(renderer.recorder().transport, TransportState::Scrubbing);
        }

        recorder::rewind_button_release();
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::None);
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        {
            let sessions = playback_sessions();
            let session = sessions.as_ref().unwrap();
            let renderer = renderer_lock(session).unwrap();
            assert!(!renderer.is_scrubbing());
            assert_eq!(renderer.recorder().transport, TransportState::Stopped);
        }

        // STOP stays latched until explicitly released.
        assert_eq!(recorder::held_button(), recorder::HeldButton::Stop);
        recorder::stop_button_press();
        assert_eq!(recorder::held_button(), recorder::HeldButton::None);

        recorder::rewind_button_release();
        recorder::fast_forward_button_release();
        recorder::stop();
        *playback_sessions() = None;
        recorder::set_held_button(recorder::HeldButton::None);
        while receiver.recv().is_some() {}
    });
}

#[test]
fn auto_and_all_input_buttons_drive_monitoring_flags() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Two", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::AutoInput(false)));
        apply_command(Command::Recorder(RecorderCommand::AllInput(false)));
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut auto_input =
            app::widget_from_id::<button::Button>("recorder_visual_auto_input").unwrap();
        auto_input.set_value(true);
        auto_input.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().auto_input);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_auto_input"),
            Some(true)
        );
        assert!(!recorder::state().all_input);

        let mut all_input =
            app::widget_from_id::<button::Button>("recorder_visual_all_input").unwrap();
        all_input.set_value(true);
        all_input.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().all_input);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_all_input"),
            Some(true)
        );
        assert!(fluid_setup::led_visible("recorder_visual_inputled_01"));
        assert!(fluid_setup::led_visible("recorder_visual_inputled_02"));
        assert!(current_snapshot().auto_input);
        assert!(current_snapshot().all_input);

        auto_input.set_value(false);
        auto_input.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(!recorder::state().auto_input);
        assert!(recorder::state().all_input);
    });
}

#[test]
fn auto_rec_button_toggles_state_and_visual_independently() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Three", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::AutoRec(false)));
        apply_command(Command::Recorder(RecorderCommand::AutoInput(false)));
        apply_command(Command::Recorder(RecorderCommand::AllInput(false)));
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut auto_rec =
            app::widget_from_id::<button::Button>("recorder_visual_auto_rec").unwrap();
        assert!(!recorder::state().auto_rec);
        auto_rec.set_value(true);
        auto_rec.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().auto_rec);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_auto_rec"),
            Some(true)
        );
        assert!(current_snapshot().auto_rec);
        assert!(!recorder::state().auto_input);
        assert!(!recorder::state().all_input);

        auto_rec.set_value(false);
        auto_rec.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(!recorder::state().auto_rec);
        assert!(!current_snapshot().auto_rec);
    });
}

#[test]
fn auto_rec_rejects_inverted_punch_window_and_stays_off() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Punch", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::AutoRec(false)));
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::set_punch_out(2_000);
        recorder::set_punch_in(3_000);
        assert!(
            recorder::state().punch_in_wample > recorder::state().punch_out_wample,
            "test must start with an inverted punch window"
        );

        let mut auto_rec =
            app::widget_from_id::<button::Button>("recorder_visual_auto_rec").unwrap();
        auto_rec.set_value(true);
        auto_rec.do_callback();
        apply_command(recv_control_command(&receiver));

        assert!(!recorder::auto_rec());
        assert!(!current_snapshot().auto_rec);
        assert!(!auto_rec.value(), "AUTO REC must not stay lit");
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_auto_rec"),
            Some(false)
        );
        assert_eq!(
            recorder_lcd_text(),
            "Error: PunchIn  > PunchOut      ",
            "inverted punch window must be reported on the LCD"
        );

        recorder::set_punch_in(1_000);
        apply_command(Command::Recorder(RecorderCommand::AutoRec(true)));
        assert!(recorder::auto_rec());
        apply_command(Command::Recorder(RecorderCommand::AutoRec(false)));
    });
}

#[test]
fn auto_loop_rejects_inverted_loop_bounds_and_stays_off() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Loop", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));

        recorder::set_loop_end(2_000);
        recorder::set_loop_start(3_000);
        assert!(
            recorder::state().loop_start > recorder::state().loop_end,
            "test must start with inverted loop bounds"
        );

        apply_command(Command::Recorder(RecorderCommand::LoopToggle));
        assert!(!recorder::loop_enabled());
        assert!(!current_snapshot().loop_enabled);
        assert_eq!(
            recorder_lcd_text(),
            "Error: LoopStart> LoopEnd       ",
            "inverted loop bounds must be reported on the LCD"
        );

        recorder::set_loop_start(1_000);
        apply_command(Command::Recorder(RecorderCommand::LoopToggle));
        assert!(recorder::loop_enabled());
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));
    });
}

#[test]
fn rec_and_rehearse_buttons_update_recording_state() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::DriveSafety(true));
        recorder::set_song("Three", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut record = app::widget_from_id::<button::Button>("recorder_visual_rec").unwrap();
        record.set_value(true);
        record.do_callback();
        assert!(
            receiver.recv().is_none(),
            "lone REC click must not arm recording"
        );
        assert!(!recorder::state().record_ready);

        recorder::set_arm(0, true).unwrap();
        recorder::set_held_button(recorder::HeldButton::Record);
        recorder::play_button_press();
        let record_command = recv_control_command(&receiver);
        let play_command = recv_control_command(&receiver);
        assert_eq!(
            record_command,
            Command::Recorder(RecorderCommand::Record(true))
        );
        assert_eq!(play_command, Command::Recorder(RecorderCommand::Play));
        apply_command(record_command);
        assert!(recorder::state().record_ready);
        assert!(current_snapshot().record_ready);

        let mut rehearse =
            app::widget_from_id::<button::Button>("recorder_visual_rehearse").unwrap();
        assert!(rehearse.handle_event(enums::Event::Push));
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().rehearsal);
        assert!(current_snapshot().rehearse);
        assert!(!rehearse.value(), "REHEARSE must not latch its value");
        assert!(rehearse.handle_event(enums::Event::Released));
    });
}

#[test]
fn rehearse_button_toggles_rehearse_led() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectSong(1));
        apply_command(parse_command("rec-rehearse off").unwrap());
        assert!(!fluid_setup::led_visible("recorder_visual_rehearseled"));

        let receiver = app::channel::<Command>().1;
        let mut rehearse =
            app::widget_from_id::<button::Button>("recorder_visual_rehearse").unwrap();
        assert!(rehearse.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::RehearseToggle));
        apply_command(command);
        assert!(fluid_setup::led_visible("recorder_visual_rehearseled"));
        assert!(rehearse.handle_event(enums::Event::Released));
        assert!(fluid_setup::led_visible("recorder_visual_rehearseled"));

        assert!(rehearse.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::RehearseToggle));
        apply_command(command);
        assert!(!fluid_setup::led_visible("recorder_visual_rehearseled"));
        assert!(rehearse.handle_event(enums::Event::Released));
    });
}

#[test]
fn input_leds_follow_armed_auto_and_all_input_matrix() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Two", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::AutoInput(false)));
        apply_command(Command::Recorder(RecorderCommand::AllInput(false)));
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));
        assert!(fluid_setup::led_visible("recorder_visual_inputled_01"));
        assert!(!fluid_setup::led_visible("recorder_visual_inputled_02"));

        apply_command(Command::Recorder(RecorderCommand::Play));
        apply_command(parse_command("rec-auto-input on").unwrap());
        assert!(!fluid_setup::led_visible("recorder_visual_inputled_01"));

        apply_command(parse_command("rec-all-input on").unwrap());
        assert!(fluid_setup::led_visible("recorder_visual_inputled_01"));
        assert!(fluid_setup::led_visible("recorder_visual_inputled_02"));

        apply_command(parse_command("rec-all-input off").unwrap());
        apply_command(Command::Recorder(RecorderCommand::Stop));
        assert!(fluid_setup::led_visible("recorder_visual_inputled_01"));
        assert!(!fluid_setup::led_visible("recorder_visual_inputled_02"));
    });
}

#[test]
fn recorder_segment_follows_playback_and_lcd_shows_song_length() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Timing", 48_000, 96_000, 1, 16, false);
        recorder::seek(48_000);

        assert_eq!(recorder::timecode(), "00:00:01:00");
        assert_eq!(recorder::song_timecode(), "00:00:02:00");
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_se1").as_deref(),
            Some("7seg_0.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_se2").as_deref(),
            Some("7seg_1.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l2c7").as_deref(),
            Some("HD24_matrix_50.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l2cc").as_deref(),
            Some("HD24_matrix_writeenabled.gif")
        );

        recorder::clear_song();
    });
}

#[test]
fn seven_segment_displays_dash_without_song_or_during_speed_test() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        recorder::clear_song();
        fluid_setup::sync_recorder();

        for id in [
            "recorder_visual_ho1",
            "recorder_visual_ho2",
            "recorder_visual_mi1",
            "recorder_visual_mi2",
            "recorder_visual_se1",
            "recorder_visual_se2",
            "recorder_visual_fr1",
            "recorder_visual_fr2",
        ] {
            assert_eq!(fluid_setup::visual_gif(id).as_deref(), Some("7seg_-.gif"));
        }
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_freespace1").as_deref(),
            Some("7seg_small_-.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_freespace2").as_deref(),
            Some("7seg_small_-.gif")
        );

        recorder::set_song("Speed", 48_000, 96_000, 1, 2, false);
        fluid_setup::lcd_show_progress("SPEED TEST", 50);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_ho1").as_deref(),
            Some("7seg_-.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_freespace1").as_deref(),
            Some("7seg_small_-.gif")
        );
        fluid_setup::sync_recorder();
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_ho1").as_deref(),
            Some("7seg_-.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_freespace1").as_deref(),
            Some("7seg_small_-.gif")
        );
        fluid_setup::lcd_restore_song_info();
        assert_ne!(
            fluid_setup::visual_gif("recorder_visual_freespace1").as_deref(),
            Some("7seg_small_-.gif")
        );
        recorder::clear_song();
    });
}

#[test]
fn recorder_free_space_display_uses_catalog_and_song_metrics() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        recorder::set_song("Free space", 48_000, 96_000, 1, 2, false);

        for free_clusters in [1_000_000, 3_000_000, 25_000_000] {
            let catalog = DriveCatalog {
                free_clusters,
                cluster_size_sectors: 1,
                ..DriveCatalog::empty()
            };
            let display = crate::freespace::FreeSpaceDisplay::from_free_bytes(
                catalog.free_bytes(),
                48_000,
                2,
            );
            store_catalog(catalog);
            fluid_setup::sync_recorder();

            assert_eq!(
                fluid_setup::visual_gif("recorder_visual_freespace1"),
                Some(format!("7seg_small_{}.gif", display.left))
            );
            assert_eq!(
                fluid_setup::visual_gif("recorder_visual_freespace2"),
                Some(format!("7seg_small_{}.gif", display.right))
            );
            assert_eq!(
                fluid_setup::led_visible("recorder_visual_freespace_dot"),
                display.decimal_point
            );
            let hours = display.unit == crate::freespace::FreeSpaceUnit::Hours;
            assert_eq!(
                fluid_setup::led_visible("recorder_visual_freespace_h"),
                hours
            );
            assert_eq!(
                fluid_setup::led_visible("recorder_visual_freespace_m"),
                !hours
            );
        }

        recorder::clear_song();
    });
}

#[test]
fn recorder_free_space_digits_and_decimal_point_are_shifted() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect/fluid_setup.rs"),
    )
    .unwrap();
    let setup = function_body(&source, "fn setup_recorder_freespace(");

    assert!(setup.contains("layout.freespace1.x() - 2"));
    assert!(setup.contains("widget.x() + widget.w() - 9"));
    assert!(setup.contains("widget.y() + widget.h() - 3"));

    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let left = app::widget_from_id::<frame::Frame>("recorder_visual_freespace1").unwrap();
        let right = app::widget_from_id::<frame::Frame>("recorder_visual_freespace2").unwrap();

        assert_eq!(left.x(), 267);
        assert_eq!(right.x(), 279);
    });
}

#[test]
fn peak_mode_button_cycles_cpp_lcd_messages_and_restores_song_info() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::Recorder));
        recorder::set_song("Timing", 48_000, 96_000, 1, 16, false);
        let song_info = recorder_lcd_text();
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut button = app::widget_from_id::<button::Button>("recorder_button_peakmode").unwrap();
        for (mode, message) in [
            (PeakMode::Momentary, "   Momentary    "),
            (PeakMode::Continuous, "   Continuous   "),
            (PeakMode::NoHold, "       No       "),
        ] {
            button.do_callback();
            assert_eq!(
                recv_control_command(&receiver),
                parse_command("rec-peakmode").unwrap()
            );
            apply_command(Command::Recorder(RecorderCommand::PeakMode));
            assert_eq!(recorder::peak_mode(), mode);
            assert_eq!(recorder_lcd_text(), format!("{message}   Peak Hold    "));
            for _ in 0..29 {
                fluid_setup::sync_recorder();
            }
            assert_eq!(recorder_lcd_text(), format!("{message}   Peak Hold    "));
            fluid_setup::sync_recorder();
            assert_eq!(recorder_lcd_text(), song_info);
        }
    });
}

#[test]
fn peak_clear_button_resets_holds_and_preserves_cpp_mode_quirk() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::Recorder));
        recorder::set_song("Timing", 48_000, 96_000, 1, 16, false);
        let song_info = recorder_lcd_text();
        apply_command(Command::Recorder(RecorderCommand::PeakMode));
        apply_command(Command::Recorder(RecorderCommand::PeakMode));
        for _ in 0..30 {
            fluid_setup::sync_recorder();
        }
        assert_eq!(recorder_lcd_text(), song_info);
        assert_eq!(recorder::peak_mode(), PeakMode::Continuous);

        let mut peaks = vec![0.0; MAX_TRACKS];
        peaks[0] = 1.0;
        fluid_setup::sync_recorder_meters(&peaks);
        fluid_setup::sync_recorder_meters(&[]);
        let held = app::widget_from_id::<frame::Frame>("recorder_visual_meter_01_led10")
            .unwrap()
            .visible();
        assert!(held);

        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        let mut button =
            app::widget_from_id::<button::Button>("recorder_button_peakclear").unwrap();
        button.do_callback();
        assert_eq!(
            recv_control_command(&receiver),
            parse_command("rec-peakclear").unwrap()
        );
        apply_command(Command::Recorder(RecorderCommand::PeakClear));

        assert_eq!(recorder::peak_mode(), PeakMode::NoHold);
        assert_eq!(recorder::peak_track_mode(0), PeakMode::Continuous);
        assert_eq!(recorder_lcd_text(), song_info);
        fluid_setup::sync_recorder_meters(&[]);
        let held = app::widget_from_id::<frame::Frame>("recorder_visual_meter_01_led10")
            .unwrap()
            .visible();
        assert!(!held);
        let lower = app::widget_from_id::<frame::Frame>("recorder_visual_meter_01_led1")
            .unwrap()
            .visible();
        assert!(!lower);
    });
}

#[test]
fn held_peak_keeps_only_top_led_while_lower_leds_follow_signal() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let visible = |led: usize| {
            app::widget_from_id::<frame::Frame>(&format!("recorder_visual_meter_01_led{led}"))
                .unwrap()
                .visible()
        };
        apply_command(Command::Recorder(RecorderCommand::PeakMode));
        apply_command(Command::Recorder(RecorderCommand::PeakMode));
        assert_eq!(recorder::peak_track_mode(0), PeakMode::Continuous);

        let mut peaks = vec![0.0; MAX_TRACKS];
        peaks[0] = 1.0;
        fluid_setup::sync_recorder_meters(&peaks);
        peaks[0] = 0.6;
        fluid_setup::sync_recorder_meters(&peaks);
        for led in 1..=7 {
            assert!(visible(led), "led{led} should follow the current signal");
        }
        assert!(!visible(8));
        assert!(!visible(9));
        assert!(visible(10), "only the peak LED should stick");

        fluid_setup::sync_recorder_meters(&[]);
        for led in 1..=9 {
            assert!(!visible(led), "led{led} should follow silence");
        }
        assert!(visible(10));
    });
}

#[test]
fn vu_led_count_uses_cpp_thresholds() {
    assert_eq!(fluid_setup::vu_led_count(0.0), 0);
    assert_eq!(fluid_setup::vu_led_count(0.000999), 0);
    assert_eq!(fluid_setup::vu_led_count(0.001), 1);
    assert_eq!(fluid_setup::vu_led_count(0.00398), 1);
    assert_eq!(fluid_setup::vu_led_count(0.00399), 2);
    assert_eq!(fluid_setup::vu_led_count(0.6), 7);
    assert_eq!(fluid_setup::vu_led_count(1.0), 10);
}

#[test]
fn mixer_channel_meters_use_cpp_db_scale() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        fluid_setup::sync_mixer_channel_meters(&[1.0, 0.5, 0.1, 0.001, 0.0, 2.0]);

        let value = |track: usize| {
            app::widget_from_id::<valuator::Slider>(&format!("mixer_visual_meter_{track:02}"))
                .unwrap()
                .value()
        };
        assert!((value(0) - 100.0).abs() < 0.01);
        assert!((value(1) - 89.97).abs() < 0.1);
        assert!((value(2) - 66.67).abs() < 0.1);
        assert_eq!(value(3), 0.0);
        assert_eq!(value(4), 0.0);
        assert_eq!(value(5), 100.0);
    });
}

#[test]
fn mixer_master_meters_use_cpp_db_scale() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        fluid_setup::sync_mixer_master_meters([0.5, 0.1]);

        let left = app::widget_from_id::<valuator::Slider>("mixer_visual_master_meter_left")
            .unwrap()
            .value();
        let right = app::widget_from_id::<valuator::Slider>("mixer_visual_master_meter_right")
            .unwrap()
            .value();
        assert!((left - 89.97).abs() < 0.1);
        assert!((right - 66.67).abs() < 0.1);
    });
}

#[test]
fn mixer_meters_have_cpp_no_box_and_percent_range() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _win = build_window(&catalog);

        let meter = |id: &str| app::widget_from_id::<valuator::Slider>(id).unwrap();
        for id in [
            "mixer_visual_meter_01",
            "mixer_visual_master_meter_left",
            "mixer_visual_master_meter_right",
        ] {
            let meter = meter(id);
            assert_eq!(meter.frame(), enums::FrameType::NoBox, "{id} frame");
            assert!((meter.minimum() - 0.0).abs() < f64::EPSILON, "{id} min");
            assert!((meter.maximum() - 100.0).abs() < f64::EPSILON, "{id} max");
        }
    });
}

#[test]
fn mixer_meter_top_uses_cpp_128px_scale() {
    assert_eq!(fluid_setup::mixer_meter_top(314, 100.0), 314);
    assert_eq!(fluid_setup::mixer_meter_top(314, 50.0), 378);
    assert_eq!(fluid_setup::mixer_meter_top(314, 0.0), 442);
    assert_eq!(fluid_setup::mixer_meter_top(314, 120.0), 314);
}

#[test]
fn mixer_meter_draws_cpp_green_fill_lines() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        win.make_current();
        apply_command(Command::SelectTab(Tab::Mixer));
        app::flush();
        win.wait_for_expose();

        let meter = app::widget_from_id::<valuator::Slider>("mixer_visual_meter_00").unwrap();
        let (x, y) = (meter.x(), meter.y());
        fluid_setup::sync_mixer_channel_meters(&[1.0]);
        app::flush();
        win.wait_for_expose();

        fn pixel(win: &mut window::Window, px: i32, py: i32) -> [u8; 3] {
            let image = fltk::draw::capture_window(win).unwrap();
            let data = image.to_rgb_data();
            let width = image.w() as usize;
            let offset = (py as usize * width + px as usize) * 3;
            [data[offset], data[offset + 1], data[offset + 2]]
        }

        assert_eq!(pixel(&mut win, x, y + 64), [0, 255, 0]);
        assert_eq!(pixel(&mut win, x + 1, y + 64), [0, 255, 0]);
        assert_eq!(pixel(&mut win, x + 2, y + 64), [192, 192, 192]);
        assert_eq!(pixel(&mut win, x + 2, y + 10), [192, 192, 192]);

        fluid_setup::sync_mixer_channel_meters(&[0.0]);
        app::flush();
        win.wait_for_expose();

        assert_ne!(pixel(&mut win, x, y + 64), [0, 255, 0]);
    });
}

fn on_mixer_window<F>(test: F)
where
    F: FnOnce(&mut window::Window) + Send + 'static,
{
    on_gui_thread(move || {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        win.make_current();
        apply_command(Command::SelectTab(Tab::Mixer));
        app::flush();
        win.wait_for_expose();
        test(&mut win);
    });
}

fn capture_region(win: &mut window::Window, x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
    let image = fltk::draw::capture_window(win).unwrap();
    let data = image.to_rgb_data();
    let stride = image.w() as usize;
    let mut out = Vec::new();
    for py in y..y + h {
        for px in x..x + w {
            let offset = (py as usize * stride + px as usize) * 3;
            out.extend_from_slice(&data[offset..offset + 3]);
        }
    }
    out
}

fn assert_fader_round_trip<F>(win: &mut window::Window, id: &str, apply: F)
where
    F: Fn(&mut valuator::Slider, f64),
{
    let mut fader = app::widget_from_id::<valuator::Slider>(id).unwrap();
    fluid_setup::sync_mixer_channel_meters(&[]);
    fluid_setup::sync_mixer_master_meters([0.0, 0.0]);
    app::flush();
    win.wait_for_expose();

    let (x, y, w, h) = (fader.x(), fader.y(), fader.w(), fader.h());
    let before = capture_region(win, x, y, w, h);
    apply(&mut fader, 40.0);
    app::flush();
    win.wait_for_expose();
    apply(&mut fader, 90.0);
    app::flush();
    win.wait_for_expose();
    let after = capture_region(win, x, y, w, h);

    let first = before.iter().zip(&after).position(|(a, b)| a != b);
    assert_eq!(
        first.map(|index| (index, before[index], after[index])),
        None,
        "fader pixels changed after round trip"
    );
}

#[test]
fn mixer_fader_round_trip_restores_full_widget_pixels() {
    on_mixer_window(|win| {
        assert_fader_round_trip(win, "mixer_visual_fader_00", |fader, value| {
            fader.set_value(value);
            mixer::set_fader(0, value as f32).unwrap();
        });
    });
}

#[test]
fn mixer_master_fader_round_trip_restores_full_widget_pixels() {
    on_mixer_window(|win| {
        assert_fader_round_trip(win, "mixer_visual_master_fader", |fader, value| {
            fader.set_value(value);
            mixer::set_master_fader(value as f32);
        });
    });
}

#[test]
fn mixer_fader_callback_round_trip_restores_full_widget_pixels() {
    on_mixer_window(|win| {
        assert_fader_round_trip(win, "mixer_visual_fader_00", |fader, value| {
            fader.set_value(value);
            fader.do_callback();
        });
    });
}

#[test]
fn mixer_master_fader_callback_round_trip_restores_full_widget_pixels() {
    on_mixer_window(|win| {
        assert_fader_round_trip(win, "mixer_visual_master_fader", |fader, value| {
            fader.set_value(value);
            fader.do_callback();
        });
    });
}

#[test]
fn mixer_meter_sync_skips_unchanged_values() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        win.make_current();
        apply_command(Command::SelectTab(Tab::Mixer));
        app::flush();
        win.wait_for_expose();

        let draws = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut ids = vec![
            "mixer_visual_master_meter_left".to_string(),
            "mixer_visual_master_meter_right".to_string(),
        ];
        ids.extend((0..MAX_TRACKS).map(|track| format!("mixer_visual_meter_{track:02}")));
        for id in ids {
            let mut meter = app::widget_from_id::<valuator::Slider>(&id).unwrap();
            let draws = std::sync::Arc::clone(&draws);
            meter.draw(move |_| {
                draws.fetch_add(1, Ordering::Relaxed);
            });
        }
        fluid_setup::sync_mixer_channel_meters(&[]);
        fluid_setup::sync_mixer_master_meters([0.0, 0.0]);
        app::flush();
        win.wait_for_expose();
        draws.store(0, Ordering::Relaxed);

        fluid_setup::sync_mixer_channel_meters(&[]);
        fluid_setup::sync_mixer_master_meters([0.0, 0.0]);
        app::flush();
        win.wait_for_expose();

        assert_eq!(draws.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn peak_modes_control_led_hold_duration() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let visible = |led: usize| {
            app::widget_from_id::<frame::Frame>(&format!("recorder_visual_meter_01_led{led}"))
                .unwrap()
                .visible()
        };
        let mut peaks = vec![0.0; MAX_TRACKS];
        peaks[0] = 1.0;

        fluid_setup::sync_recorder_meters(&peaks);
        fluid_setup::sync_recorder_meters(&[]);
        assert!(!visible(10));

        apply_command(Command::Recorder(RecorderCommand::PeakMode));
        fluid_setup::sync_recorder_meters(&peaks);
        fluid_setup::sync_recorder_meters(&[]);
        assert!(visible(10));
        for _ in 0..33 {
            fluid_setup::sync_recorder_meters(&[]);
        }
        assert!(visible(10));
        fluid_setup::sync_recorder_meters(&[]);
        assert!(!visible(10));
    });
}

#[test]
fn recorder_vu_leds_follow_playback_peaks() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let visible = |track: usize, led: usize| {
            app::widget_from_id::<frame::Frame>(&format!(
                "recorder_visual_meter_{track:02}_led{led}"
            ))
            .unwrap()
            .visible()
        };
        let mut peaks = vec![0.0; MAX_TRACKS];
        peaks[0] = 0.6;
        peaks[1] = 1.0;

        fluid_setup::sync_recorder_meters(&peaks);

        assert_eq!(fluid_setup::vu_led_count(0.0), 0);
        assert_eq!(fluid_setup::vu_led_count(0.6), 7);
        assert_eq!(fluid_setup::vu_led_count(1.0), 10);
        assert!(visible(1, 7));
        assert!(!visible(1, 8));
        assert!(visible(2, 10));

        fluid_setup::sync_recorder_meters(&[]);

        assert!(!visible(1, 7));
        assert!(!visible(2, 10));
    });
}

#[test]
fn copy_track_led_color_matches_cpp_thresholds() {
    let red = enums::Color::by_index(1);
    let yellow = enums::Color::by_index(3);
    let green = enums::Color::by_index(2);
    let idle = enums::Color::by_index(52);

    assert_eq!(fluid_setup::copy_track_led_color(0.95), red);
    assert_eq!(fluid_setup::copy_track_led_color(0.9), yellow);
    assert_eq!(fluid_setup::copy_track_led_color(0.8), yellow);
    assert_eq!(fluid_setup::copy_track_led_color(0.7), green);
    assert_eq!(fluid_setup::copy_track_led_color(0.2), green);
    assert_eq!(fluid_setup::copy_track_led_color(0.01), idle);
    assert_eq!(fluid_setup::copy_track_led_color(0.0), idle);
    assert_eq!(fluid_setup::copy_track_led_color(-1.0), idle);
    assert_eq!(fluid_setup::copy_track_led_color(2.0), red);
}

#[test]
fn copy_track_numbers_follow_playback_peaks() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::CopyToPc));

        let color = |track: usize| {
            app::widget_from_id::<frame::Frame>(&format!("copy_track_led_{track:02}"))
                .unwrap()
                .color()
        };
        let peaks = vec![0.95, 0.8, 0.2, 0.009];
        fluid_setup::sync_copy_track_leds(&peaks);

        assert_eq!(color(1), enums::Color::by_index(1));
        assert_eq!(color(2), enums::Color::by_index(3));
        assert_eq!(color(3), enums::Color::by_index(2));
        assert_eq!(color(4), enums::Color::by_index(52));
        assert_eq!(color(5), enums::Color::by_index(52));

        fluid_setup::sync_copy_track_leds(&[]);

        assert_eq!(color(1), enums::Color::by_index(52));
        assert_eq!(color(2), enums::Color::by_index(52));
        assert_eq!(color(3), enums::Color::by_index(52));
    });
}

struct LoudWampleSource {
    tracks: usize,
}

impl hd24_rust::playback::WampleSource for LoudWampleSource {
    fn tracks(&self) -> usize {
        self.tracks
    }

    fn bits(&self) -> u16 {
        24
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn wamples(&self) -> u32 {
        48_000
    }

    fn read_wample(
        &mut self,
        track: usize,
        _wample: u32,
    ) -> Result<Vec<u8>, hd24_rust::playback::PlaybackError> {
        if track >= self.tracks {
            return Err(hd24_rust::playback::PlaybackError::InvalidTrack(track));
        }
        Ok(vec![0x7f, 0xff, 0xff])
    }
}

struct ToneWampleSource {
    tracks: usize,
    frequency: f32,
}

impl hd24_rust::playback::WampleSource for ToneWampleSource {
    fn tracks(&self) -> usize {
        self.tracks
    }

    fn bits(&self) -> u16 {
        24
    }

    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn wamples(&self) -> u32 {
        20_000
    }

    fn read_wample(
        &mut self,
        track: usize,
        wample: u32,
    ) -> Result<Vec<u8>, hd24_rust::playback::PlaybackError> {
        if track >= self.tracks {
            return Err(hd24_rust::playback::PlaybackError::InvalidTrack(track));
        }
        let scale = 2f32.powi(23) - 1.0;
        let phase = wample as f32 / 48_000.0 * 2.0 * std::f32::consts::PI * self.frequency;
        let sample = (phase.sin() * 0.1 * scale) as i32;
        let mut bytes = vec![0; 3];
        if hd24_rust::encode_be_sample(sample, 24, &mut bytes) {
            Ok(bytes)
        } else {
            Err(hd24_rust::playback::PlaybackError::InvalidWample)
        }
    }
}

#[test]
fn playback_refresh_highlights_copy_track_numbers() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::CopyToPc));
        let color = |track: usize| {
            app::widget_from_id::<frame::Frame>(&format!("copy_track_led_{track:02}"))
                .unwrap()
                .color()
        };

        let tracks = 3;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(48_000);
        state.play();
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            hd24_rust::MixerState::new(tracks, 48_000),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        assert!(backend.start(48_000, source).is_ok());
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });
        {
            let mut renderer = renderer.lock().unwrap();
            let mut output = vec![0.0; 64];
            renderer.render(1, &mut output);
        }

        sync_playback_position();

        assert_eq!(color(1), enums::Color::by_index(1));
        assert_eq!(color(2), enums::Color::by_index(1));
        assert_eq!(color(3), enums::Color::by_index(1));
        assert_eq!(color(4), enums::Color::by_index(52));

        {
            let sessions = playback_sessions();
            let Some(session) = sessions.as_ref() else {
                panic!("playback session missing");
            };
            let Ok(mut renderer) = renderer_lock(session) else {
                panic!("playback renderer unavailable");
            };
            let mut state = renderer.recorder();
            state.stop();
            renderer.set_recorder_state(state);
        }

        sync_playback_position();

        assert_eq!(color(1), enums::Color::by_index(52));
        assert_eq!(color(2), enums::Color::by_index(52));
        assert_eq!(color(3), enums::Color::by_index(52));
        assert!(!playback_is_running());
    });
}

#[test]
fn playback_timer_drops_disconnected_backend() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.play();
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            hd24_rust::MixerState::new(tracks, 48_000),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = hd24_rust::audio_backend::NullAudioBackend::new();
        backend.start(48_000, source).unwrap();
        backend.stop().unwrap();
        *playback_sessions() = Some(PlaybackSession {
            backend: Box::new(backend),
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });

        sync_playback_position();

        assert!(!playback_is_running());
        assert!(playback_sessions().is_none());
        assert_eq!(
            renderer.lock().unwrap().recorder().transport,
            TransportState::Stopped
        );
    });
}

#[test]
fn test_runner_prefers_xvfb_with_a_plain_fallback() {
    let runner = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/test.sh"),
    )
    .unwrap();
    assert!(runner.contains("command -v xvfb-run"));
    assert!(runner.contains("xvfb-run -a"));
    assert!(runner.contains("exec cargo test"));
    assert!(runner.contains("HD24_RUST_TEST_NO_XVFB"));
    let makefile =
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Makefile"))
            .unwrap();
    assert!(makefile.contains("./tools/test.sh $(GUI_FLAGS)"));
}

#[test]
fn playback_timer_does_not_pump_events_reentrantly() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let timer = function_body(&source, "fn install_playback_timer()");
    assert!(timer.contains("sync_playback_position()"));
    assert!(
        !timer.contains("app::check()"),
        "timer must not pump events"
    );
    assert!(!timer.contains("app::wait()"), "timer must not block");
    let refresh = function_body(&source, "fn sync_playback_position()");
    assert!(
        !refresh.contains("app::check()"),
        "playback refresh must not pump events"
    );
    assert!(
        !refresh.contains("app::wait()"),
        "playback refresh must not block"
    );
}

#[test]
fn playback_refresh_must_not_flush_undo_state_to_disk() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let snapshot = function_body(&source, "fn update_snapshot()");
    assert!(
        !snapshot.contains("refresh_edit_menu()"),
        "playback timer must not refresh menus on every tick"
    );
    let pending = function_body(&source, "fn has_pending_undo_changes(path: &Path) -> bool");
    assert!(
        !pending.contains(".sync()"),
        "checking pending changes must not flush to disk"
    );
}

#[test]
fn mixer_load_path_does_not_pump_events_or_flush_disk() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect/mixer.rs"),
    )
    .unwrap();
    for signature in [
        "pub fn load(path: &Path) -> Result<(), String>",
        "pub fn refresh()",
        "pub fn load_dialog()",
    ] {
        let body = function_body(&source, signature);
        assert!(!body.contains("app::check()"), "{signature} pumps events");
        assert!(
            !body.contains("app::wait()"),
            "{signature} waits for events"
        );
        assert!(!body.contains("sync_all()"), "{signature} flushes disk");
    }
}

#[test]
fn audio_callback_never_waits_for_ui_locks() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/audio_backend.rs"),
    )
    .unwrap();
    let callback = function_body(&source, "unsafe extern \"C\" fn stream_callback(");
    assert!(callback.contains("source.try_lock()"));
    assert!(!callback.contains("source.lock()"));
}

#[test]
fn playback_refresh_leaves_pending_events_undispatched() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let dispatched = Arc::new(AtomicU64::new(0));
        let callback_dispatched = dispatched.clone();
        let handle = app::add_timeout3(0.0, move |_| {
            callback_dispatched.fetch_add(1, Ordering::SeqCst);
        });
        sync_playback_position();
        assert_eq!(dispatched.load(Ordering::SeqCst), 0);
        app::check();
        assert_eq!(dispatched.load(Ordering::SeqCst), 1);
        app::remove_timeout3(handle);
    });
}

#[test]
fn playback_is_active_requires_running_backend_and_non_stopped_transport() {
    on_gui_thread(|| {
        *playback_sessions() = None;
        assert!(!playback_is_active());

        let renderer = install_input_test_playback(false, false);
        assert!(playback_is_active());

        stop_input_test_playback(&renderer);
        assert!(!playback_is_active());
        let _ = playback_stop();
    });
}

#[test]
fn playback_idle_refresh_runs_only_on_active_to_idle_transition() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        *playback_sessions() = None;
        PLAYBACK_TIMER_WAS_ACTIVE.store(false, Ordering::SeqCst);

        set_output("status_message", "first sentinel");
        sync_playback_position();
        assert_ne!(current_snapshot().status_message, "first sentinel");

        PLAYBACK_TIMER_WAS_ACTIVE.store(true, Ordering::SeqCst);
        sync_playback_position();
        assert_eq!(current_snapshot().status_message, "first sentinel");

        set_output("status_message", "second sentinel");
        sync_playback_position();
        assert_eq!(current_snapshot().status_message, "first sentinel");
    });
}

#[test]
fn armed_track_rec_led_blinks_during_idle_timer_ticks() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        *playback_sessions() = None;
        PLAYBACK_TIMER_WAS_ACTIVE.store(false, Ordering::SeqCst);
        recorder::set_song("One", 48_000, 96_000, 1, 1, false);
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));

        fluid_setup::set_recorder_blink_counter_for_test(0);
        sync_playback_position();
        assert!(!fluid_setup::led_visible("recorder_visual_recled_01"));

        fluid_setup::set_recorder_blink_counter_for_test(8);
        sync_playback_position();
        assert!(fluid_setup::led_visible("recorder_visual_recled_01"));
    });
}

#[test]
fn lcd_timed_message_restores_during_idle_timer_ticks() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        *playback_sessions() = None;
        PLAYBACK_TIMER_WAS_ACTIVE.store(false, Ordering::SeqCst);
        apply_command(Command::SelectTab(Tab::Recorder));
        recorder::set_song("Timing", 48_000, 96_000, 1, 16, false);
        let song_info = recorder_lcd_text();
        fluid_setup::lcd_show_peak_mode(PeakMode::Momentary);
        let message = recorder_lcd_text();
        assert_ne!(message, song_info);

        for _ in 0..29 {
            sync_playback_position();
        }
        assert_eq!(recorder_lcd_text(), message);
        sync_playback_position();
        assert_eq!(recorder_lcd_text(), song_info);
    });
}

#[test]
fn idle_timer_decays_momentary_peak_holds() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        *playback_sessions() = None;
        PLAYBACK_TIMER_WAS_ACTIVE.store(false, Ordering::SeqCst);
        apply_command(Command::Recorder(RecorderCommand::PeakMode));

        let mut peaks = vec![0.0; MAX_TRACKS];
        peaks[0] = 1.0;
        fluid_setup::sync_recorder_meters(&peaks);
        fluid_setup::sync_recorder_meters(&[]);
        let led = || {
            app::widget_from_id::<frame::Frame>("recorder_visual_meter_01_led10")
                .unwrap()
                .visible()
        };
        assert!(led());

        for _ in 0..40 {
            sync_playback_position();
        }
        assert!(!led());
    });
}

#[test]
fn recorder_solo_mute_buttons_toggle_and_sync_mixer() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        mixer::set_global_bypass(false);
        apply_command(Command::Mixer(MixerCommand::Select(2)));
        apply_command(Command::Mixer(MixerCommand::Solo(1, false)));
        apply_command(Command::Mixer(MixerCommand::Mute(1, false)));

        let mut solo = app::widget_from_id::<button::Button>("recorder_visual_solo_01").unwrap();
        solo.set_value(true);
        solo.do_callback();
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_solo_01").as_deref(),
            Some("button_solo_dn.gif")
        );
        assert_eq!(
            mixer::state().channel(0).map(|channel| channel.solo),
            Some(true)
        );
        assert_eq!(
            fluid_setup::visual_gif("mixer_visual_solo_00").as_deref(),
            Some("button_solo_dn.gif")
        );

        solo.set_value(false);
        solo.do_callback();
        assert_eq!(
            mixer::state().channel(0).map(|channel| channel.solo),
            Some(false)
        );

        let mut mute = app::widget_from_id::<button::Button>("recorder_visual_mute_01").unwrap();
        mute.set_value(true);
        mute.do_callback();
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_mute_01").as_deref(),
            Some("button_mute_dn.gif")
        );
        assert_eq!(
            mixer::state().channel(0).map(|channel| channel.mute),
            Some(true)
        );
        assert_eq!(
            fluid_setup::visual_gif("mixer_visual_mute_00").as_deref(),
            Some("button_mute_dn.gif")
        );
        mixer::set_global_bypass(true);
    });
}

#[test]
fn socket_commands_update_button_layouts_like_cpp() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        mixer::set_global_bypass(false);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        apply_command(Command::Recorder(RecorderCommand::Stop));
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));
        apply_command(Command::Recorder(RecorderCommand::Arm(1, false)));
        apply_command(Command::Mixer(MixerCommand::Solo(1, false)));
        apply_command(Command::Mixer(MixerCommand::Mute(1, false)));

        assert_state_gif("recorder_visual_stop", "button_stop_uplit.gif");
        assert_state_gif("recorder_visual_play", "button_play.gif");
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");

        apply_command(parse_command("play").unwrap());
        assert_state_gif("recorder_visual_play", "button_play_dn.gif");
        assert_state_gif("recorder_visual_stop", "button_stop.gif");

        apply_command(parse_command("rec-loop on").unwrap());
        assert!(recorder::loop_enabled());
        let loopmode = app::widget_from_id::<button::Button>("recorder_visual_loopmode").unwrap();
        assert!(
            !loopmode.value(),
            "AUTO LOOP must not latch down when loop is enabled"
        );

        apply_command(parse_command("rec-arm 1 on").unwrap());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_arm_01").as_deref(),
            Some("button_small.gif")
        );
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");

        apply_command(parse_command("mix-solo 1 on").unwrap());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_solo_01").as_deref(),
            Some("button_solo_dn.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("mixer_visual_solo_00").as_deref(),
            Some("button_solo_dn.gif")
        );
        assert_eq!(
            fluid_setup::visual_button_value("mixer_visual_select_00"),
            Some(true)
        );

        apply_command(parse_command("mix-mute 1 on").unwrap());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_mute_01").as_deref(),
            Some("button_mute_dn.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("mixer_visual_mute_00").as_deref(),
            Some("button_mute_dn.gif")
        );

        apply_command(Command::Recorder(RecorderCommand::Stop));
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));
        apply_command(Command::Recorder(RecorderCommand::Arm(1, false)));
        apply_command(Command::Mixer(MixerCommand::Solo(1, false)));
        apply_command(Command::Mixer(MixerCommand::Mute(1, false)));
        mixer::set_global_bypass(true);
    });
}

#[test]
fn rehearse_button_is_momentary_and_toggles_on_press() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectSong(1));
        apply_command(parse_command("rec-rehearse off").unwrap());

        let mut rehearse = app::widget_from_id::<button::Button>("recorder_visual_rehearse")
            .unwrap_or_else(|| panic!("no rehearse button"));
        assert!(rehearse.active(), "rehearse button is deactivated");
        assert!(!rehearse.value(), "REHEARSE must start up");

        apply_command(parse_command("rec-rehearse on").unwrap());
        assert!(recorder::rehearsal());
        assert!(fluid_setup::led_visible("recorder_visual_rehearseled"));
        assert!(
            !rehearse.value(),
            "socket state must not latch the REHEARSE button"
        );
        assert_ne!(
            fluid_setup::visual_gif("recorder_visual_rehearse").as_deref(),
            Some("button_lrc_dn.gif")
        );

        apply_command(parse_command("rec-rehearse off").unwrap());
        assert!(!recorder::rehearsal());
        assert!(!fluid_setup::led_visible("recorder_visual_rehearseled"));
        assert_ne!(
            fluid_setup::visual_gif("recorder_visual_rehearse").as_deref(),
            Some("button_lrc_dn.gif")
        );

        let receiver = app::channel::<Command>().1;
        assert!(rehearse.handle_event(enums::Event::Push));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rehearse").as_deref(),
            Some("button_lrc_dn.gif"),
            "REHEARSE must show its down image while pressed"
        );
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::RehearseToggle));
        apply_command(command);
        assert!(recorder::rehearsal());
        assert!(!rehearse.value(), "REHEARSE must not latch its value");

        assert!(rehearse.handle_event(enums::Event::Released));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rehearse").as_deref(),
            Some("button_lrc.gif"),
            "REHEARSE must spring back to its up image"
        );
        assert!(!rehearse.value(), "REHEARSE must not latch its value");
        assert!(
            receiver.recv().is_none(),
            "release must not toggle rehearse"
        );

        assert!(rehearse.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(command, Command::Recorder(RecorderCommand::RehearseToggle));
        apply_command(command);
        assert!(!recorder::rehearsal());
        assert!(rehearse.handle_event(enums::Event::Released));
        assert!(!rehearse.value());
    });
}

#[test]
fn control_api_selects_project_song_and_reports_state() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        let initial_tabs = app::widget_from_id::<group::Tabs>("main_tabs").unwrap();
        assert_eq!(initial_tabs.children(), 7);
        let selected_tab = initial_tabs.value().expect("no initial tab selected");
        assert_eq!(selected_tab.label(), "Drive");
        assert!(selected_tab.visible(), "selected tab is hidden");
        let visible_tabs = (0..initial_tabs.children())
            .filter_map(|index| initial_tabs.child(index))
            .filter(|tab| tab.visible())
            .count();
        assert_eq!(visible_tabs, 1, "exactly one tab page should be visible");
        let main_window = app::widget_from_id::<window::Window>("main_window").unwrap();
        assert!(
            main_window.parent().is_none(),
            "main_window is not top-level"
        );
        let tabs_parent = initial_tabs.parent().expect("tabs have no parent");
        assert!(
            tabs_parent.is_same(&main_window),
            "tabs are not children of main_window"
        );
        let mut track_positions = Vec::new();
        for number in 1..=24usize {
            let coloff = ((number - ((number - 1) % 8)) - 1) / 8;
            let expected_x = 16 + 15 * coloff as i32 + ((number - 1) as i32) * 23;
            let group = app::widget_from_id::<group::Group>(&format!(
                "recorder_visual_track_group_{number:02}"
            ))
            .unwrap();
            assert_eq!(group.x(), expected_x, "track {number} x is wrong");
            assert_eq!(group.y(), 65, "track {number} y is wrong");
            track_positions.push(widget_screen_x(&group));
        }
        track_positions.sort_unstable();
        track_positions.dedup();
        assert_eq!(track_positions.len(), 24, "track groups overlap on screen");
        let mut led_positions = Vec::new();
        for number in 1..=24usize {
            let group = app::widget_from_id::<group::Group>(&format!(
                "recorder_visual_led_group_{number:02}"
            ))
            .unwrap();
            led_positions.push(widget_screen_x(&group));
        }
        led_positions.sort_unstable();
        led_positions.dedup();
        assert_eq!(led_positions.len(), 24, "LED groups overlap on screen");
        let mut tracknum_positions = Vec::new();
        for number in 1..=24usize {
            let label = app::widget_from_id::<frame::Frame>(&format!(
                "recorder_visual_tracknum_{number:02}"
            ))
            .unwrap();
            assert!(label.visible(), "track {number} number is hidden");
            assert_eq!(label.label(), number.to_string());
            tracknum_positions.push(widget_screen_x(&label));
        }
        tracknum_positions.sort_unstable();
        tracknum_positions.dedup();
        assert_eq!(tracknum_positions.len(), 24, "track numbers overlap");
        for (slot, expected_x) in [(1usize, 202i32), (2usize, 401)] {
            let meter = app::widget_from_id::<group::Group>(&format!(
                "recorder_visual_trackinfo_{slot:02}"
            ))
            .unwrap();
            assert_eq!(meter.x(), expected_x, "dB meter {slot} x is wrong");
            assert_eq!(meter.y(), 65, "dB meter {slot} y is wrong");
            assert_eq!((meter.w(), meter.h()), (22, 120));
        }
        for number in 1..=24usize {
            let coloff = ((number - ((number - 1) % 8)) - 1) / 8;
            let expected_button_x = 23 + 15 * coloff as i32 + ((number - 1) as i32) * 23;
            for kind in ["arm", "solo", "mute"] {
                let button = app::widget_from_id::<button::Button>(&format!(
                    "recorder_visual_{kind}_{number:02}"
                ))
                .unwrap();
                assert_eq!(
                    widget_screen_x(&button),
                    expected_button_x,
                    "track {number} {kind} button x is wrong"
                );
                assert!(
                    widget_screen_x(&button) + 20 <= 605,
                    "track {number} {kind} button is clipped by the 605px window"
                );
            }
        }
        assert!(
            app::widget_from_id::<fltk::frame::Frame>("recorder_visual_i7seg_0").is_some(),
            "generated Recorder layout is not installed"
        );
        assert!(
            app::widget_from_id::<fltk::valuator::Slider>("mixer_visual_fader_02").is_some(),
            "generated Mixer layout is not installed"
        );
        assert!(
            app::widget_from_id::<fltk::valuator::Roller>("recorder_visual_scrub").is_some(),
            "scrub wheel is not installed"
        );
        assert!(
            app::widget_from_id::<fltk::frame::Frame>("recorder_visual_meter_01_led1").is_some(),
            "recorder level meter LEDs are not installed"
        );
        assert!(
            app::widget_from_id::<fltk::frame::Frame>("recorder_visual_recled_01").is_some(),
            "recorder arm LED is not installed"
        );
        assert!(
            app::widget_from_id::<fltk::valuator::Slider>("mixer_visual_meter_01").is_some(),
            "mixer level meter is not installed"
        );
        assert!(
            app::widget_from_id::<button::Button>("recorder_visual_locate0").is_some(),
            "locate 0 control is not installed"
        );
        assert!(
            app::widget_from_id::<button::Button>("recorder_visual_loopmode").is_some(),
            "loop mode control is not installed"
        );
        assert!(
            app::widget_from_id::<button::Button>("recorder_visual_solo_01").is_some(),
            "recorder solo button is not installed"
        );
        assert!(
            app::widget_from_id::<button::Button>("recorder_visual_mute_01").is_some(),
            "recorder mute button is not installed"
        );
        assert!(
            app::widget_from_id::<button::Button>("recorder_visual_rehearse").is_some(),
            "rehearse button is not installed"
        );
        assert!(
            app::widget_from_id::<fltk::frame::Frame>("recorder_visual_lcd_l1c0").is_some(),
            "LCD display cell is not installed"
        );
        assert!(
            app::widget_from_id::<fltk::frame::Frame>("recorder_visual_ho1").is_some(),
            "timecode digit frame is not installed"
        );

        let rename = app::widget_from_id::<button::Button>("drive_rename").unwrap();
        assert!(rename.active());
        let new_image = app::widget_from_id::<button::Button>("drive_new_image").unwrap();
        assert!(new_image.active());
        let project_rename = app::widget_from_id::<button::Button>("project_rename").unwrap();
        assert!(project_rename.active());
        let project_create = app::widget_from_id::<button::Button>("project_create").unwrap();
        assert!(project_create.active());
        let project_delete = app::widget_from_id::<button::Button>("project_delete").unwrap();
        let expected_delete = catalog.projects.len() > 1 && catalog.projects[0].songs.is_empty();
        assert_eq!(project_delete.active(), expected_delete);

        apply_command(Command::SelectTab(Tab::ProjectSong));
        let tabs = app::widget_from_id::<group::Tabs>("main_tabs").unwrap();
        let selected = tabs.value().unwrap();
        assert_eq!(selected.label(), "Project/Song");
        assert!(selected.visible());

        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let song_rename = app::widget_from_id::<button::Button>("song_rename").unwrap();
        assert!(song_rename.active());
        let song_create = app::widget_from_id::<button::Button>("song_create").unwrap();
        assert!(song_create.active());
        let song_delete = app::widget_from_id::<button::Button>("song_delete").unwrap();
        assert!(song_delete.active());
        let tracks = app::widget_from_id::<output::Output>("song_tracks").unwrap();
        let duration = app::widget_from_id::<output::Output>("song_duration").unwrap();
        let sample_rate = app::widget_from_id::<output::Output>("song_sample_rate").unwrap();
        let bit_depth = app::widget_from_id::<output::Output>("song_bit_depth").unwrap();
        let locate_points = app::widget_from_id::<menu::Choice>("song_locate_points").unwrap();
        assert!(!tracks.value().is_empty());
        assert!(!duration.value().is_empty());
        assert!(!sample_rate.value().is_empty());
        assert!(!bit_depth.value().is_empty());
        assert!(locate_points.size() >= 26);

        let snapshot = current_snapshot();
        assert_eq!(snapshot.tab, "Project/Song");
        assert!(snapshot.tab_visible);
        assert_eq!(snapshot.project, Some(1));
        assert_eq!(snapshot.song, Some(1));
        assert!(snapshot.project_count > 0);
        assert!(snapshot.song_count > 0);
        assert_eq!(snapshot.transport, "STOP");
        assert_eq!(snapshot.selected_channel, 0);

        apply_command(Command::SelectTab(Tab::Recorder));
        assert_eq!(tabs.value().unwrap().label(), "Recorder");
        let recorder_song = app::widget_from_id::<output::Output>("recorder_song").unwrap();
        assert!(!recorder_song.value().is_empty());
        apply_command(Command::Recorder(RecorderCommand::Play));
        apply_command(Command::Recorder(RecorderCommand::Seek(100)));
        apply_command(Command::Recorder(RecorderCommand::Loop(true)));
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));
        let snapshot = current_snapshot();
        assert_eq!(snapshot.transport, "PLAY");
        assert_eq!(snapshot.position_wample, 100);
        assert!(snapshot.loop_enabled);
        assert_eq!(snapshot.audio_backend, "null");
        assert!(snapshot.audio_running);
        assert!(
            app::widget_from_id::<button::CheckButton>("recorder_arm_01")
                .unwrap()
                .value()
        );
        apply_command(Command::Recorder(RecorderCommand::Stop));
        assert!(!current_snapshot().audio_running);

        apply_command(Command::SelectTab(Tab::Mixer));
        assert_eq!(tabs.value().unwrap().label(), "Mixer");
        apply_command(Command::Mixer(MixerCommand::Fader(2, 84.0)));
        apply_command(Command::Mixer(MixerCommand::Mute(2, true)));
        apply_command(Command::Mixer(MixerCommand::Select(3)));
        let fader = app::widget_from_id::<input::Input>("mixer_fader_02").unwrap();
        assert_eq!(fader.value(), "84");
        assert!(
            app::widget_from_id::<button::CheckButton>("mixer_mute_02")
                .unwrap()
                .value()
        );
        assert_eq!(
            app::widget_from_id::<output::Output>("mixer_selected")
                .unwrap()
                .value(),
            "Track 3"
        );

        let mix_dir = TempDir::new("mix");
        let mix_path = mix_dir.0.join("settings.mix");
        apply_command(Command::Mixer(MixerCommand::Save(mix_path.clone())));
        assert!(mix_path.exists());
        apply_command(Command::Mixer(MixerCommand::Fader(2, 90.0)));
        apply_command(Command::Mixer(MixerCommand::Mute(2, false)));
        apply_command(Command::Mixer(MixerCommand::Load(mix_path)));
        let fader = app::widget_from_id::<input::Input>("mixer_fader_02").unwrap();
        assert_eq!(fader.value(), "84");
        assert!(
            app::widget_from_id::<button::CheckButton>("mixer_mute_02")
                .unwrap()
                .value()
        );

        apply_command(Command::SelectTab(Tab::ProjectSong));
        let grown = TempPath::new("lengthen");
        let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 40;
        create_smart_hd24_image(grown.path(), &FormatParams::new(total_sectors), false).unwrap();
        create_song(grown.path(), 1, "Grow", 48_000, 24).unwrap();
        let grow_catalog = DriveCatalog::open(grown.path(), OpenMode::ReadOnly).unwrap();
        let mut grow_window = build_window(&grow_catalog);
        grow_window.show();
        app::flush();
        enable_drive_write_mode();

        apply_command(Command::LengthenSong(96_000, true));
        let grown_catalog = DriveCatalog::open(grown.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(grown_catalog.projects[0].songs[0].duration, "00:00:02.00");

        let saved = TempPath::new("saved");
        apply_command(Command::SaveImage(saved.path().to_path_buf(), false));
        let saved_catalog = DriveCatalog::open(saved.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(saved_catalog.projects[0].songs[0].duration, "00:00:02.00");

        apply_command(Command::FormatImage(
            grown.path().to_path_buf(),
            "Reformatted".to_owned(),
            "Fresh".to_owned(),
        ));
        let formatted = DriveCatalog::open(grown.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(formatted.volume_name, "Reformatted");
        assert_eq!(formatted.projects[0].name, "Fresh");

        create_song(grown.path(), 1, "Recover", 48_000, 24).unwrap();
        apply_command(Command::LoadHeader(grown.path().to_path_buf()));

        let header = TempPath::new("header");
        apply_command(Command::SaveHeader(header.path().to_path_buf(), false));
        let saved_header = DriveCatalog::open(header.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(saved_header.projects[0].songs[0].name, "Recover");

        refresh_catalog(grown.path());
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        assert_eq!(choice_value("song_name"), 1);
        apply_command(Command::RecoverSong(96_000));
        let duration = app::widget_from_id::<output::Output>("song_duration").unwrap();
        assert_eq!(duration.value(), "00:00:02.01");
        let recovered = stored_catalog().unwrap();
        assert_eq!(recovered.path, *grown.path());
        let header_path = recovered.header_path.unwrap();
        let _ = std::fs::remove_file(header_path);
        let untouched = DriveCatalog::open(grown.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(untouched.projects[0].songs[0].duration, "00:00:00.00");

        refresh_catalog(grown.path());
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));
        apply_command(Command::Recorder(RecorderCommand::Arm(1, false)));
        apply_command(Command::Mixer(MixerCommand::Mute(2, false)));
        apply_command(Command::Mixer(MixerCommand::Select(1)));
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn recorder_mode_buttons_use_uppercase_labels() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let layout = fluid_ui::RecorderLayout::make_window();
        assert_eq!(layout.button_peakmode.label(), "PEAK\nMODE");
        assert_eq!(layout.button_peakclear.label(), "PEAK\nCLEAR");
        assert_eq!(layout.button_autoinput.label(), "AUTO\nINPUT");
        assert_eq!(layout.button_allinput.label(), "ALL\nINPUT");
        assert_eq!(layout.button_autorec.label(), "AUTO\nREC");
    });
}

#[test]
fn recorder_row_labels_sit_left_of_buttons() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut window = build_window(&catalog);
        window.show();
        app::flush();

        let solo_label = app::widget_from_id::<frame::Frame>("recorder_row_solo_label").unwrap();
        let mute_label = app::widget_from_id::<frame::Frame>("recorder_row_mute_label").unwrap();
        assert_eq!(solo_label.label(), "S");
        assert_eq!(mute_label.label(), "M");
        assert_eq!(widget_screen_x(&solo_label), 10);
        assert_eq!(widget_screen_x(&mute_label), 10);
        let arm = app::widget_from_id::<button::Button>("recorder_visual_arm_01").unwrap();
        assert!(widget_screen_x(&arm) > widget_screen_x(&solo_label));
    });
}

#[test]
fn recorder_track_info_shows_decibel_scale() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut window = build_window(&catalog);
        window.show();
        app::flush();

        let labels = [
            "-60", "-48", "-36", "-24", "-15", "-9", "-6", "-3", "-1", "CLIP",
        ];
        for (slot, expected_x) in [(1, 212), (2, 411)] {
            let group = app::widget_from_id::<group::Group>(&format!(
                "recorder_visual_trackinfo_{slot:02}"
            ))
            .unwrap();
            assert_eq!(widget_screen_x(&group), expected_x);
            assert!(group.visible());
            for (index, expected_label) in labels.iter().enumerate() {
                let label = app::widget_from_id::<frame::Frame>(&format!(
                    "recorder_visual_trackinfo_{slot:02}_db{}",
                    index + 1
                ))
                .unwrap();
                assert_eq!(label.label(), *expected_label);
                assert!(label.visible());
            }
        }
    });
}

#[test]
fn copy_format_command_updates_snapshot() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);

        apply_command(Command::CopyFormat(CopyFormat::Aiff24Stereo));
        let aiff_index = CopyFormat::ALL
            .iter()
            .position(|format| *format == CopyFormat::Aiff24Stereo)
            .unwrap() as i32;
        assert_eq!(choice_value("copy_format"), aiff_index);
        assert_eq!(current_snapshot().copy_format, CopyFormat::Aiff24Stereo);

        apply_command(Command::CopyFormat(CopyFormat::Wav16));
        assert_eq!(
            current_snapshot().copy_format,
            CopyFormat::Wav16,
            "numeric aliases must still select the WAV format"
        );
    });
}

fn assert_copy_tab_exports_tracks(image: &Path) {
    let catalog = DriveCatalog::open(image, OpenMode::ReadOnly).unwrap();
    let mut window = build_window(&catalog);
    window.show();
    app::flush();

    apply_command(Command::SelectTab(Tab::CopyToPc));
    let tabs = app::widget_from_id::<group::Tabs>("main_tabs").unwrap();
    assert_eq!(tabs.value().unwrap().label(), "HD24→PC");

    let copy_tab = app::widget_from_id::<group::Group>("copy_tab").unwrap();
    let mut track_boxes: Vec<i32> = (0..copy_tab.children())
        .filter_map(|index| copy_tab.child(index))
        .filter(|widget| {
            widget.y() == 92
                && widget.w() == 20
                && widget.h() == 20
                && (85..=565).contains(&widget.x())
        })
        .map(|widget| widget.x())
        .collect();
    track_boxes.sort_unstable();
    assert_eq!(track_boxes.len(), MAX_TRACKS);
    for (index, x) in track_boxes.iter().enumerate() {
        let gap = 10 * (index / 8) as i32;
        assert_eq!(*x, 85 + index as i32 * 20 + gap);
    }

    apply_command(Command::SelectProject(1));
    apply_command(Command::SelectSong(1));
    let source = app::widget_from_id::<output::Output>("copy_source").unwrap();
    assert!(source.value().contains("Orphaned"));
    let from = app::widget_from_id::<menu::Choice>("copy_from").unwrap();
    let to = app::widget_from_id::<menu::Choice>("copy_to").unwrap();
    assert!(from.active());
    assert!(to.active());
    assert!(from.size() >= 2);
    assert!(to.size() >= 2);
    assert!(app::widget_from_id::<button::Button>("copy_range_dialog").is_some());

    let mut generated = fluid_ui::dialog_fromto::make_window();
    assert_eq!(generated.rangewindow.w(), 360);
    assert_eq!(generated.rangewindow.h(), 85);
    assert_eq!(generated.rangewindow.label(), "Set range");
    assert_eq!(generated.button_ok.label(), "OK");
    generated.rangewindow.hide();

    let autosplit = app::widget_from_id::<button::CheckButton>("copy_autosplit").unwrap();
    assert!(autosplit.value());
    let split_choice = app::widget_from_id::<menu::Choice>("copy_split_choice").unwrap();
    assert_eq!(split_choice.value(), 2);
    apply_command(Command::CopySplit(Some(4096)));
    assert_eq!(input_value("copy_split_bytes"), "4096");
    apply_command(Command::CopySplit(None));
    assert!(
        !app::widget_from_id::<menu::Choice>("copy_split_choice")
            .unwrap()
            .active()
    );
    apply_command(Command::CopySplit(Some(DEFAULT_SPLIT_BYTES)));

    let mix_left = app::widget_from_id::<button::CheckButton>("copy_mix_left").unwrap();
    assert!(!mix_left.value());
    apply_command(Command::CopyMix(MixdownSelection::Left));
    let track = app::widget_from_id::<button::CheckButton>("copy_track_01").unwrap();
    assert!(!track.active());
    assert!(
        !app::widget_from_id::<button::Button>("copy_invert_tracks")
            .unwrap()
            .active()
    );
    assert!(
        !app::widget_from_id::<menu::Choice>("copy_format")
            .unwrap()
            .active()
    );
    apply_command(Command::CopyMix(MixdownSelection::None));
    assert!(
        app::widget_from_id::<button::CheckButton>("copy_track_01")
            .unwrap()
            .active()
    );
    assert!(
        app::widget_from_id::<menu::Choice>("copy_format")
            .unwrap()
            .active()
    );

    apply_command(Command::CopyTracks(TrackSelection::None));
    assert!(selected_copy_tracks().iter().all(|selected| !selected));
    apply_command(Command::CopyTracks(TrackSelection::List(vec![1, 3])));
    let tracks = selected_copy_tracks();
    assert_eq!(tracks.iter().filter(|selected| **selected).count(), 2);
    assert!(tracks[0]);
    assert!(tracks[2]);
    apply_command(Command::CopyTracks(TrackSelection::Invert));
    assert_eq!(
        selected_copy_tracks()
            .iter()
            .filter(|selected| **selected)
            .count(),
        MAX_TRACKS - 2
    );
    apply_command(Command::CopyTracks(TrackSelection::List(vec![1, 3])));

    apply_command(Command::CopyFormat(CopyFormat::Wav16));
    apply_command(Command::CopyRate(Some(96_000)));
    let output = TempDir::new("copy_out");
    apply_command(Command::CopyToPc(output.0.clone(), false));
    let status = app::widget_from_id::<output::Output>("status_message").unwrap();
    assert!(
        status.value().starts_with("Exported 2 file(s)"),
        "{}",
        status.value()
    );

    let mut paths: Vec<PathBuf> = std::fs::read_dir(&output.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 2);
    assert!(
        paths[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("Track01.wav")
    );
    assert!(
        paths[1]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("Track03.wav")
    );
    for path in &paths {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[24..28], &96_000u32.to_le_bytes());
        assert_eq!(
            u32::from_le_bytes(bytes[40..44].try_into().unwrap()),
            32_768
        );
    }

    let preview_dir = TempDir::new("preview");
    apply_command(Command::Recorder(RecorderCommand::Preview(
        preview_dir.0.clone(),
    )));
    let previews: Vec<PathBuf> = std::fs::read_dir(&preview_dir.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "wav"))
        .collect();
    assert_eq!(
        previews.len(),
        1,
        "status={}",
        app::widget_from_id::<output::Output>("status_message")
            .unwrap()
            .value()
    );
    let bytes = std::fs::read(&previews[0]).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 3);
}

fn finalize_test_block(buffer: &mut [u8], start_sector: u32) {
    let length = buffer.len();
    let low = (start_sector & 0xff) as u8;
    let high = ((start_sector >> 8) & 0xff) as u8;
    buffer[length - 8] = !high;
    buffer[length - 7] = !low;
    buffer[length - 6] = high;
    buffer[length - 5] = low;
    let checksum_offset = length - 4;
    buffer[checksum_offset..].fill(0);
    let mut sum = 0u32;
    for word in buffer[..checksum_offset].as_chunks::<4>().0 {
        sum = sum.wrapping_add(u32::from_be_bytes(*word));
    }
    buffer[checksum_offset..].copy_from_slice(&0u32.wrapping_sub(sum).to_be_bytes());
}

fn plant_orphan_cluster(path: &Path, cluster: u32) {
    let source = open_sector_source(path, OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let mut usage = BitTable::read(
        &mut fst,
        superblock.drive_usage_start_sector,
        superblock.drive_usage_sectors,
    )
    .unwrap();
    usage.set(cluster as usize, true).unwrap();
    let mut buffer = usage.as_bytes().to_vec();
    finalize_test_block(&mut buffer, superblock.drive_usage_start_sector);
    fst.write_sectors(superblock.drive_usage_start_sector as u64, &buffer)
        .unwrap();
}

#[test]
fn control_api_toggles_all_recorder_leds() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::Recorder(RecorderCommand::ArmAll(false)));
        apply_command(Command::Recorder(RecorderCommand::AutoInput(false)));
        apply_command(Command::Recorder(RecorderCommand::AllInput(false)));
        let assert_leds = |expected: bool, phase: &str| {
            for track in 1..=24usize {
                for led in 1..=10usize {
                    let id = format!("recorder_visual_meter_{track:02}_led{led}");
                    let widget = app::widget_from_id::<frame::Frame>(&id).unwrap();
                    assert_eq!(widget.visible(), expected, "{id} is wrong {phase}");
                }
                for kind in ["recled", "inputled"] {
                    let id = format!("recorder_visual_{kind}_{track:02}");
                    let widget = app::widget_from_id::<frame::Frame>(&id).unwrap();
                    assert_eq!(widget.visible(), expected, "{id} is wrong {phase}");
                }
            }
        };
        assert_leds(false, "by default");
        apply_command(Command::Recorder(RecorderCommand::LedTest(true)));
        app::flush();
        assert_leds(true, "after rec-leds on");
        apply_command(Command::Recorder(RecorderCommand::LedTest(false)));
        app::flush();
        assert_leds(false, "after rec-leds off");
    });
}

#[test]
fn rust_fluid_mixer_strips_use_screenshot_pitch() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/fluid/ui_mixer.fl");
    let source = std::fs::read_to_string(path).unwrap();
    let lines: Vec<&str> = source.lines().collect();
    let mut geometry = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.contains("Fl_Group mixerchannel") {
            continue;
        }
        let xywh = lines[index + 1].trim();
        let values: Vec<i32> = xywh
            .strip_prefix("xywh {")
            .unwrap()
            .split('}')
            .next()
            .unwrap()
            .split_whitespace()
            .map(|value| value.parse().unwrap())
            .collect();
        geometry.push((values[0], values[2]));
    }
    assert_eq!(geometry.len(), 24);
    for (track, (x, width)) in geometry.iter().enumerate() {
        assert_eq!(*x, 17 + 23 * track as i32, "track {track} x");
        assert_eq!(*width, 23, "track {track} width");
    }
}

#[test]
fn reference_screenshot_geometry_fits_main_window() {
    const LED_GROUP_OVERFLOW_ALLOWANCE: i32 = 5;
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        let main_window = app::widget_from_id::<window::Window>("main_window").unwrap();
        assert_eq!((main_window.w(), main_window.h()), (605, 530));
        let tabs = app::widget_from_id::<group::Tabs>("main_tabs").unwrap();
        assert_eq!((tabs.x(), tabs.y(), tabs.w(), tabs.h()), (0, 25, 610, 485));

        let mut recorder_button_xs = [[0; 24]; 3];
        for number in 1..=24usize {
            let led = app::widget_from_id::<frame::Frame>(&format!(
                "recorder_visual_meter_{number:02}_led1"
            ))
            .unwrap();
            let led_group = app::widget_from_id::<group::Group>(&format!(
                "recorder_visual_led_group_{number:02}"
            ))
            .unwrap();
            assert_eq!((led_group.w(), led_group.h()), (16, 120));
            let led_parent = led.parent().unwrap();
            assert_eq!((led_parent.w(), led_parent.h()), (595, 140));
            assert!(
                widget_screen_x(&led_group) + led_group.w()
                    <= widget_screen_x(&led_parent) + led_parent.w() + LED_GROUP_OVERFLOW_ALLOWANCE,
                "track {number} LED group overflows the channel canvas by too much"
            );
            let tracknum = app::widget_from_id::<frame::Frame>(&format!(
                "recorder_visual_tracknum_{number:02}"
            ))
            .unwrap();
            assert_eq!(
                widget_screen_x(&led),
                widget_screen_x(&tracknum),
                "track {number} LED is not aligned with its number"
            );
            let led_right = widget_screen_x(&led) + led.w();
            assert!(
                led_right <= 615,
                "track {number} LED strip is clipped at {led_right}"
            );
            let led_center = widget_screen_x(&led) + led.w() / 2;
            for (kind_index, kind) in ["arm", "solo", "mute"].iter().enumerate() {
                let button = app::widget_from_id::<button::Button>(&format!(
                    "recorder_visual_{kind}_{number:02}"
                ))
                .unwrap();
                assert_eq!((button.w(), button.h()), (20, 15));
                assert!(
                    widget_screen_x(&button) + button.w() <= 605,
                    "track {number} {kind} button is clipped"
                );
                assert_eq!(
                    led_center,
                    widget_screen_x(&button) + button.w() / 2 + 9,
                    "track {number} {kind} button no longer matches its LED strip"
                );
                recorder_button_xs[kind_index][number - 1] = widget_screen_x(&button);
            }
        }
        for xs in recorder_button_xs {
            for pair in xs.windows(2) {
                assert!(pair[1] >= pair[0] + 20, "recorder buttons overlap");
            }
        }

        let mixer_shift_y = fluid_setup::MIXER_Y_OFFSET;
        let bypass = app::widget_from_id::<button::Button>("mixer_visual_bypass").unwrap();
        assert_eq!(
            (bypass.x(), bypass.y(), bypass.w(), bypass.h()),
            (10, mixer_shift_y, 90, 20)
        );
        let mut mixer_group_xs = Vec::new();
        for track in 0..24usize {
            let fader =
                app::widget_from_id::<valuator::Slider>(&format!("mixer_visual_fader_{track:02}"))
                    .unwrap();
            let strip = fader.parent().unwrap();
            let expected_x =
                fluid_setup::MIXER_STRIP_X + fluid_setup::MIXER_STRIP_PITCH * track as i32;
            assert_eq!(strip.x(), expected_x);
            assert_eq!(strip.y(), 221 + mixer_shift_y);
            assert_eq!((strip.w(), strip.h()), (23, 235));
            let outer = strip.parent().unwrap();
            assert_eq!(outer.x(), expected_x);
            assert_eq!(
                (outer.y(), outer.w(), outer.h()),
                (221 + mixer_shift_y, 23, 231)
            );
            assert_eq!(
                (fader.x(), fader.y(), fader.w(), fader.h()),
                (expected_x, 313 + mixer_shift_y, 18, 128)
            );
            assert_eq!(
                fader.x() + fader.w() / 2,
                fluid_setup::MIXER_STRIP_X + 9 + fluid_setup::MIXER_STRIP_PITCH * track as i32
            );
            let select = app::widget_from_id::<button::RoundButton>(&format!(
                "mixer_visual_select_{track:02}"
            ))
            .unwrap();
            assert_eq!(
                (select.x(), select.y(), select.w(), select.h()),
                (expected_x, 221 + mixer_shift_y, 15, 20)
            );
            let pan =
                app::widget_from_id::<valuator::Dial>(&format!("mixer_visual_pan_{track:02}"))
                    .unwrap();
            assert_eq!(
                (pan.x(), pan.y(), pan.w(), pan.h()),
                (expected_x, 246 + mixer_shift_y, 20, 20)
            );
            for (kind, expected_y) in [("solo", 269 + mixer_shift_y), ("mute", 286 + mixer_shift_y)]
            {
                let button = app::widget_from_id::<button::Button>(&format!(
                    "mixer_visual_{kind}_{track:02}"
                ))
                .unwrap();
                assert_eq!(
                    (button.x(), button.y(), button.w(), button.h()),
                    (expected_x, expected_y, 20, 15)
                );
            }
            let meter =
                app::widget_from_id::<valuator::Slider>(&format!("mixer_visual_meter_{track:02}"))
                    .unwrap();
            assert_eq!(
                (meter.x(), meter.y(), meter.w(), meter.h()),
                (expected_x + 18, 314 + mixer_shift_y, 4, 132)
            );
            assert!(
                meter.x() + meter.w() <= 605,
                "mixer track {track} meter is clipped"
            );
            mixer_group_xs.push(strip.x());
        }
        for pair in mixer_group_xs.windows(2) {
            assert_eq!(pair[1] - pair[0], 23, "mixer channel pitch changed");
        }

        let master_fader =
            app::widget_from_id::<valuator::Slider>("mixer_visual_master_fader").unwrap();
        let master = master_fader.parent().unwrap();
        assert_eq!(
            (master.x(), master.y(), master.w(), master.h()),
            (574, 221 + mixer_shift_y, 30, 235)
        );
        let outer = master.parent().unwrap();
        assert_eq!(
            (outer.x(), outer.y(), outer.w(), outer.h()),
            (574, 221 + mixer_shift_y, 20, 231)
        );
        assert_eq!(
            (
                master_fader.x(),
                master_fader.y(),
                master_fader.w(),
                master_fader.h()
            ),
            (580, 313 + mixer_shift_y, 18, 128)
        );
        let mono = app::widget_from_id::<button::Button>("mixer_visual_mono").unwrap();
        assert_eq!(
            (mono.x(), mono.y(), mono.w(), mono.h()),
            (574, 289 + mixer_shift_y, 30, 15)
        );
        for (id, expected_x) in [
            ("mixer_visual_master_meter_left", 576),
            ("mixer_visual_master_meter_right", 598),
        ] {
            let meter = app::widget_from_id::<valuator::Slider>(id).unwrap();
            assert_eq!(
                (meter.x(), meter.y(), meter.w(), meter.h()),
                (expected_x, 313 + mixer_shift_y, 4, 132)
            );
            assert!(meter.x() + meter.w() <= 605, "{id} is clipped");
        }
    });
}

#[test]
fn mixer_strip_background_rectangles_are_hidden() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        for track in 0..hd24_rust::MIXER_CHANNELS {
            let fader =
                app::widget_from_id::<valuator::Slider>(&format!("mixer_visual_fader_{track:02}"))
                    .unwrap();
            let strip = fader.parent().unwrap();
            let background = strip.parent().unwrap();
            assert_eq!(
                background.frame(),
                enums::FrameType::NoBox,
                "track {track} strip background"
            );
            assert!(strip.visible(), "track {track} strip is hidden");
        }

        let master_fader =
            app::widget_from_id::<valuator::Slider>("mixer_visual_master_fader").unwrap();
        let master_strip = master_fader.parent().unwrap();
        let master_background = master_strip.parent().unwrap();
        assert_eq!(
            master_background.frame(),
            enums::FrameType::NoBox,
            "master strip background"
        );
        assert_eq!(master_strip.frame(), enums::FrameType::NoBox);
        assert!(master_strip.visible(), "master strip is hidden");

        let mixergroup = app::widget_from_id::<group::Group>("mixer_visual_channel_group")
            .unwrap()
            .parent()
            .unwrap();
        let mut found_fader_background = false;
        for index in 0..mixergroup.children() {
            let child = mixergroup.child(index).unwrap();
            if child.w() == 625 && child.h() == 109 {
                assert_eq!(child.frame(), enums::FrameType::NoBox);
                found_fader_background = true;
            }
        }
        assert!(found_fader_background, "fader area background not found");
    });
}

#[test]
fn mixer_track_numbers_match_cpp() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        let eq_value =
            app::widget_from_id::<output::Output>("mixer_visual_eq_gain_value_1").unwrap();
        for track in 0..24usize {
            let number = track + 1;
            let mute =
                app::widget_from_id::<button::Button>(&format!("mixer_visual_mute_{track:02}"))
                    .unwrap();
            assert_eq!(mute.label(), "");
            let tracknum =
                app::widget_from_id::<frame::Frame>(&format!("mixer_visual_tracknum_{track:02}"))
                    .unwrap();
            assert_eq!(tracknum.label(), number.to_string());
            assert_eq!(tracknum.label_font(), enums::Font::HelveticaBold);
            assert_eq!(tracknum.label_size(), 10);
            assert_eq!(
                tracknum.align(),
                enums::Align::Bottom | enums::Align::Inside
            );
            assert_eq!(tracknum.color(), eq_value.color());
            assert_eq!(tracknum.frame(), enums::FrameType::FlatBox);
        }
    });
}

#[test]
fn mixer_track_numbers_are_visible() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        for track in 0..24usize {
            let number = track + 1;
            let label =
                app::widget_from_id::<frame::Frame>(&format!("mixer_visual_tracknum_{track:02}"))
                    .unwrap();
            let mute =
                app::widget_from_id::<button::Button>(&format!("mixer_visual_mute_{track:02}"))
                    .unwrap();
            let fader =
                app::widget_from_id::<valuator::Slider>(&format!("mixer_visual_fader_{track:02}"))
                    .unwrap();
            assert!(label.visible(), "track {number} number is hidden");
            assert_eq!(label.label(), number.to_string());
            assert_eq!(label.label_font(), enums::Font::HelveticaBold);
            assert_eq!(label.label_size(), 10);
            assert_eq!(label.label_color(), enums::Color::Black);
            assert_eq!(label.align(), enums::Align::Bottom | enums::Align::Inside);
            assert_eq!(label.x(), mute.x());
            assert_eq!(label.y(), mute.y() + mute.h());
            assert_eq!(label.w(), mute.w());
            assert!(label.y() + label.h() <= fader.y());
        }
    });
}

#[test]
fn mixer_faders_use_vertical_nice_slider_with_step() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();

        for id in ["mixer_visual_fader_00", "mixer_visual_master_fader"] {
            let fader = app::widget_from_id::<valuator::Slider>(id).expect("mixer fader");
            assert_eq!(fader.align(), enums::Align::Center, "{id} align");
            let slider_type: valuator::SliderType = fader.get_type();
            assert_eq!(slider_type, valuator::SliderType::VerticalNice, "{id} type");
            assert_eq!(fader.slider_size(), 0.0, "{id} slider size");
            assert_eq!(fader.minimum(), 127.0, "{id} minimum");
            assert_eq!(fader.maximum(), 0.0, "{id} maximum");
            assert_eq!(fader.step(), 1.0, "{id} step");
            assert_eq!(fader.value(), 90.0, "{id} value");
        }
    });
}

#[test]
fn moving_mixer_fader_down_damages_track_number() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();

        for track in 0..hd24_rust::MIXER_CHANNELS {
            let mut fader =
                app::widget_from_id::<valuator::Slider>(&format!("mixer_visual_fader_{track:02}"))
                    .unwrap();
            let mut tracknum =
                app::widget_from_id::<frame::Frame>(&format!("mixer_visual_tracknum_{track:02}"))
                    .unwrap();
            fader.set_value(0.0);
            fader.do_callback();
            tracknum.clear_damage();
            fader.set_value(127.0);
            fader.do_callback();
            assert!(tracknum.damage(), "track {track} number not redrawn");
        }
    });
}

#[test]
fn mixer_channel_callbacks_target_their_own_channel() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();
        mixer::set_global_bypass(false);

        for track in 0..hd24_rust::MIXER_CHANNELS {
            let id = format!("mixer_visual_select_{track:02}");
            let mut button = app::widget_from_id::<button::RoundButton>(&id).unwrap();
            button.set_value(true);
            button.do_callback();
            assert_eq!(mixer::state().selected_channel, track, "{id}");
        }

        for track in 0..hd24_rust::MIXER_CHANNELS {
            let id = format!("mixer_visual_fader_{track:02}");
            let mut fader = app::widget_from_id::<valuator::Slider>(&id).unwrap();
            let value = 20.0 + track as f64;
            fader.set_value(value);
            fader.do_callback();
            assert_eq!(mixer::state().channels[track].fader, value as f32, "{id}");
        }

        for track in 0..hd24_rust::MIXER_CHANNELS {
            let id = format!("mixer_visual_solo_{track:02}");
            let mut button = app::widget_from_id::<button::Button>(&id).unwrap();
            button.set_value(true);
            button.do_callback();
            assert!(mixer::state().channels[track].solo, "{id}");
        }
    });
}

#[test]
fn clearing_mixer_bypass_restores_fader_control_in_playback() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();
        mixer::set_global_bypass(false);

        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(48_000);
        state.play();
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            mixer::state(),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        assert!(backend.start(48_000, source).is_ok());
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });
        let render = || {
            let mut renderer = renderer.lock().unwrap();
            let mut output = [0.0; 2];
            renderer.render(1, &mut output);
            output
        };

        let unity = render();
        let mut fader = app::widget_from_id::<valuator::Slider>("mixer_visual_fader_00").unwrap();
        assert!(
            fader.active_r(),
            "fader should be active after bypass is cleared"
        );
        fader.set_value(30.0);
        fader.do_callback();
        let reduced = render();

        assert!((unity[0] - 0.5).abs() < 0.001);
        assert!((unity[1] - 0.5).abs() < 0.001);
        assert!((reduced[0] - 0.05).abs() < 0.001);
        assert!((reduced[1] - 0.05).abs() < 0.001);

        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.stop();
            renderer.set_recorder_state(state);
        }
        reset_mixer_state();
    });
}

#[test]
fn pan_dial_drives_playback_after_bypass_cleared() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();
        mixer::set_global_bypass(false);

        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(48_000);
        state.play();
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            state,
            mixer::state(),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        assert!(backend.start(48_000, source).is_ok());
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "pan",
            kind: AudioBackendKind::Null,
        });

        let mut pan = app::widget_from_id::<valuator::Dial>("mixer_visual_pan_00")
            .expect("first mixer pan dial");
        assert!(
            pan.active_r(),
            "pan dial should be active after bypass is cleared"
        );
        let mut output = vec![0.0; 2];

        renderer.lock().unwrap().render(1, &mut output);

        assert!((output[0] - 0.5).abs() < 0.001);
        assert!((output[1] - 0.5).abs() < 0.001);

        pan.set_value(127.0);
        pan.do_callback();

        renderer.lock().unwrap().render(1, &mut output);

        assert!(output[0].abs() < 0.001);
        assert!((output[1] - 1.0).abs() < 0.001);

        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.stop();
            renderer.set_recorder_state(state);
        }
        reset_mixer_state();
    });
}

#[test]
fn eq_gain_dial_drives_playback_after_bypass_cleared() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();
        mixer::set_global_bypass(false);

        let tracks = 1;
        let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
        state.set_song_length(20_000);
        state.play();
        let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
            Box::new(ToneWampleSource {
                tracks,
                frequency: 100.0,
            }),
            state,
            mixer::state(),
        )));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        assert!(backend.start(48_000, source).is_ok());
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "eq",
            kind: AudioBackendKind::Null,
        });

        let peak = || {
            let mut output = vec![0.0; 9_600];
            renderer.lock().unwrap().render(4_800, &mut output);
            output
                .iter()
                .map(|value| value.abs())
                .fold(0.0f32, f32::max)
        };

        let plain = peak();
        let mut gain = app::widget_from_id::<valuator::Dial>("mixer_visual_eq_gain_1")
            .expect("first EQ gain dial");
        assert!(
            gain.active_r(),
            "EQ gain dial should be active after bypass is cleared"
        );
        gain.set_value(20.0);
        gain.do_callback();
        let boosted = peak();

        assert!(
            boosted > plain * 1.5,
            "EQ gain dial should raise peak: {boosted} vs {plain}"
        );

        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.stop();
            renderer.set_recorder_state(state);
        }
        reset_mixer_state();
    });
}

#[test]
fn mixer_eq_controls_follow_selected_channel() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        reset_mixer_state();

        mixer::set_eq_gain(1, 0, -7.0).unwrap();
        mixer::set_eq_frequency(1, 0, 250.0).unwrap();
        mixer::set_eq_band_enabled(1, 0, false).unwrap();
        mixer::select_channel(1).unwrap();

        let gain = app::widget_from_id::<valuator::Dial>("mixer_visual_eq_gain_1")
            .expect("first EQ gain dial");
        let gain_display = app::widget_from_id::<output::Output>("mixer_visual_eq_gain_value_1")
            .expect("first EQ gain display");
        let band_enabled = app::widget_from_id::<button::CheckButton>("mixer_visual_eq_band_1")
            .expect("first EQ band checkbox");
        assert_eq!(gain.value(), -7.0);
        assert_eq!(gain_display.value(), "-7");
        assert!(!band_enabled.value());

        let mut gain = gain;
        gain.set_value(3.0);
        gain.do_callback();
        let band = mixer::eq_band(1, 0).expect("selected channel EQ band");
        assert_eq!(band.gain_db, 3.0);
        assert_eq!(gain_display.value(), "3");
    });
}

#[test]
fn mixer_bypass_controls_channel_and_eq_group_activity() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        let channels = app::widget_from_id::<group::Group>("mixer_visual_channel_group")
            .expect("mixer channel group id");
        let eq = app::widget_from_id::<group::Group>("mixer_visual_eq_group")
            .expect("mixer EQ group id");
        let fader = app::widget_from_id::<valuator::Slider>("mixer_visual_fader_00")
            .expect("first mixer fader");
        let eq_enabled = app::widget_from_id::<button::CheckButton>("mixer_visual_eq_on")
            .expect("global EQ checkbox");
        let pan = app::widget_from_id::<valuator::Dial>("mixer_visual_pan_00")
            .expect("first mixer pan dial");

        mixer::set_global_bypass(true);
        assert!(
            !channels.active_r(),
            "channels should be inactive while bypassed"
        );
        assert!(!eq.active_r(), "EQ should be inactive while bypassed");
        assert!(
            !eq_enabled.active_r(),
            "global EQ checkbox should be inactive while bypassed"
        );
        assert!(
            !fader.active_r(),
            "channel fader should be inactive while bypassed"
        );
        assert!(
            !pan.active_r(),
            "channel pan dial should be inactive while bypassed"
        );

        mixer::set_global_bypass(false);
        assert!(
            channels.active_r(),
            "channels should be active when mixer is not bypassed"
        );
        assert!(
            eq.active_r(),
            "EQ should be active when mixer is not bypassed"
        );
        assert!(
            eq_enabled.active_r(),
            "global EQ checkbox should be active when mixer is not bypassed"
        );
        assert!(
            fader.active_r(),
            "channel fader should be active when mixer is not bypassed"
        );
        assert!(
            pan.active_r(),
            "channel pan dial should be active when mixer is not bypassed"
        );

        mixer::set_global_bypass(true);
        assert!(
            !channels.active_r(),
            "channels should be inactive after bypass is restored"
        );
    });
}

#[test]
fn mixer_bypass_click_controls_solo_and_mute_button_state() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        fluid_setup::reset_visual_cache();
        reset_mixer_state();

        for track in 0..hd24_rust::MIXER_CHANNELS {
            mixer::set_mute(track, true).unwrap();
            mixer::set_solo(track, true).unwrap();
        }

        for (kind, down_gif) in [
            ("mute", "button_mute_dn.gif"),
            ("solo", "button_solo_dn.gif"),
        ] {
            for track in 0..hd24_rust::MIXER_CHANNELS {
                let id = format!("mixer_visual_{kind}_{track:02}");
                let button = app::widget_from_id::<button::Button>(&id).expect(&id);
                assert!(!button.active_r(), "{id} should be inactive while bypassed");
                assert_eq!(
                    fluid_setup::visual_button_value(&id),
                    Some(true),
                    "{id} should keep its value while bypassed"
                );
                assert_eq!(
                    fluid_setup::visual_gif(&id).as_deref(),
                    Some(down_gif),
                    "{id} should keep its on image while bypassed"
                );
            }
        }

        let mut bypass = app::widget_from_id::<button::Button>("mixer_visual_bypass")
            .expect("mixer bypass button");
        bypass.set_value(false);
        bypass.do_callback();

        assert!(
            !mixer::global_bypass(),
            "clicking bypass again should enable the mixer"
        );

        for (kind, down_gif) in [
            ("mute", "button_mute_dn.gif"),
            ("solo", "button_solo_dn.gif"),
        ] {
            for track in 0..hd24_rust::MIXER_CHANNELS {
                let id = format!("mixer_visual_{kind}_{track:02}");
                let button = app::widget_from_id::<button::Button>(&id).expect(&id);
                assert!(
                    button.active_r(),
                    "{id} should be active after bypass is cleared"
                );
                assert_eq!(
                    fluid_setup::visual_button_value(&id),
                    Some(true),
                    "{id} should be on after bypass is cleared"
                );
                assert_eq!(
                    fluid_setup::visual_gif(&id).as_deref(),
                    Some(down_gif),
                    "{id} should show its on image after bypass is cleared"
                );
            }
        }
        mixer::set_global_bypass(true);
    });
}

#[test]
fn toggle_artwork_uses_down_image_for_lit_state_like_cpp() {
    let up = "button_solo.gif";
    let down = "button_solo_dn.gif";
    let lit = fluid_setup::toggle_artwork(up, down, true);
    assert_eq!(lit.image, down);
    assert_eq!(lit.deimage, down);
    assert_eq!(lit.display, down);

    let off = fluid_setup::toggle_artwork(up, down, false);
    assert_eq!(off.image, up);
    assert_eq!(off.deimage, up);
    assert_eq!(off.display, up);
}

fn assert_state_gif(id: &str, expected_image: &str) {
    let pair =
        fluid_setup::visual_gif_pair(id).unwrap_or_else(|| panic!("no artwork cached for {id}"));
    assert_eq!(pair.0.as_str(), expected_image, "{id} image");
    assert_eq!(pair.1.as_str(), expected_image, "{id} inactive image");
    assert_eq!(
        fluid_setup::visual_gif(id).as_deref(),
        Some(expected_image),
        "{id} displayed image"
    );
}

fn assert_toggle_pair(
    id: &str,
    expected_image: &str,
    expected_deimage: &str,
    expected_display: &str,
    expected_value: bool,
    expected_active: bool,
) {
    let pair =
        fluid_setup::visual_gif_pair(id).unwrap_or_else(|| panic!("no artwork cached for {id}"));
    assert_eq!(pair.0.as_str(), expected_image, "{id} image");
    assert_eq!(pair.1.as_str(), expected_deimage, "{id} deimage");
    assert_eq!(
        fluid_setup::visual_gif(id).as_deref(),
        Some(expected_display),
        "{id} displayed gif"
    );
    assert_eq!(
        fluid_setup::visual_button_value(id),
        Some(expected_value),
        "{id} value"
    );
    let button =
        app::widget_from_id::<button::Button>(id).unwrap_or_else(|| panic!("no button for {id}"));
    assert_eq!(button.active_r(), expected_active, "{id} active");
}

fn assert_toggle_button_for_track(
    kind: &str,
    up: &str,
    down: &str,
    track: usize,
    lit: bool,
    mixer_active: bool,
) {
    let display = if lit { down } else { up };
    let mixer_id = format!("mixer_visual_{kind}_{track:02}");
    assert_toggle_pair(&mixer_id, display, display, display, lit, mixer_active);
    let recorder_id = format!("recorder_visual_{kind}_{:02}", track + 1);
    assert_toggle_pair(&recorder_id, display, display, display, lit, true);
}

fn assert_all_toggle_buttons(kind: &str, up: &str, down: &str, lit: bool, mixer_active: bool) {
    for track in 0..hd24_rust::MIXER_CHANNELS {
        assert_toggle_button_for_track(kind, up, down, track, lit, mixer_active);
    }
}

#[test]
fn bypass_keeps_solo_and_mute_artwork_while_disabled_like_cpp() {
    let kinds = [
        ("mute", "button_mute.gif", "button_mute_dn.gif"),
        ("solo", "button_solo.gif", "button_solo_dn.gif"),
    ];
    on_gui_thread(move || {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        reset_mixer_state();
        for track in 0..hd24_rust::MIXER_CHANNELS {
            mixer::set_mute(track, true).unwrap();
            mixer::set_solo(track, true).unwrap();
        }

        for (kind, up, down) in kinds {
            assert_all_toggle_buttons(kind, up, down, true, false);
        }

        mixer::set_global_bypass(false);
        for (kind, up, down) in kinds {
            assert_all_toggle_buttons(kind, up, down, true, true);
        }
        reset_mixer_state();
    });
}

#[test]
fn solo_mute_buttons_stay_in_sync_between_recorder_and_mixer_tabs() {
    let kinds = [
        ("mute", "button_mute.gif", "button_mute_dn.gif"),
        ("solo", "button_solo.gif", "button_solo_dn.gif"),
    ];
    on_gui_thread(move || {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        reset_mixer_state();
        mixer::set_global_bypass(false);

        let track = 6;
        for (kind, up, down) in kinds {
            let on = format!("mix-{kind} {} on", track + 1);
            apply_command(parse_command(&on).unwrap());
            assert_toggle_button_for_track(kind, up, down, track, true, true);
            assert_toggle_button_for_track(kind, up, down, 0, false, true);

            let off = format!("mix-{kind} {} off", track + 1);
            apply_command(parse_command(&off).unwrap());
            assert_toggle_button_for_track(kind, up, down, track, false, true);
        }
        reset_mixer_state();
    });
}

#[test]
fn project_song_tab_matches_fluid_controls() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        assert!(app::widget_from_id::<button::Button>("song_lengthen").is_none());
        assert!(app::widget_from_id::<button::Button>("song_recover_orphans").is_none());

        let go = app::widget_from_id::<button::Button>("song_go_locate").unwrap();
        let slip = app::widget_from_id::<menu::Choice>("song_track_slip").unwrap();
        let edit = app::widget_from_id::<button::Button>("song_edit_track_slip").unwrap();
        let protected = app::widget_from_id::<button::CheckButton>("song_write_protected").unwrap();
        let messages = app::widget_from_id::<output::Output>("song_messages").unwrap();
        assert_eq!(slip.y(), go.y() + 25);
        assert_eq!(edit.y(), slip.y());
        assert!(protected.y() > slip.y());
        assert!(messages.y() > protected.y());

        let hint = app::widget_from_id::<fltk::widget::Widget>("song_duration_hint").unwrap();
        let (label_width, _) = hint.measure_label();
        assert!(
            hint.w() >= label_width + 4,
            "duration hint is {}px wide but needs {}",
            hint.w(),
            label_width + 4
        );
    });
}

#[test]
fn drive_safety_radio_buttons_are_mutually_exclusive() {
    on_gui_thread(|| {
        let _app = app::App::default();
        apply_command(Command::DriveSafety(false));
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();

        let mut readonly =
            app::widget_from_id::<button::RoundButton>("drivesafety_readonly").unwrap();
        let mut readwrite =
            app::widget_from_id::<button::RoundButton>("drivesafety_readwrite").unwrap();
        assert!(
            readonly
                .parent()
                .unwrap()
                .is_same(&readwrite.parent().unwrap())
        );
        assert!(readonly.value());
        assert!(!readwrite.value());

        readwrite.set_value(true);
        readwrite.do_callback();
        assert!(!readonly.value());
        assert!(readwrite.value());
        assert!(settings::drive_write_enabled());
        assert_eq!(selected_open_mode(), OpenMode::ReadWrite);
        assert!(write_mode_error().is_none());

        readonly.set_value(true);
        readonly.do_callback();
        assert!(readonly.value());
        assert!(!readwrite.value());
        assert!(!settings::drive_write_enabled());
        assert_eq!(selected_open_mode(), OpenMode::ReadOnly);
        assert!(write_mode_error().is_some());
    });
}

#[test]
fn drive_safety_setting_persists_across_windows() {
    on_gui_thread(|| {
        let _app = app::App::default();
        apply_command(Command::DriveSafety(true));

        let _window = build_window(&DriveCatalog::empty());
        let readonly = app::widget_from_id::<button::RoundButton>("drivesafety_readonly").unwrap();
        let readwrite =
            app::widget_from_id::<button::RoundButton>("drivesafety_readwrite").unwrap();
        assert!(!readonly.value());
        assert!(readwrite.value());

        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn control_api_reports_and_recovers_orphan_clusters() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = build_window(&DriveCatalog::empty());
        win.show();
        app::flush();
        enable_drive_write_mode();

        let orphaned = TempPath::new("orphaned");
        let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 3;
        create_smart_hd24_image(orphaned.path(), &FormatParams::new(total_sectors), false).unwrap();
        create_song(orphaned.path(), 1, "Orphaned", 48_000, 24).unwrap();
        set_song_length(orphaned.path(), 1, 1, 8_192, true).unwrap();
        plant_orphan_cluster(orphaned.path(), 2);

        refresh_catalog(orphaned.path());
        apply_command(Command::Orphans);
        let status = app::widget_from_id::<output::Output>("status_message").unwrap();
        assert_eq!(status.value(), "Orphan clusters: 1 [2]");

        let before = app::widget_from_id::<output::Output>("song_duration").unwrap();
        assert_eq!(before.value(), "00:00:00.05");
        apply_command(Command::RecoverOrphans);
        let after = app::widget_from_id::<output::Output>("song_duration").unwrap();
        assert_eq!(after.value(), "00:00:00.10");
        assert!(find_orphan_clusters(orphaned.path()).unwrap().is_empty());
        assert_copy_tab_exports_tracks(orphaned.path());
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn recorder_jog_and_loop_helpers_update_state() {
    on_gui_thread(|| {
        recorder::set_song("test", 48_000, 96_000, 1, 24, false);
        recorder::seek(1000);
        recorder::jog(2);
        assert_eq!(recorder::position_wample(), 1600);
        recorder::jog(-6);
        assert_eq!(recorder::position_wample(), 0);
        recorder::set_loop_start(100);
        recorder::set_loop_end(2000);
        assert_eq!(recorder::loop_start(), 100);
        assert_eq!(recorder::state().loop_end, 2000);
        recorder::set_loop_enabled(true);
        assert!(recorder::loop_enabled());
        recorder::seek(48_000);
        assert_eq!(recorder::timecode(), "00:00:01:00");
    });
}

#[test]
fn loading_song_uses_stored_loop_points_for_auto_loop() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let mut points = vec![0; LOCATE_POINT_COUNT];
        points[LOCATE_LOOP_START] = 1_000;
        points[LOCATE_LOOP_END] = 3_000;

        recorder::set_song_with_locate_points("Loop", 48_000, 10_000, 1, 24, false, &points);
        assert_eq!(recorder::loop_start(), 1_000);
        assert_eq!(recorder::state().loop_end, 3_000);

        recorder::set_loop_enabled(true);
        let mut state = recorder::state();
        state.seek(2_999);
        state.advance(1);
        assert_eq!(state.position_wample, 1_000);
    });
}

#[test]
fn loading_song_clears_auto_play_and_return_when_loop_is_disabled() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        recorder::set_loop_enabled(true);
        assert!(recorder::state().auto_play);
        assert!(recorder::state().auto_return);

        recorder::set_song_with_locate_points("Loop", 48_000, 10_000, 1, 24, false, &[]);

        let state = recorder::state();
        assert!(!state.loop_enabled);
        assert!(!state.auto_play);
        assert!(!state.auto_return);
    });
}

#[test]
fn recorder_rewind_and_fast_forward_seek_five_seconds_like_cpp() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        recorder::set_song("Timing", 48_000, 480_000, 1, 24, false);
        recorder::seek(480_000);
        assert_eq!(recorder::state().sample_rate, 48_000);
        assert_eq!(recorder::position_wample(), 480_000);

        for expected in [240_000, 0, 0] {
            apply_command(Command::Recorder(RecorderCommand::Rewind));
            assert_eq!(recorder::position_wample(), expected);
        }

        for expected in [240_000, 480_000, 480_000] {
            apply_command(Command::Recorder(RecorderCommand::FastForward));
            assert_eq!(recorder::position_wample(), expected);
        }

        recorder::seek(470_000);
        apply_command(Command::Recorder(RecorderCommand::FastForward));
        assert_eq!(recorder::position_wample(), 480_000);
    });
}

#[test]
fn rewind_and_forward_buttons_emit_recorder_commands() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut rewind =
            app::widget_from_id::<button::RepeatButton>("recorder_visual_rew").unwrap();
        assert!(rewind.handle_event(enums::Event::Push));
        assert_eq!(
            recv_control_command(&receiver),
            parse_command("rec-rew").unwrap()
        );

        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        let mut forward =
            app::widget_from_id::<button::RepeatButton>("recorder_visual_ffwd").unwrap();
        assert!(forward.handle_event(enums::Event::Push));
        assert_eq!(
            recv_control_command(&receiver),
            parse_command("rec-ffwd").unwrap()
        );
    });
}

#[test]
fn setlocate_button_right_click_holds_and_left_click_shows_hint() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        recorder::set_locate_mode(false);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        // Left press previews LEDs but does not latch mode.
        recorder::set_locate_preview(true);
        assert!(!recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopstart"),
            Some("button_lrc_led_on.gif".to_owned())
        );
        recorder::set_locate_preview(false);
        fluid_setup::lcd_show_set_locate_hint();
        assert!(!recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopstart"),
            Some("button_lrc_led.gif".to_owned())
        );

        // Right-click hold latches until next right click / locate store.
        recorder::set_locate_mode(true);
        assert!(recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopstart"),
            Some("button_lrc_led_on.gif".to_owned())
        );
        recorder::set_locate_mode(false);
        assert!(!recorder::set_locate_mode_active());
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            receiver.recv().is_none(),
            "SET LOC emitted a control command"
        );
    });
}

#[test]
fn setlocate_button_shows_down_image_while_depressed_or_held() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        recorder::set_locate_mode(false);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc.gif")
        );

        // Left mouse down previews locate LEDs and shows the down image.
        recorder::set_locate_preview(true);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc_dn.gif")
        );

        // Left mouse up restores the up image.
        recorder::set_locate_preview(false);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc.gif")
        );

        // Right-click hold keeps the down image for the latched mode.
        recorder::set_locate_mode(true);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc_dn.gif")
        );

        recorder::set_locate_mode(false);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc.gif")
        );
    });
}

#[test]
fn recorder_locate_commands_set_and_seek_like_cpp() {
    let path = gui_test_image("recorder_locate");
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();
    let image_path = path.path().to_path_buf();

    on_gui_thread(move || {
        let _app = app::App::default();
        let _window = build_window(&catalog);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let cases = [
            (RecorderLocatePoint::LoopStart, LOCATE_LOOP_START, 1111),
            (RecorderLocatePoint::LoopEnd, LOCATE_LOOP_END, 2222),
            (RecorderLocatePoint::PunchIn, LOCATE_PUNCH_IN, 3333),
            (RecorderLocatePoint::PunchOut, LOCATE_PUNCH_OUT, 4444),
        ];

        for (point, index, position) in cases {
            apply_command(Command::Recorder(RecorderCommand::SetLocate(
                super::control::SetLocateAction::Hold,
            )));
            recorder::seek(position);
            apply_command(Command::Recorder(RecorderCommand::Locate(point)));
            assert!(!recorder::set_locate_mode_active());
            assert_eq!(recorder::locate_point(index), Some(position));
            if index == LOCATE_LOOP_START {
                assert_eq!(recorder::loop_start(), position);
            }
            if index == LOCATE_LOOP_END {
                assert_eq!(recorder::state().loop_end, position);
            }
        }

        let persisted = DriveCatalog::open(&image_path, OpenMode::ReadOnly).unwrap();
        let song = &persisted.projects[0].songs[0];
        for (_, index, position) in cases {
            assert_eq!(song.locate_point_wamples[index], position);
        }

        for (point, index, position) in cases {
            recorder::seek(0);
            apply_command(Command::Recorder(RecorderCommand::Locate(point)));
            assert_eq!(recorder::position_wample(), position);
            assert_eq!(recorder::locate_point(index), Some(position));
        }
    });
}

#[test]
fn rec_setloc_click_release_shows_hint_and_does_not_latch() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        recorder::set_locate_mode(false);
        apply_command(Command::Recorder(RecorderCommand::SetLocate(
            super::control::SetLocateAction::ClickRelease,
        )));
        assert!(!recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopstart"),
            Some("button_lrc_led.gif".to_owned())
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l1c2"),
            Some(fluid_setup::lcd_gif_name(b'R'))
        );
        let [line1, line2] = recorder_lcd_lines();
        assert_eq!(line1, "  Right click   ");
        assert_eq!(line2, "    to hold     ");
        fluid_setup::lcd_restore_song_info();
        assert_fixture_song_on_lcd();
    });
}

#[test]
fn rec_setloc_click_release_releases_held_mode_without_hint() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        recorder::set_locate_mode(true);
        apply_command(Command::Recorder(RecorderCommand::SetLocate(
            super::control::SetLocateAction::ClickRelease,
        )));
        assert!(!recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopstart"),
            Some("button_lrc_led.gif".to_owned())
        );
        assert_fixture_song_on_lcd();
    });
}

#[test]
fn setlocate_left_click_releases_held_mode_without_hint() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        recorder::set_locate_mode(true);
        let mut setlocate =
            app::widget_from_id::<button::Button>("recorder_visual_setlocate").unwrap();

        assert!(setlocate.handle_event(enums::Event::Push));
        assert!(
            recorder::set_locate_mode_active(),
            "left press must keep the hold active"
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc_dn.gif")
        );

        assert!(setlocate.handle_event(enums::Event::Released));
        assert!(
            !recorder::set_locate_mode_active(),
            "left click must release the hold"
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc.gif")
        );
        assert_fixture_song_on_lcd();
    });
}

#[test]
fn rec_setloc_hold_latches_mode() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        recorder::set_locate_mode(false);
        apply_command(Command::Recorder(RecorderCommand::SetLocate(
            super::control::SetLocateAction::Hold,
        )));
        assert!(recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_loopstart"),
            Some("button_lrc_led_on.gif".to_owned())
        );
        recorder::set_locate_mode(false);
    });
}

#[test]
fn rec_left_click_while_stopped_shows_hold_hint_without_arming() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::None);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut record = app::widget_from_id::<button::Button>("recorder_visual_rec").unwrap();
        assert!(record.handle_event(enums::Event::Push));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_dn_off.gif"),
            "lone REC press must show the down image with the LED off"
        );
        assert!(!recorder::state().record_ready);
        assert!(
            receiver.recv().is_none(),
            "lone REC press must not arm or record"
        );

        assert!(record.handle_event(enums::Event::Released));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_up_off.gif")
        );
        assert!(!recorder::state().record_ready);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l1c2"),
            Some(fluid_setup::lcd_gif_name(b'R'))
        );
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn rec_left_click_while_playing_does_not_record() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        if !select_first_fixture_song(&catalog) {
            return;
        }
        recorder::set_held_button(recorder::HeldButton::None);
        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        state.record_ready = false;
        state.recording = false;
        recorder::apply_state(state);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let mut record = app::widget_from_id::<button::Button>("recorder_visual_rec").unwrap();
        assert!(record.handle_event(enums::Event::Push));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_dn_off.gif")
        );
        assert!(
            receiver.recv().is_none(),
            "lone REC press while playing must not start recording"
        );
        assert!(record.handle_event(enums::Event::Released));
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_up_off.gif")
        );
        assert!(receiver.recv().is_none());
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn paired_rec_and_play_both_orders_emit_record_then_play() {
    for first in [recorder::HeldButton::Record, recorder::HeldButton::Play] {
        on_gui_thread(move || {
            fluid_setup::reset_visual_cache();
            let _app = app::App::default();
            let catalog = gui_test_catalog();
            let _window = build_window(&catalog);
            recorder::set_song("Pair", 48_000, 96_000, 1, 2, false);
            recorder::set_arm(0, true).unwrap();
            apply_command(Command::Recorder(RecorderCommand::Stop));
            recorder::set_held_button(first);
            let receiver = app::channel::<Command>().1;
            while receiver.recv().is_some() {}

            if first == recorder::HeldButton::Record {
                recorder::play_button_press();
            } else {
                recorder::rec_button_press();
            }

            assert_eq!(
                receiver.recv(),
                Some(Command::Recorder(RecorderCommand::Record(true)))
            );
            assert_eq!(
                receiver.recv(),
                Some(Command::Recorder(RecorderCommand::Play))
            );
            assert_eq!(recorder::held_button(), recorder::HeldButton::None);
            assert!(receiver.recv().is_none());
            recorder::set_held_button(recorder::HeldButton::None);
        });
    }
}

#[test]
fn paired_record_without_armed_tracks_shows_message() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        recorder::set_song("Empty", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::Record);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::play_button_press();

        assert!(
            receiver.recv().is_none(),
            "pair must not start without an armed track"
        );
        assert_eq!(recorder::held_button(), recorder::HeldButton::None);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l1c0"),
            Some(fluid_setup::lcd_gif_name(b'N'))
        );
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn record_pair_without_armed_keeps_transport_unchanged() {
    for transport in [TransportState::Stopped, TransportState::Playing] {
        for first in [recorder::HeldButton::Record, recorder::HeldButton::Play] {
            on_gui_thread(move || {
                let _app = app::App::default();
                let catalog = gui_test_catalog();
                let _window = build_window(&catalog);
                let _restore = LcdRestoreGuard;
                fluid_setup::lcd_restore_song_info();
                recorder::set_song("Empty", 48_000, 96_000, 1, 2, false);
                let mut state = recorder::state();
                state.transport = transport;
                state.record_ready = false;
                state.recording = false;
                recorder::apply_state(state);
                recorder::set_held_button(first);
                let receiver = app::channel::<Command>().1;
                while receiver.recv().is_some() {}

                if first == recorder::HeldButton::Record {
                    recorder::play_button_press();
                } else {
                    recorder::rec_button_press();
                }

                assert!(
                    receiver.recv().is_none(),
                    "failed pair must not send a transport command"
                );
                let state = recorder::state();
                assert_eq!(
                    state.transport, transport,
                    "failed pair must not change the transport state"
                );
                assert!(!state.record_ready);
                assert!(!state.recording);
                assert_eq!(recorder::held_button(), recorder::HeldButton::None);
                assert_eq!(
                    fluid_setup::visual_gif("recorder_visual_lcd_l1c0"),
                    Some(fluid_setup::lcd_gif_name(b'N'))
                );
                recorder::set_held_button(recorder::HeldButton::None);
            });
        }
    }
}

#[test]
fn rec_right_click_then_play_left_click_no_armed_preserves_state() {
    fn lcd_snapshot() -> Vec<Option<String>> {
        let mut cells = Vec::with_capacity(32);
        for line in 1..=2 {
            for column in 0..16 {
                cells.push(fluid_setup::visual_gif(&format!(
                    "recorder_visual_lcd_l{line}c{column:x}"
                )));
            }
        }
        cells
    }
    fn visual_snapshot(ids: &[&'static str]) -> Vec<(&'static str, Option<String>)> {
        ids.iter()
            .map(|id| (*id, fluid_setup::visual_gif(id)))
            .collect()
    }
    fn locate_snapshot() -> Vec<Option<u32>> {
        (0..LOCATE_POINT_COUNT)
            .map(recorder::locate_point)
            .collect()
    }
    fn peak_snapshot() -> (control::PeakMode, bool, Vec<control::PeakMode>) {
        let tracks = (0..MAX_TRACKS).map(recorder::peak_track_mode).collect();
        (
            recorder::peak_mode(),
            recorder::peak_hold_decay_pending(),
            tracks,
        )
    }

    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        recorder::set_song("Empty", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        let started = recorder::state();
        assert_eq!(
            started.transport,
            TransportState::Stopped,
            "precondition: transport must be stopped"
        );
        assert!(
            started.armed.iter().all(|armed| !armed),
            "precondition: no tracks must be armed"
        );

        let watched = [
            "recorder_visual_rec",
            "recorder_visual_play",
            "recorder_visual_stop",
            "recorder_visual_ffwd",
            "recorder_visual_rew",
            "recorder_visual_setlocate",
            "recorder_visual_loopstart",
            "recorder_visual_loopend",
            "recorder_visual_punchin",
            "recorder_visual_punchout",
        ];

        let before_state = recorder::state();
        let before_held = recorder::held_button();
        let before_pressed = recorder::pressed_button();
        let before_lcd = lcd_snapshot();
        let before_visuals = visual_snapshot(&watched);
        let before_song = recorder::lcd_song_info();
        let before_locates = locate_snapshot();
        let before_last_arm = recorder::last_arm_track();
        let before_arm_markers = recorder::arm_range_markers();
        let before_mount_speed = recorder::mount_speed_bytes_per_second();
        let before_peaks = peak_snapshot();

        recorder::toggle_hold(recorder::HeldButton::Record);
        let mut play = app::widget_from_id::<button::Button>("recorder_visual_play").unwrap();
        assert!(play.handle_event(enums::Event::Push));
        assert!(play.handle_event(enums::Event::Released));
        play.do_callback();

        let message_lcd = lcd_snapshot();
        assert_eq!(
            message_lcd[0],
            Some(fluid_setup::lcd_gif_name(b'N')),
            "No Tracks Armed must be shown"
        );
        assert!(
            receiver.recv().is_none(),
            "no transport command must be sent"
        );
        assert_eq!(
            recorder::state().transport,
            TransportState::Stopped,
            "transport must not start playing"
        );
        assert!(
            !recorder::state().recording,
            "recorder must not enter recording"
        );

        // While/after message is displayed, all non-LCD system state must be unchanged.
        assert_eq!(recorder::state(), before_state, "RecorderState changed");
        assert_eq!(recorder::held_button(), before_held, "held button changed");
        assert_eq!(
            recorder::pressed_button(),
            before_pressed,
            "pressed button changed"
        );
        assert_eq!(
            visual_snapshot(&watched),
            before_visuals,
            "transport/locate visuals changed"
        );
        assert_eq!(
            recorder::lcd_song_info(),
            before_song,
            "song display changed"
        );
        assert_eq!(locate_snapshot(), before_locates, "locate points changed");
        assert_eq!(
            recorder::last_arm_track(),
            before_last_arm,
            "last arm track changed"
        );
        assert_eq!(
            recorder::arm_range_markers(),
            before_arm_markers,
            "arm range markers changed"
        );
        assert_eq!(
            recorder::mount_speed_bytes_per_second(),
            before_mount_speed,
            "mount speed changed"
        );
        assert_eq!(peak_snapshot(), before_peaks, "peak state changed");

        fluid_setup::lcd_cancel_timed();
        fluid_setup::lcd_restore_song_info();
        assert_eq!(
            lcd_snapshot(),
            before_lcd,
            "LCD state did not restore to pre-click state"
        );
    });
}

#[test]
fn play_with_pending_record_without_armed_leaves_transport_stopped() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let _restore = LcdRestoreGuard;
        fluid_setup::lcd_restore_song_info();
        recorder::set_song("Empty", 48_000, 96_000, 1, 2, false);
        let mut state = recorder::state();
        state.transport = TransportState::Stopped;
        state.record_ready = true;
        state.recording = false;
        recorder::apply_state(state);

        apply_command(Command::Recorder(RecorderCommand::Play));

        let state = recorder::state();
        assert_eq!(state.transport, TransportState::Stopped);
        assert!(!state.recording);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l1c0"),
            Some(fluid_setup::lcd_gif_name(b'N'))
        );
    });
}

#[test]
fn right_click_hold_is_exclusive_and_toggles_off() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::SetLocate);
        assert!(recorder::set_locate_mode_active());

        recorder::toggle_hold(recorder::HeldButton::Record);
        assert_eq!(recorder::held_button(), recorder::HeldButton::Record);
        assert!(!recorder::set_locate_mode_active());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_setlocate").as_deref(),
            Some("button_lrc.gif")
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_dn_off.gif")
        );

        recorder::toggle_hold(recorder::HeldButton::Record);
        assert_eq!(recorder::held_button(), recorder::HeldButton::None);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_up_off.gif")
        );

        recorder::toggle_hold(recorder::HeldButton::Play);
        assert_eq!(recorder::held_button(), recorder::HeldButton::Play);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_play").as_deref(),
            Some("button_play_dn.gif")
        );
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn lone_play_click_while_recording_cancels_record() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_held_button(recorder::HeldButton::None);
        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        state.record_ready = true;
        state.recording = true;
        recorder::apply_state(state);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::play_button_press();

        assert_eq!(
            receiver.recv(),
            Some(Command::Recorder(RecorderCommand::Record(false)))
        );
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn right_click_play_with_nothing_held_starts_transport_and_latches() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::None);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::play_button_right_press();

        assert_eq!(
            receiver.recv(),
            Some(Command::Recorder(RecorderCommand::Play)),
            "right-click PLAY must start transport on mouse-down"
        );
        assert_eq!(recorder::held_button(), recorder::HeldButton::Play);
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::None);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_play").as_deref(),
            Some("button_play_dn.gif")
        );

        recorder::play_button_right_press();

        assert_eq!(recorder::held_button(), recorder::HeldButton::None);
        assert!(receiver.recv().is_none());
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn left_click_latched_play_unlatches_on_release_without_transport() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::None);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::play_button_right_press();
        assert_eq!(
            receiver.recv(),
            Some(Command::Recorder(RecorderCommand::Play))
        );
        assert_eq!(recorder::held_button(), recorder::HeldButton::Play);

        recorder::play_button_press();
        assert!(receiver.recv().is_none(), "press must not send transport");
        assert_eq!(recorder::held_button(), recorder::HeldButton::Play);
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::Play);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_play").as_deref(),
            Some("button_play_dn.gif")
        );

        recorder::play_button_release();
        assert!(receiver.recv().is_none(), "release must not send transport");
        assert_eq!(recorder::held_button(), recorder::HeldButton::None);
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::None);
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_play").as_deref(),
            Some("button_play.gif")
        );
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn lone_rec_click_while_recording_keeps_led_on_and_does_not_cancel() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_held_button(recorder::HeldButton::None);
        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        state.record_ready = true;
        state.recording = true;
        recorder::apply_state(state);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::rec_button_press();
        assert!(
            receiver.recv().is_none(),
            "lone REC left-click must not cancel recording"
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_dn_on.gif"),
            "REC left-click must keep the LED lit"
        );

        recorder::rec_button_release();
        assert!(receiver.recv().is_none());
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_rec").as_deref(),
            Some("button_rec_dn_on.gif"),
            "REC must still show the lit down image after release"
        );
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

#[test]
fn play_press_releases_latched_stop() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::Recorder(RecorderCommand::Stop));
        recorder::set_held_button(recorder::HeldButton::None);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}

        recorder::stop_button_right_press();
        while let Some(command) = receiver.recv() {
            apply_command(command);
        }
        assert_eq!(recorder::held_button(), recorder::HeldButton::Stop);

        recorder::play_button_press();
        assert_eq!(
            receiver.recv(),
            Some(Command::Recorder(RecorderCommand::Play)),
            "play press must start playback"
        );
        assert_eq!(
            recorder::held_button(),
            recorder::HeldButton::None,
            "stop latch must be released"
        );
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::Play);
        assert_ne!(
            fluid_setup::visual_gif("recorder_visual_stop").as_deref(),
            Some("button_stop_dn.gif"),
            "stop must not remain latched/down"
        );
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_play").as_deref(),
            Some("button_play_dn.gif")
        );

        recorder::play_button_release();
        assert_eq!(recorder::pressed_button(), recorder::HeldButton::None);
        recorder::set_held_button(recorder::HeldButton::None);
        while receiver.recv().is_some() {}
    });
}

#[test]
fn recorder_lcd_strings_follow_cpp_escapes() {
    assert_eq!(recorder::lcd_song_line1(1, "Song One"), "S01:\"Song One\"");
    assert_eq!(
        recorder::lcd_song_line1(2, "1234567890X"),
        "S02:\"1234567890\u{4}"
    );
    assert_eq!(
        recorder::lcd_status_line2("00:00:01:05", false, 24),
        "00:00:01:05 \u{2}24t"
    );
    assert_eq!(
        recorder::lcd_status_line2("00:00:01:05", true, 8),
        "00:00:01:05 \u{1}08t"
    );
}

#[test]
fn recorder_lcd_maps_control_bytes_to_cpp_gifs() {
    assert_eq!(
        fluid_setup::lcd_gif_name(1),
        "HD24_matrix_writeprotected.gif"
    );
    assert_eq!(fluid_setup::lcd_gif_name(2), "HD24_matrix_writeenabled.gif");
    assert_eq!(fluid_setup::lcd_gif_name(3), "HD24_matrix_arrowleft.gif");
    assert_eq!(fluid_setup::lcd_gif_name(4), "HD24_matrix_arrowright.gif");
    assert_eq!(fluid_setup::lcd_gif_name(32), "HD24_matrix_32.gif");
}

#[test]
fn mount_progress_bar_maps_percent_to_cells_and_text() {
    let (empty, empty_text) = fluid_setup::lcd_progress_bar(0);
    assert_eq!(empty, [0; fluid_setup::LCD_PROGRESS_CELLS]);
    assert_eq!(empty_text, "  (0%)");

    let (half, half_text) = fluid_setup::lcd_progress_bar(50);
    assert_eq!(half, [5, 5, 5, 5, 5, 0, 0, 0, 0, 0]);
    assert_eq!(half_text, " (50%)");

    let (full, full_text) = fluid_setup::lcd_progress_bar(100);
    assert_eq!(full, [5; fluid_setup::LCD_PROGRESS_CELLS]);
    assert_eq!(full_text, "(100%)");
}

#[test]
fn mount_progress_cells_use_progress_artwork() {
    assert_eq!(fluid_setup::lcd_progress_gif(0), "HD24_matrix_32.gif");
    assert_eq!(
        fluid_setup::lcd_progress_gif(1),
        "HD24_matrix_progress_1.gif"
    );
    assert_eq!(
        fluid_setup::lcd_progress_gif(5),
        "HD24_matrix_progress_5.gif"
    );
    assert_eq!(
        fluid_setup::lcd_progress_gif(9),
        "HD24_matrix_progress_5.gif"
    );
}

#[test]
fn mount_progress_artwork_files_exist() {
    let images = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/images");
    for pixels in 1..=5 {
        let path = images.join(fluid_setup::lcd_progress_gif(pixels));
        assert!(
            path.is_file(),
            "missing progress artwork: {}",
            path.display()
        );
    }
}

#[test]
fn mount_progress_renders_label_bar_and_percentage_on_the_lcd() {
    on_gui_thread(|| {
        let _window = build_window(&DriveCatalog::empty());
        let _restore = LcdRestoreGuard;

        fluid_setup::lcd_show_progress("Selecting Image ", 50);

        for column in 0..5 {
            let id = format!("recorder_visual_lcd_l2c{column:x}");
            assert_eq!(
                fluid_setup::visual_gif(&id).as_deref(),
                Some("HD24_matrix_progress_5.gif")
            );
        }
        for column in 5..10 {
            let id = format!("recorder_visual_lcd_l2c{column:x}");
            assert_eq!(
                fluid_setup::visual_gif(&id).as_deref(),
                Some("HD24_matrix_32.gif")
            );
        }
        for (offset, code) in b" (50%)".iter().copied().enumerate() {
            let id = format!("recorder_visual_lcd_l2c{:x}", 10 + offset);
            assert_eq!(
                fluid_setup::visual_gif(&id),
                Some(fluid_setup::lcd_gif_name(code))
            );
        }
        assert_eq!(
            fluid_setup::visual_gif("recorder_visual_lcd_l1c0").as_deref(),
            Some("HD24_matrix_83.gif")
        );
    });
}

#[test]
fn help_messages_match_fluid_messages() {
    assert_eq!(
        fluid_setup::help_text("help_drive_safety"),
        Some(
            "In 'Read only' mode, HD24connect will never write to HD24 drives.\n\
             This guarantees safe operation and therefore it's the recommended\n\
             setting if you typically only transfer from HD24 drives to your\n\
             computer but not the other way around.\n\n\
             By enabling 'Read/write' mode, you permit HD24connect to write\n\
             to HD24 drives.\n\n\
             As this is the first public beta version with write support,\n\
             please adapt a safe workflow that guarantees that you have\n\
             backups of any important audio you may have. If you run into any \n\
             write support issues at all, please report them to the author of\n\
             this program as soon as possible.\n\n\
             Thank you for taking the time to read this."
        )
    );
    assert_eq!(
        fluid_setup::help_text("help_locate_points"),
        Some(
            "When a song is selected, the Save... and Load... buttons\n\
             allow you to save locate points to file and to load them\n\
             back from file again. The intended purpose is to permit \n\
             exporting identical time ranges across drives in multi-\n\
             drive recordings."
        )
    );
    assert_eq!(
        fluid_setup::help_text("help_split_size"),
        Some(
            "This option allows you to limit the size of exported files. \n\
             In the dropdown box, the following units are used:\n\n\
             MB - Megabyte, 1000x1000 bytes\n\
             GB - Gigabyte, 1000x1000x1000 bytes\n\
             GiB - Binary Gigabyte or Gibibyte, 1024x1024x1024 bytes\n\n\
             In any situation, the actual byte count is displayed on the right."
        )
    );
    assert_eq!(
        fluid_setup::help_text("help_rate_stamp"),
        Some(
            "Stamping files with another sample rates allows you \n\
             to export files with a sample rate that differs from the sample \n\
             rate at which the song was recorded. When using this option, \n\
             note that no resampling takes place; both the pitch and playback \n\
             speed will change compared to the original sample rate. "
        )
    );
    assert_eq!(
        fluid_setup::help_text("help_transfer_to_hd24"),
        Some(
            "To transfer files to the HD24, load one or more files.\n\
             Each file will be assigned to an empty track slot.\n\n\
             Before transferring, you will be able to rearrange the\n\
             order of the tracks by clicking on one or more tracks\n\
             and clicking the up or down arrow buttons.\n\n\
             When a track slot is empty, the existing track will be\n\
             preserved, unless 'Erase' or 'SMPTE' is selected on \n\
             the right of the track.\n\n\
             When a file to transfer contains multiple tracks, you\n\
             can choose to mixdown the file to mono (the default), \n\
             or you can select the track that you want to transfer \n\
             to the HD24 drive.\n\n\
             The 'Offset' field allows you to specify how far into \n\
             the song writing will start. This permits you to use\n\
             audio from several sources to fill up one song, and is\n\
             for example useful to re-combine the parts resulting \n\
             from auto-splitting back into one long recording.\n"
        )
    );
    assert_eq!(
        fluid_setup::drive_info_text(None),
        "No device is currently selected."
    );
    let mut catalog = DriveCatalog::empty();
    catalog.path = PathBuf::from("/tmp/hd24.img");
    assert_eq!(
        fluid_setup::drive_info_text(Some(&catalog)),
        "Additional device information\nDevice name: /tmp/hd24.img\nVolume is a drive image. \n"
    );
}

#[test]
fn split_choice_labels_match_fluid() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        let choice = app::widget_from_id::<menu::Choice>("copy_split_choice").unwrap();
        let expected = [
            "650 MB (74 minute CD)",
            "700 MB (80 minute CD)",
            "1 GiB (Recommended for wave editors)",
            "2 GiB (Max. legal WAV size)",
            "4 GiB (Max. 32-bit limit)",
            "4.7 GB (DVD size)",
            "User defined, specify -->",
        ];
        assert_eq!(choice.size(), expected.len() as i32 + 1);
        for (index, label) in expected.iter().enumerate() {
            assert_eq!(choice.text(index as i32).as_deref(), Some(*label));
        }
        assert_eq!(USER_SPLIT_INDEX, 6);
    });
}

#[test]
fn help_buttons_exist_in_gui() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        for id in fluid_setup::HELP_BUTTON_IDS {
            assert!(
                app::widget_from_id::<button::Button>(id).is_some(),
                "missing help button {id}"
            );
        }
    });
}

#[test]
fn new_song_helpers_match_cpp_dialog() {
    assert_eq!(new_song::filter_name("a/b\\c:d*e?f\"g<h>i|j"), "abcdefghij");
    assert_eq!(new_song::filter_name(&"x".repeat(70)).len(), 64);
    assert_eq!(new_song::parse_leading_u32("44100 Hz"), Some(44100));
    assert_eq!(new_song::parse_leading_u32("24"), Some(24));
    assert_eq!(new_song::parse_leading_u32("abc"), None);
    assert_eq!(new_song::effective_rate(44_100), 44_100);
    assert_eq!(new_song::effective_rate(88_200), 44_100);
    assert_eq!(new_song::max_track_index(44_100), 10);
    assert_eq!(new_song::max_track_index(96_000), 7);
    assert_eq!(
        new_song::length_wamples(0, 0, 10, 15, 44_100, 24, 2),
        463_050
    );
    assert_eq!(
        new_song::length_wamples(0, 0, 10, 50, 44_100, 24, 0),
        463_050
    );
    assert_eq!(
        new_song::length_wamples(0, 0, 10, 44_100, 44_100, 24, 1),
        485_100
    );
    assert_eq!(
        new_song::length_wamples(0, 0, 10, 15, 88_200, 12, 2),
        463_050
    );
}

#[test]
fn new_song_dialog_matches_fluid_layout() {
    on_gui_thread(|| {
        let _app = app::App::default();
        group::Group::set_current(None::<&group::Group>);
        let mut layout = fluid_ui::dialog_newsong::make_window();
        group::Group::set_current(None::<&group::Group>);
        new_song::setup(&mut layout);

        assert_eq!(layout.newwindow.label(), "New song");
        assert_eq!(layout.newwindow.x(), 212);
        assert_eq!(layout.newwindow.y(), 241);
        assert_eq!(layout.newwindow.w(), 500);
        assert_eq!(layout.newwindow.h(), 180);
        assert_eq!(layout.currname.value(), "Song Name");
        assert_eq!(layout.button_mode.label(), "Frames");
        assert_eq!(layout.numtracks.label(), "# of Tracks:");
        assert_eq!(layout.ratechoice.text(0).as_deref(), Some("44100 Hz"));
        assert_eq!(layout.ratechoice.text(3).as_deref(), Some("96000 Hz"));
        assert_eq!(layout.numtracks.text(0).as_deref(), Some("1"));
        assert_eq!(layout.numtracks.text(10).as_deref(), Some("24"));
        assert!(app::widget_from_id::<window::Window>("new_song_window").is_some());
        for id in ["new_song_ok", "new_song_cancel", "new_song_mode"] {
            assert!(
                app::widget_from_id::<button::Button>(id).is_some(),
                "missing new-song widget {id}"
            );
        }
        for id in [
            "new_song_hours",
            "new_song_minutes",
            "new_song_seconds",
            "new_song_subseconds",
        ] {
            assert!(
                app::widget_from_id::<input::IntInput>(id).is_some(),
                "missing new-song widget {id}"
            );
        }
        assert!(app::widget_from_id::<input::Input>("new_song_name").is_some());
        for id in ["new_song_rate", "new_song_tracks"] {
            assert!(
                app::widget_from_id::<menu::Choice>(id).is_some(),
                "missing new-song widget {id}"
            );
        }
    });
}

#[test]
fn recorder_visual_scale_clears_tab_header() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        let led_group =
            app::widget_from_id::<group::Group>("recorder_visual_led_group_01").unwrap();
        let page = led_group.parent().unwrap().parent().unwrap();
        assert_eq!(
            page.y(),
            85,
            "recorder tab page is not below the tab header"
        );
        assert_eq!(led_group.y(), 65, "VU display drifted inside the tab page");
        let clip =
            app::widget_from_id::<frame::Frame>("recorder_visual_trackinfo_01_db10").unwrap();
        assert_eq!(clip.y(), 69, "CLIP label drifted inside the tab page");
        let inp = app::widget_from_id::<frame::Frame>("recorder_visual_trackinfo_01_inp").unwrap();
        assert_eq!(inp.y(), 169, "INP label drifted inside the tab page");
    });
}

#[test]
fn menu_matches_cpp_labels_and_flags() {
    on_gui_thread(|| {
        let _window = build_window(&DriveCatalog::empty());
        let menu = app::widget_from_id::<menu::MenuBar>("main_menu_bar").unwrap();
        let menu_index = |label: &str| {
            (0..menu.size()).find(|&index| menu.text(index).as_deref() == Some(label))
        };
        let edit_menu_labels = [
            "&Edit",
            "Set Edit &Start",
            "Set Edit &End",
            "&Copy",
            "&Copy Mix",
            "&Replace",
            "&Undo",
            "&Redo",
        ];
        let labels: Vec<String> = (0..menu.size())
            .filter_map(|index| menu.text(index))
            .filter(|label| !edit_menu_labels.contains(&label.as_str()))
            .collect();
        let edit_labels: Vec<String> = (0..menu.size())
            .filter_map(|index| menu.text(index))
            .filter(|label| edit_menu_labels.contains(&label.as_str()))
            .collect();
        assert_eq!(
            edit_labels,
            vec![
                "&Edit",
                "Set Edit &Start",
                "Set Edit &End",
                "&Copy",
                "&Copy Mix",
                "&Replace",
                "&Undo",
                "&Redo",
            ]
        );
        let expected = [
            "&File",
            "&Detect HD24 drives",
            "&Open drive image...",
            "&Save drive image...",
            "Save &changes",
            "&Revert changes",
            "&Catalog",
            "&Export catalog...",
            "&Print catalog",
            "&Mixer",
            "&Save mixer settings to file,,,",
            "&Load mixer settings from file...",
            "&Save mixer settings to HD24 drive,,,",
            "&Load mixer settings from HD24 drive...",
            "&Recovery",
            "&Select device...",
            "Load &header file...",
            "&Create header file...",
            "Recover song from &power failure",
            "&Wavefix...",
            "E&xit",
            "&Tools",
            "Alter &order of songs in project",
            "Sort &Alphabetically",
            "&Options...",
            "Format...",
            "&Effects",
            "&Generate",
            "SMPTE",
            "Silence",
            "Click track...",
            "&Reverse audio",
            "&Fade in",
            "Fade &out",
            "&Help",
            "&About",
            "System &Info",
            "Report a &bug or request a feature",
            "&Credits",
        ];
        assert_eq!(labels, expected);

        let divider_labels = [
            "&Detect HD24 drives",
            "&Print catalog",
            "&Load mixer settings from file...",
            "&Recovery",
            "Alter &order of songs in project",
            "Format...",
            "Set Edit &End",
            "&Replace",
        ];
        for label in divider_labels {
            let index = menu_index(label).unwrap_or_else(|| panic!("missing menu item {label}"));
            assert!(
                menu.mode(index).contains(menu::MenuFlag::MenuDivider),
                "missing divider on {label}"
            );
        }

        let inactive_labels = [
            "&Save mixer settings to HD24 drive,,,",
            "&Load mixer settings from HD24 drive...",
        ];
        for label in inactive_labels {
            let index = menu_index(label).unwrap_or_else(|| panic!("missing menu item {label}"));
            assert!(
                menu.mode(index).contains(menu::MenuFlag::Inactive),
                "menu item is not inactive: {label}"
            );
        }

        let submenu_labels = [
            "&File",
            "&Catalog",
            "&Mixer",
            "&Recovery",
            "&Tools",
            "Alter &order of songs in project",
            "&Generate",
            "&Help",
        ];
        for label in submenu_labels {
            let index = menu_index(label).unwrap_or_else(|| panic!("missing menu item {label}"));
            assert!(
                menu.mode(index).contains(menu::MenuFlag::Submenu),
                "menu item is not a submenu: {label}"
            );
        }
    });
}

#[test]
fn loading_mixer_settings_disables_bypass() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let path = std::env::temp_dir().join(format!(
            "hd24connect_mixer_load_{}.mix",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, "[Master]\neqon=true\nmono=false\nfader=90\n").unwrap();
        mixer::set_global_bypass(true);
        mixer::load(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert!(!mixer::global_bypass());
        assert!(
            !app::widget_from_id::<button::CheckButton>("mixer_bypass")
                .unwrap()
                .value()
        );
    });
}

#[test]
fn menu_paths_map_to_cpp_actions() {
    let cases = [
        ("&File/&Detect HD24 drives", MenuAction::DetectDrives),
        ("&File/&Open drive image...", MenuAction::OpenImage),
        ("&File/&Save drive image...", MenuAction::SaveImage),
        (
            "&File/&Catalog/&Export catalog...",
            MenuAction::ExportCatalog,
        ),
        ("&File/&Catalog/&Print catalog", MenuAction::PrintCatalog),
        (
            "&File/&Mixer/&Save mixer settings to file,,,",
            MenuAction::SaveMixerFile,
        ),
        (
            "&File/&Mixer/&Load mixer settings from file...",
            MenuAction::LoadMixerFile,
        ),
        (
            "&File/&Mixer/&Save mixer settings to HD24 drive,,,",
            MenuAction::SaveMixerDrive,
        ),
        (
            "&File/&Mixer/&Load mixer settings from HD24 drive...",
            MenuAction::LoadMixerDrive,
        ),
        (
            "&File/&Recovery/&Select device...",
            MenuAction::SelectDevice,
        ),
        (
            "&File/&Recovery/Load &header file...",
            MenuAction::LoadHeader,
        ),
        (
            "&File/&Recovery/&Create header file...",
            MenuAction::CreateHeader,
        ),
        (
            "&File/&Recovery/Recover song from &power failure",
            MenuAction::RecoverPowerFailure,
        ),
        ("&File/&Recovery/&Wavefix...", MenuAction::Wavefix),
        ("&File/E&xit", MenuAction::Exit),
        ("&Edit/&Undo", MenuAction::Undo),
        ("&Edit/&Undo Reverse audio", MenuAction::Undo),
        ("&Edit/&Redo", MenuAction::Redo),
        ("&Edit/&Redo Reverse audio", MenuAction::Redo),
        ("&Edit/Set Edit &Start", MenuAction::SetEditStart),
        ("&Edit/Set Edit &End", MenuAction::SetEditEnd),
        ("&Edit/&Copy", MenuAction::CopyEditRange),
        ("&Edit/&Copy Mix", MenuAction::CopyMixEditRange),
        ("&Edit/&Replace", MenuAction::ReplaceClipboard),
        ("&Effects/&Reverse audio", MenuAction::ReverseEditRange),
        ("&Effects/&Fade in", MenuAction::FadeInEditRange),
        ("&Effects/Fade &out", MenuAction::FadeOutEditRange),
        (
            "&Tools/Alter &order of songs in project/Sort &Alphabetically",
            MenuAction::SortSongs,
        ),
        ("&Effects/&Generate/SMPTE", MenuAction::GenerateSmpte),
        ("&Effects/&Generate/Silence", MenuAction::GenerateSilence),
        ("&Tools/&Options...", MenuAction::Options),
        ("&Tools/Format...", MenuAction::Format),
        ("&Help/&About", MenuAction::About),
        ("&Help/System &Info", MenuAction::SystemInfo),
        (
            "&Help/Report a &bug or request a feature",
            MenuAction::ReportIssue,
        ),
        ("&Help/&Credits", MenuAction::Credits),
    ];
    for (path, expected) in cases {
        assert_eq!(menu_action(path), Some(expected), "bad action for {path}");
    }
    assert_eq!(menu_action("&File/Unknown"), None);
}

#[test]
fn generate_confirmation_accepts_yes_only() {
    assert_eq!(
        GENERATE_OVERWRITE_PROMPT,
        "This will overwrite the selected tracks, continue?"
    );
    assert!(generate_confirmed(Some(0)));
    assert!(!generate_confirmed(Some(1)));
    assert!(!generate_confirmed(None));
}

#[test]
fn reverse_audio_pushes_undo_layer_without_confirmation() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn reverse_edit_range_ui(");

    assert!(!body.contains("dialog::choice2_default"));
    assert!(!body.contains("generate_confirmed"));
    assert!(body.contains("push_edit_undo_layer(&catalog.path, \"Reverse audio\")"));
    assert!(body.contains("sync()"));
    assert!(!body.contains("refresh_catalog"));
    assert!(body.contains("update_snapshot()"));
}

#[test]
fn fade_audio_pushes_undo_layer_without_confirmation() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn fade_edit_range_ui(");

    assert!(!body.contains("dialog::choice2_default"));
    assert!(!body.contains("generate_confirmed"));
    assert!(body.contains("push_edit_undo_layer(&catalog.path, label)"));
    assert!(body.contains("sync()"));
    assert!(body.contains("update_snapshot()"));
}

#[test]
fn replace_menu_action_and_ctrl_v_are_wired() {
    assert_eq!(
        menu_action("&Edit/&Replace"),
        Some(MenuAction::ReplaceClipboard)
    );
    assert_eq!(
        menu_path_for_action(MenuAction::ReplaceClipboard),
        Some("&Edit/&Replace")
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | 'v'),
        Some(MenuAction::ReplaceClipboard)
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | enums::Shortcut::Shift | 'v'),
        None
    );
}

#[test]
fn replace_enabled_requires_clipboard_and_channel_multiple() {
    let clipboard = Clipboard {
        path: PathBuf::from("clipboard.wav"),
        channels: 2,
    };
    assert!(!replace_available(None, 2));
    assert!(!replace_available(Some(&clipboard), 0));
    assert!(!replace_available(Some(&clipboard), 1));
    assert!(!replace_available(Some(&clipboard), 3));
    assert!(replace_available(Some(&clipboard), 2));
    assert!(replace_available(Some(&clipboard), 4));
}

#[test]
fn track_selection_refreshes_replace_menu() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        recorder::apply_state(hd24_rust::RecorderState::new(MAX_TRACKS, 48_000));
        set_clipboard(Clipboard {
            path: PathBuf::from("clipboard.wav"),
            channels: 2,
        });
        refresh_edit_menu();

        let menu = app::widget_from_id::<menu::MenuBar>("main_menu_bar").unwrap();
        let before = menu.find_item("&Edit/&Replace").unwrap();
        assert!(
            !before.active(),
            "precondition: Replace disabled without selection"
        );

        apply_command(Command::Recorder(RecorderCommand::TrackSelectToggle(1)));
        apply_command(Command::Recorder(RecorderCommand::TrackSelectToggle(2)));

        assert_eq!(selected_track_indices(), vec![0, 1]);
        let after = menu.find_item("&Edit/&Replace").unwrap();
        assert!(
            after.active(),
            "Replace should follow track selection changes"
        );

        *clipboard_state() = previous_clipboard;
    });
}

#[test]
fn replace_audio_pushes_one_undo_layer_without_confirmation() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn replace_audio_ui(");

    assert!(!body.contains("dialog::choice2_default"));
    assert!(!body.contains("generate_confirmed"));
    assert_eq!(
        body.matches("push_edit_undo_layer(&catalog.path, \"Replace audio\")")
            .count(),
        1
    );
    assert_eq!(body.matches(".sync()").count(), 1);
    assert!(body.contains("update_snapshot()"));
}

#[test]
fn replace_region_uses_track_paste_progress_bar() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn replace_audio_ui(");

    assert!(body.contains("\"  Track Paste   \""));
    assert!(body.contains("lcd_show_progress"));
    assert!(body.contains("lcd_restore_song_info"));
}

fn gui_clipboard_file(name: &str, frames: usize) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "hd24_rust_replace_gui_{name}_{}_{id}",
        std::process::id()
    ));
    let mut bytes = Vec::with_capacity(frames * 3);
    for _ in 0..frames {
        let mut buffer = [0u8; 4];
        encode_le_sample(1_000, 24, &mut buffer);
        bytes.extend_from_slice(&buffer[..3]);
    }
    let mut writer = WavWriter::new(File::create(&path).unwrap(), 1, 48_000, 24).unwrap();
    writer.write_pcm(&bytes).unwrap();
    writer.finish().unwrap();
    path
}

struct ClipboardRestoreGuard {
    previous: Option<Clipboard>,
    path: PathBuf,
}

impl ClipboardRestoreGuard {
    fn set(path: PathBuf, channels: u16) -> Self {
        let previous = clipboard_state().clone();
        set_clipboard(Clipboard {
            path: path.clone(),
            channels,
        });
        Self { previous, path }
    }
}

impl Drop for ClipboardRestoreGuard {
    fn drop(&mut self) {
        *clipboard_state() = self.previous.clone();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn replace_from_clipboard_is_undoable() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("replace_undoable");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let clipboard_path = gui_clipboard_file("undoable", 1_000);
        let _clipboard = ClipboardRestoreGuard::set(clipboard_path, 1);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.position_wample = 4;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        assert_eq!(undo_label().as_deref(), Some("Replace audio"));
        let (audio, _source) = hd24_rust::SongAudio::open(image.path(), 1, 1).unwrap();
        let pasted = {
            let mut state = undo_state();
            let stack = &mut state.as_mut().unwrap().stack;
            audio.read_track_samples(stack, 0, 504, 1).unwrap()
        };
        assert_eq!(pasted, vec![1_000]);

        apply_menu_action(MenuAction::Undo);
        let restored = {
            let mut state = undo_state();
            let stack = &mut state.as_mut().unwrap().stack;
            audio.read_track_samples(stack, 0, 504, 1).unwrap()
        };
        assert_eq!(restored, vec![0]);
    });
}

#[test]
fn undoing_the_only_edit_greys_out_undo() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("replace_undo_greyed");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let clipboard_path = gui_clipboard_file("undo_greyed", 1_000);
        let _clipboard = ClipboardRestoreGuard::set(clipboard_path, 1);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.position_wample = 4;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);
        apply_menu_action(MenuAction::Undo);

        assert_eq!(undo_label(), None);
        assert_eq!(redo_label().as_deref(), Some("Replace audio"));
        let menu = app::widget_from_id::<menu::MenuBar>("main_menu_bar").unwrap();
        let undo_texts: Vec<String> = (0..menu.size())
            .filter_map(|index| menu.text(index))
            .filter(|label| label.contains("Undo"))
            .collect();
        assert!(
            !undo_texts.iter().any(|label| label.contains("session")),
            "baseline session shown as undoable: {undo_texts:?}"
        );
        let item = menu.find_item("&Edit/&Undo").unwrap();
        assert!(
            !item.active(),
            "Undo is still enabled after undoing the edit"
        );
    });
}

#[test]
fn successive_replace_edits_push_new_undo_layers() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("replace_new_layer_per_edit");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let clipboard_path = gui_clipboard_file("new_layer_per_edit", 1_000);
        let _clipboard = ClipboardRestoreGuard::set(clipboard_path, 1);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.position_wample = 4;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        {
            let guard = undo_state();
            let entry = guard.as_ref().unwrap();
            assert_eq!(entry.stack.layer_count(), 2);
            assert_eq!(entry.stack.active_layers(), 2);
            assert_eq!(entry.stack.undo_labels(), vec!["Replace audio"]);
        }

        let (audio, _source) = hd24_rust::SongAudio::open(image.path(), 1, 1).unwrap();
        let sample_at = |wample| {
            let mut guard = undo_state();
            let stack = &mut guard.as_mut().unwrap().stack;
            audio.read_track_samples(stack, 0, wample, 1).unwrap()[0]
        };
        assert_eq!(sample_at(504), 1_000);

        let mut state = recorder::state();
        state.position_wample = 1_004;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        {
            let guard = undo_state();
            let entry = guard.as_ref().unwrap();
            assert_eq!(entry.stack.layer_count(), 3);
            assert_eq!(entry.stack.active_layers(), 3);
            assert_eq!(
                entry.stack.undo_labels(),
                vec!["Replace audio", "Replace audio"]
            );
        }

        assert_eq!(sample_at(504), 1_000);
        assert_eq!(sample_at(1_504), 1_000);

        apply_menu_action(MenuAction::Undo);
        assert_eq!(sample_at(1_504), 0);
        assert_eq!(sample_at(504), 1_000);

        apply_menu_action(MenuAction::Undo);
        assert_eq!(sample_at(504), 0);
    });
}

#[test]
fn undo_replace_preserves_edit_points_set_before_copy() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("replace_keeps_edit_points");
        {
            let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
            hd24_rust::flatten_to_base(&mut stack, image.path()).unwrap();
        }
        let baseline = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let baseline_in = baseline.projects[0].songs[0].locate_point_wamples[LOCATE_EDIT_IN];
        let baseline_out = baseline.projects[0].songs[0].locate_point_wamples[LOCATE_EDIT_OUT];
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let _clipboard = ClipboardRestoreGuard::set(gui_clipboard_file("before_copy", 1), 1);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_IN,
            locate_edit::LocateEditResult {
                wamples: 4,
                name: "IN".to_owned(),
                use_as_range: false,
            },
        );
        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_OUT,
            locate_edit::LocateEditResult {
                wamples: 504,
                name: "OUT".to_owned(),
                use_as_range: false,
            },
        );

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(1).unwrap();
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::CopyEditRange);

        let mut state = recorder::state();
        state.position_wample = 1_004;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        let edit_points = || {
            let current = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
            let song = &current.projects[0].songs[0];
            (
                song.locate_point_wamples[LOCATE_EDIT_IN],
                song.locate_point_wamples[LOCATE_EDIT_OUT],
            )
        };
        let after_replace = edit_points();
        assert_eq!(after_replace, (4, 504));
        assert_ne!(after_replace.0, baseline_in);
        assert_ne!(after_replace.1, baseline_out);

        apply_menu_action(MenuAction::Undo);
        assert_eq!(
            edit_points(),
            (4, 504),
            "undo of replace reset edit in/out to earlier locate points"
        );
        let _ = std::fs::remove_file(hd24_rust::clipboard_path());
    });
}

#[test]
fn undo_two_replaces_preserves_locate_points_set_before_each_replace() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("replace_undo_two_levels_locates");
        {
            let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
            hd24_rust::flatten_to_base(&mut stack, image.path()).unwrap();
        }
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let _clipboard = ClipboardRestoreGuard::set(gui_clipboard_file("two_level", 1), 1);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let edit_points = || {
            let current =
                open_catalog_with_undo_stack(image.path(), current_catalog_options(image.path()))
                    .unwrap();
            let song = &current.projects[0].songs[0];
            (
                song.locate_point_wamples[LOCATE_EDIT_IN],
                song.locate_point_wamples[LOCATE_EDIT_OUT],
            )
        };

        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_IN,
            locate_edit::LocateEditResult {
                wamples: 4,
                name: "IN".to_owned(),
                use_as_range: false,
            },
        );
        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_OUT,
            locate_edit::LocateEditResult {
                wamples: 504,
                name: "OUT".to_owned(),
                use_as_range: false,
            },
        );
        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(1).unwrap();
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::CopyEditRange);

        let mut state = recorder::state();
        state.position_wample = 1_004;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);
        assert_eq!(edit_points(), (4, 504));

        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_IN,
            locate_edit::LocateEditResult {
                wamples: 8,
                name: "IN".to_owned(),
                use_as_range: false,
            },
        );
        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_OUT,
            locate_edit::LocateEditResult {
                wamples: 508,
                name: "OUT".to_owned(),
                use_as_range: false,
            },
        );
        let mut state = recorder::state();
        state.position_wample = 4;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::CopyEditRange);

        let mut state = recorder::state();
        state.position_wample = 1_004;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        assert_eq!(edit_points(), (8, 508));

        apply_menu_action(MenuAction::Undo);
        assert_eq!(
            edit_points(),
            (8, 508),
            "undo of replace 2 changed edit in/out set before replace 2"
        );

        apply_menu_action(MenuAction::Undo);
        assert_eq!(
            edit_points(),
            (8, 508),
            "undo of replace 1 changed edit in/out"
        );
        let _ = std::fs::remove_file(hd24_rust::clipboard_path());
    });
}

#[test]
fn copy_replace_lands_clipboard_at_edit_out_on_target_tracks() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("copy_replace_edit_out");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let source_values: Vec<i32> = (0..20)
            .map(|index| if (2..10).contains(&index) { 2_000 } else { 0 })
            .collect();
        let (audio, mut source) = hd24_rust::SongAudio::open_for_write(image.path(), 1, 1).unwrap();
        for track in 0..2 {
            audio
                .write_track_wamples(source.inner_mut(), track, 0, &source_values)
                .unwrap();
        }
        drop(source);

        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_IN,
            locate_edit::LocateEditResult {
                wamples: 2,
                name: "IN".to_owned(),
                use_as_range: false,
            },
        );
        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_OUT,
            locate_edit::LocateEditResult {
                wamples: 10,
                name: "OUT".to_owned(),
                use_as_range: false,
            },
        );

        let mut state = recorder::state();
        state.clear_track_selection();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(1).unwrap();
        state.position_wample = 10;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::CopyEditRange);
        assert!(clipboard_state().is_some(), "Ctrl-C did not fill clipboard");

        let mut state = recorder::state();
        state.clear_track_selection();
        state.toggle_track_selected(2).unwrap();
        state.toggle_track_selected(3).unwrap();
        state.position_wample = 10;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        let (audio, _source) = hd24_rust::SongAudio::open(image.path(), 1, 1).unwrap();
        let sample_at = |track: u32, wample: u32| {
            let mut guard = undo_state();
            let stack = &mut guard.as_mut().unwrap().stack;
            audio.read_track_samples(stack, track, wample, 1).unwrap()[0]
        };
        for track in [2, 3] {
            assert_eq!(sample_at(track, 9), 0, "paste moved before edit-out");
            assert_eq!(
                sample_at(track, 17),
                2_000,
                "clipboard missing at edit-out on track {track}"
            );
        }
        assert!(open_playback_renderer(image.path(), 1, 1).is_ok());
        *clipboard_state() = previous_clipboard;
    });
}

fn four_track_ten_second_image(prefix: &str) -> TempPath {
    let image = TempPath::new(prefix);
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 40;
    create_new_image(image.path(), total_sectors, "GUI", "Project").unwrap();
    create_song(image.path(), 1, "GUI Song", 48_000, 4).unwrap();
    set_song_length(image.path(), 1, 1, 480_000, true).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 0).unwrap();
    set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, 480_000).unwrap();
    set_last_project(image.path(), 1).unwrap();
    set_last_song(image.path(), 1, 1).unwrap();
    image
}

fn remove_undo_sidecars(path: &Path) {
    let base = path.as_os_str();
    for layer in 0.. {
        let mut os = base.to_os_string();
        if layer == 0 {
            os.push(".undo.h24");
        } else {
            os.push(format!(".undo.{layer}.h24"));
        }
        let overlay = PathBuf::from(&os);
        if !overlay.exists() {
            break;
        }
        let mut meta = os;
        meta.push(".meta");
        let _ = std::fs::remove_file(PathBuf::from(meta));
        let _ = std::fs::remove_file(overlay);
    }
}

fn copy_two_tracks_replace_other_two(image: &TempPath, catalog: &DriveCatalog) {
    enable_drive_write_mode();
    apply_command(Command::SelectProject(1));
    apply_command(Command::SelectSong(1));

    let values = vec![2_000; 480_000];
    let (audio, mut source) = hd24_rust::SongAudio::open_for_write(image.path(), 1, 1).unwrap();
    for track in 0..2 {
        audio
            .write_track_wamples(source.inner_mut(), track, 0, &values)
            .unwrap();
    }
    drop(source);

    apply_locate_edit_result(
        catalog,
        0,
        1,
        LOCATE_EDIT_IN,
        locate_edit::LocateEditResult {
            wamples: 0,
            name: "IN".to_owned(),
            use_as_range: false,
        },
    );
    apply_locate_edit_result(
        catalog,
        0,
        1,
        LOCATE_EDIT_OUT,
        locate_edit::LocateEditResult {
            wamples: 96_000,
            name: "OUT".to_owned(),
            use_as_range: false,
        },
    );

    let mut state = recorder::state();
    state.clear_track_selection();
    state.toggle_track_selected(0).unwrap();
    state.toggle_track_selected(1).unwrap();
    recorder::replace_state_without_refresh(state);
    apply_menu_action(MenuAction::CopyEditRange);
    assert!(clipboard_state().is_some(), "Ctrl-C did not fill clipboard");

    let mut state = recorder::state();
    state.clear_track_selection();
    state.toggle_track_selected(2).unwrap();
    state.toggle_track_selected(3).unwrap();
    state.position_wample = 96_000;
    recorder::replace_state_without_refresh(state);
    apply_menu_action(MenuAction::ReplaceClipboard);
    assert_eq!(undo_label().as_deref(), Some("Replace audio"));
}

#[test]
fn copy_two_tracks_replace_other_two_and_undo() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = four_track_ten_second_image("copy_replace_undo");
        {
            let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
            hd24_rust::flatten_to_base(&mut stack, image.path()).unwrap();
        }
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let _clipboard = ClipboardRestoreGuard::set(gui_clipboard_file("copy_replace_undo", 1), 1);
        copy_two_tracks_replace_other_two(&image, &catalog);
        let (audio, _source) = hd24_rust::SongAudio::open(image.path(), 1, 1).unwrap();
        let sample_at = |track: u32, wample: u32| {
            let mut guard = undo_state();
            let stack = &mut guard.as_mut().unwrap().stack;
            audio.read_track_samples(stack, track, wample, 1).unwrap()[0]
        };
        for track in 0..2 {
            assert_ne!(
                sample_at(track, 48_000),
                0,
                "track {track} lost its audio within the first four seconds"
            );
        }
        for track in 2..4 {
            assert_eq!(
                sample_at(track, 48_000),
                0,
                "track {track} was not silent before the paste"
            );
            assert_ne!(
                sample_at(track, 144_000),
                0,
                "replaced audio missing on track {track} within the first four seconds"
            );
        }

        apply_menu_action(MenuAction::Undo);
        for track in 0..2 {
            assert_ne!(
                sample_at(track, 48_000),
                0,
                "undo removed the original audio on track {track}"
            );
        }
        for track in 2..4 {
            assert_eq!(
                sample_at(track, 144_000),
                0,
                "replaced audio on track {track} survived undo"
            );
        }

        let _ = std::fs::remove_file(hd24_rust::clipboard_path());
        remove_undo_sidecars(image.path());
    });
}

fn forked_sample_at(image: &TempPath, track: u32, wample: u32) -> i32 {
    let mut guard = undo_state();
    let entry = guard.as_mut().unwrap();
    let fork =
        hd24_rust::fork_undo_stack(image.path(), OpenMode::ReadOnly, &mut entry.stack).unwrap();
    let (audio, mut fst) = hd24_rust::SongAudio::open_with_source(fork, 1, 1).unwrap();
    audio
        .read_track_samples(&mut fst, track, wample, 1)
        .unwrap()[0]
}

struct CopyReplaceCleanup(PathBuf);

impl Drop for CopyReplaceCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(hd24_rust::clipboard_path());
        remove_undo_sidecars(&self.0);
    }
}

#[test]
fn fork_after_undo_hides_replaced_audio_on_other_tracks() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = four_track_ten_second_image("copy_replace_undo_fork");
        let _cleanup = CopyReplaceCleanup(image.path().to_path_buf());
        {
            let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
            hd24_rust::flatten_to_base(&mut stack, image.path()).unwrap();
        }
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let _clipboard =
            ClipboardRestoreGuard::set(gui_clipboard_file("copy_replace_undo_fork", 1), 1);
        copy_two_tracks_replace_other_two(&image, &catalog);

        for track in 2..4 {
            assert_ne!(
                forked_sample_at(&image, track, 144_000),
                0,
                "forked source has no replaced audio on track {track} before undo"
            );
        }

        apply_menu_action(MenuAction::Undo);
        for track in 0..2 {
            assert_ne!(
                forked_sample_at(&image, track, 48_000),
                0,
                "forked source lost original audio on track {track}"
            );
        }
        for track in 2..4 {
            assert_eq!(
                forked_sample_at(&image, track, 144_000),
                0,
                "forked playback source still exposes undone replace on track {track}"
            );
        }
    });
}

#[test]
fn redo_restores_replaced_audio_and_later_edit_discards_the_redo_layer() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = four_track_ten_second_image("copy_replace_redo");
        let _cleanup = CopyReplaceCleanup(image.path().to_path_buf());
        {
            let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
            hd24_rust::flatten_to_base(&mut stack, image.path()).unwrap();
        }
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let _clipboard = ClipboardRestoreGuard::set(gui_clipboard_file("copy_replace_redo", 1), 1);
        copy_two_tracks_replace_other_two(&image, &catalog);

        apply_menu_action(MenuAction::Undo);
        assert_eq!(redo_label().as_deref(), Some("Replace audio"));
        for track in 2..4 {
            assert_eq!(
                forked_sample_at(&image, track, 144_000),
                0,
                "forked source still hears undone replace on track {track}"
            );
        }

        apply_menu_action(MenuAction::Redo);
        assert_eq!(undo_label().as_deref(), Some("Replace audio"));
        for track in 2..4 {
            assert_ne!(
                forked_sample_at(&image, track, 144_000),
                0,
                "redo did not restore replaced audio on track {track}"
            );
        }

        apply_menu_action(MenuAction::Undo);
        let mut state = recorder::state();
        state.clear_track_selection();
        state.toggle_track_selected(2).unwrap();
        state.toggle_track_selected(3).unwrap();
        state.position_wample = 96_000;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);
        assert_eq!(undo_label().as_deref(), Some("Replace audio"));
        assert_eq!(redo_label(), None);
        {
            let guard = undo_state();
            let entry = guard.as_ref().unwrap();
            assert_eq!(entry.stack.layer_count(), 2);
            assert_eq!(entry.stack.undo_labels(), vec!["Replace audio"]);
            assert!(entry.stack.redo_labels().is_empty());
        }
        for track in 2..4 {
            assert_ne!(
                forked_sample_at(&image, track, 144_000),
                0,
                "new edit is not audible on track {track}"
            );
        }

        apply_menu_action(MenuAction::Undo);
        for track in 2..4 {
            assert_eq!(
                forked_sample_at(&image, track, 144_000),
                0,
                "new edit on track {track} could not be undone"
            );
        }
    });
}

#[test]
fn playback_opens_from_the_live_undo_stack() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn open_playback_renderer(");

    assert!(body.contains("fork_undo_stack"));
    assert!(body.contains("PlaybackRenderer::open_with_source"));
}

#[test]
fn reverse_audio_is_audible_and_enables_undo() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("reverse_audio_audible");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let song = &catalog.projects[0].songs[0];
        let length = song.locate_point_wamples[LOCATE_EDIT_OUT];
        let values: Vec<i32> = (0..length).map(|index| index as i32 + 1).collect();
        let (audio, mut source) = hd24_rust::SongAudio::open_for_write(image.path(), 1, 1).unwrap();
        audio
            .write_track_wamples(source.inner_mut(), 0, 0, &values)
            .unwrap();
        drop(source);

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReverseEditRange);
        assert_eq!(undo_label().as_deref(), Some("Reverse audio"));
        let (audio, _source) = hd24_rust::SongAudio::open(image.path(), 1, 1).unwrap();
        let bytes = {
            let mut state = undo_state();
            let stack = &mut state.as_mut().unwrap().stack;
            audio.read_track_wamples(stack, 0, 0, length).unwrap()
        };
        let width = sample_bytes(audio.bits_per_sample()).unwrap();
        let actual: Vec<i32> = bytes
            .chunks_exact(width)
            .map(|chunk| decode_be_sample(chunk, audio.bits_per_sample()).unwrap())
            .collect();
        let mut expected = values.clone();
        expected.reverse();
        assert_eq!(actual, expected, "playback audio was not reversed");

        let menu = app::widget_from_id::<menu::MenuBar>("main_menu_bar").unwrap();
        let undo_texts: Vec<String> = (0..menu.size())
            .filter_map(|index| menu.text(index))
            .filter(|label| label.contains("Undo"))
            .collect();

        let has_undo_label = undo_texts
            .iter()
            .any(|label| label.contains("Undo Reverse audio"));
        assert!(has_undo_label, "Undo label was not updated");
        let item = menu.find_item("&Edit/&Undo Reverse audio").unwrap();
        assert!(item.active(), "Undo Reverse audio menu item is disabled");
    });
}

#[test]
fn undo_and_redo_actions_operate_on_undo_stack() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();

    let undo = function_body(&source, "fn undo_action_ui()");
    assert!(undo.contains(".undo()"));
    assert!(undo.contains(".sync()"));

    let redo = function_body(&source, "fn redo_action_ui()");
    assert!(redo.contains(".redo()"));
    assert!(redo.contains(".sync()"));

    let undo_label = function_body(&source, "fn undo_label()");
    assert!(undo_label.contains("undo_label()"));
    let redo_label = function_body(&source, "fn redo_label()");
    assert!(redo_label.contains("redo_label()"));
}

#[test]
fn smpte_offset_frame_uses_locate_point_zero_wamples() {
    assert_eq!(smpte_offset_frame(48_000, 48_000), 30);
    assert_eq!(smpte_offset_frame(47_999, 48_000), 29);
    assert_eq!(smpte_offset_frame(48_000, 0), 0);
}

#[test]
fn selected_track_indices_follow_recorder_selection() {
    let mut state = hd24_rust::RecorderState::new(MAX_TRACKS, 48_000);
    state.toggle_track_selected(0).unwrap();
    state.toggle_track_selected(2).unwrap();
    let _restore = RecorderRestoreGuard::new(state);

    assert_eq!(selected_track_indices(), vec![0, 2]);
}

#[test]
fn generate_without_selected_tracks_shows_lcd_message() {
    on_gui_thread(|| {
        recorder::apply_state(hd24_rust::RecorderState::new(MAX_TRACKS, 48_000));
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        let _restore = LcdRestoreGuard;

        apply_menu_action(MenuAction::GenerateSmpte);
        assert_eq!(recorder_lcd_text(), "    No Track        Selected    ");

        apply_menu_action(MenuAction::GenerateSilence);
        assert_eq!(recorder_lcd_text(), "    No Track        Selected    ");

        apply_menu_action(MenuAction::ReverseEditRange);
        assert_eq!(recorder_lcd_text(), "    No Track        Selected    ");
    });
}

#[test]
fn load_header_command_overlays_current_drive() {
    on_gui_thread(|| {
        let image = TempPath::new("overlay_base");
        let header = TempPath::new("overlay_file");
        create_smart_hd24_image(
            image.path(),
            &FormatParams {
                total_sectors: MIN_TOTAL_SECTORS,
                volume_name: "Original".to_owned(),
                project_name: "Album".to_owned(),
            },
            false,
        )
        .unwrap();
        hd24_rust::save_header_file(image.path(), header.path(), false).unwrap();
        hd24_rust::format_image(image.path(), "Changed", "Fresh").unwrap();

        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let mut window = build_window(&catalog);
        window.show();
        app::flush();

        apply_command(Command::LoadHeader(header.path().to_path_buf()));

        let overlaid = stored_catalog().unwrap();
        assert_eq!(overlaid.path, *image.path());
        assert_eq!(overlaid.header_path.as_deref(), Some(header.path()));
        assert_eq!(overlaid.volume_name, "Original");
        assert_eq!(
            DriveCatalog::open(image.path(), OpenMode::ReadOnly)
                .unwrap()
                .volume_name,
            "Changed"
        );

        apply_command(Command::DriveSafety(false));
        assert_eq!(
            stored_catalog().unwrap().header_path.as_deref(),
            Some(header.path())
        );
        refresh_catalog(image.path());
    });
}

#[test]
fn sort_project_target_validates_the_selected_project() {
    const ERROR: &str = "Cannot sort project- no project selected.";
    let mut catalog = DriveCatalog::empty();
    assert_eq!(sort_project_target(&catalog, Some(0)), Err(ERROR));

    catalog.path = PathBuf::from("example.h24");
    catalog.projects.push(ProjectCatalog {
        name: "Project".to_owned(),
        songs: Vec::new(),
    });
    assert_eq!(sort_project_target(&catalog, None), Err(ERROR));
    assert_eq!(sort_project_target(&catalog, Some(1)), Err(ERROR));
    assert_eq!(sort_project_target(&catalog, Some(0)), Ok(1));
}

#[test]
fn catalog_option_helpers_map_display_and_export_options() {
    let options = settings::Options {
        filename_format: "<s#>".to_owned(),
        catalog_locpoints: 2,
        catalog_songsize: 3,
        safety_fstmode: 1,
    };

    assert_eq!(
        display_catalog_options(&options),
        CatalogOptions {
            locate_points: 2,
            song_size: 3,
        }
    );
    assert_eq!(
        export_catalog_options(&options),
        CatalogOptions {
            locate_points: 2,
            song_size: 0,
        }
    );
}

#[test]
fn catalog_print_document_matches_cpp_layout() {
    let document = catalog_print_document("     Volume name            : Example\n", "Timestamp");
    assert_eq!(
        document,
        "     Catalog timestamp      : Timestamp\n     Volume name            : Example\n\x0C\n"
    );
}

#[test]
fn catalog_timestamp_formats_utc_with_jiff() {
    let tz = jiff::tz::TimeZone::get("UTC").unwrap();
    let formatted = format_catalog_time_in(1_700_000_000, tz);
    assert_eq!(formatted, "Tue 2023-11-14 22:13:20 UTC");
}

#[cfg(unix)]
fn print_temp_file_count() -> usize {
    std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("_hd24cat-"))
        .count()
}

#[cfg(unix)]
#[test]
fn print_document_with_program_returns_output_and_removes_temp_file() {
    let before = print_temp_file_count();
    let document = "catalog\n\x0C\n";
    let output = print_document_with_program("cat", document).unwrap();
    assert_eq!(output, document);
    assert_eq!(print_temp_file_count(), before);
}

#[cfg(unix)]
#[test]
fn print_document_with_program_reports_spawn_errors_and_cleans_up() {
    let before = print_temp_file_count();
    let error = print_document_with_program("hd24_missing_print_program", "catalog\n").unwrap_err();
    assert!(error.contains("Cannot run print program"));
    assert_eq!(print_temp_file_count(), before);
}

#[test]
fn transfer_detail_commands_update_snapshot_and_ui() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        apply_command(Command::TransferClear);
        apply_command(Command::TransferImage(
            PathBuf::from("/tmp/weekend.h24"),
            "Example".to_owned(),
            "Weekend".to_owned(),
        ));
        apply_command(Command::TransferSong("weekend_v1".to_owned(), 44_100, 16));
        apply_command(Command::TransferCopies(4));
        apply_command(Command::TransferOverwrite(true));
        apply_command(Command::TransferCancel);

        let snapshot = current_snapshot();
        assert_eq!(snapshot.transfer_image, "/tmp/weekend.h24");
        assert_eq!(snapshot.transfer_volume, "Example");
        assert_eq!(snapshot.transfer_project, "Weekend");
        assert_eq!(snapshot.transfer_song, "weekend_v1");
        assert_eq!(snapshot.transfer_rate, 44_100);
        assert_eq!(snapshot.transfer_tracks, 16);
        assert_eq!(snapshot.transfer_copies, 4);
        assert!(snapshot.transfer_overwrite);
        assert!(snapshot.transfer_cancelled);
        assert!(!snapshot.transfer_running);
        assert_eq!(snapshot.transfer_percent, 0);

        apply_command(Command::TransferClear);
        let snapshot = current_snapshot();
        assert_eq!(snapshot.transfer_image, "none");
        assert_eq!(snapshot.transfer_volume, "Drive Name");
        assert_eq!(snapshot.transfer_song, "Song Name");
        assert_eq!(snapshot.transfer_copies, 4);
        assert!(!snapshot.transfer_overwrite);
        assert!(!snapshot.transfer_cancelled);
    });
}

#[test]
fn transfer_run_creates_image_from_track_list() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let directory = TempDir::new("transfer_run");
        let first = directory.path().join("first.wav");
        let second = directory.path().join("second.wav");
        let list = directory.path().join("tracks.txt");
        for (path, base) in [(&first, 10i16), (&second, 50i16)] {
            let mut pcm = Vec::new();
            for offset in [0i16, 20] {
                pcm.extend((base + offset).to_le_bytes());
                pcm.extend((base + offset + 10).to_le_bytes());
            }
            let mut wav = WavWriter::new(File::create(path).unwrap(), 2, 48_000, 16).unwrap();
            wav.write_pcm(&pcm).unwrap();
            wav.finish().unwrap();
        }
        std::fs::write(
            &list,
            format!("{}\n{}\n", first.display(), second.display()),
        )
        .unwrap();
        let image = directory.path().join("weekend.h24");
        let _win = build_window(&DriveCatalog::empty());

        apply_command(Command::TransferClear);
        apply_command(Command::TransferImage(
            image.clone(),
            "Example".to_owned(),
            "Weekend".to_owned(),
        ));
        apply_command(Command::TransferSong("weekend_v1".to_owned(), 48_000, 2));
        apply_command(Command::TransferCopies(2));
        apply_command(Command::TransferList(list));
        let snapshot = current_snapshot();
        assert_eq!(snapshot.transfer_sources, 2);
        let file = app::widget_from_id::<output::Output>("to_hd24_file_01").unwrap();
        assert_eq!(file.value(), first.to_string_lossy());
        let action = app::widget_from_id::<menu::Choice>("to_hd24_action_01").unwrap();
        assert_eq!(action.value(), 2);

        apply_command(Command::TransferRun);
        let status = app::widget_from_id::<output::Output>("status_message").unwrap();
        assert!(status.value().starts_with("Transfer complete: 2 tracks"));
        assert!(
            current_snapshot()
                .status_message
                .starts_with("Transfer complete: 2 tracks")
        );
        let catalog = stored_catalog().expect("transfer should load the new image");
        assert_eq!(catalog.volume_name, "Example");
        assert_eq!(catalog.projects[0].name, "Weekend");
        assert_eq!(catalog.projects[0].songs[0].name, "weekend_v1");
        assert_eq!(catalog.projects[0].songs[0].logical_channels, 2);
        apply_command(Command::TransferClear);
    });
}

#[test]
fn transfer_cancel_button_is_wired_and_hidden_when_idle() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _win = build_window(&DriveCatalog::empty());
        apply_command(Command::TransferClear);

        let mut cancel = app::widget_from_id::<button::Button>("transfer_cancel").unwrap();
        assert!(!cancel.visible());
        cancel.do_callback();
        assert!(current_snapshot().transfer_cancelled);
    });
}

#[test]
fn options_dialog_matches_fluid_layout() {
    on_gui_thread(|| {
        let _app = app::App::default();
        group::Group::set_current(None::<&group::Group>);
        let mut layout = fluid_ui::dialog_options::make_window();
        group::Group::set_current(None::<&group::Group>);
        let current = settings::Options {
            filename_format: "<vol>-<s#>".to_owned(),
            catalog_locpoints: 2,
            catalog_songsize: 3,
            safety_fstmode: 1,
        };
        options_dialog::setup(&mut layout, &current);

        assert_eq!(layout.optionswindow.label(), "Options");
        assert_eq!(layout.optionswindow.x(), 396);
        assert_eq!(layout.optionswindow.y(), 229);
        assert_eq!(layout.optionswindow.w(), 565);
        assert_eq!(layout.optionswindow.h(), 280);
        assert_eq!(layout.cat_locpoints.label(), "Locate points:");
        assert_eq!(layout.cat_songsize.label(), "Song size:");
        assert_eq!(layout.cat_locpoints.value(), 2);
        assert_eq!(layout.cat_songsize.value(), 3);
        assert_eq!(layout.safety_fstmode.value(), 1);
        assert_eq!(layout.filenameformat.value(), "<vol>-<s#>");
        assert_eq!(layout.button_ok.label(), "Apply");
        assert_eq!(layout.button_cancel.label(), "Cancel");
        assert!(app::widget_from_id::<window::Window>("options_window").is_some());
        for id in [
            "options_apply",
            "options_cancel",
            "options_catalog_locpoints",
            "options_catalog_songsize",
            "options_filename_format",
            "options_safety_fstmode",
        ] {
            assert!(
                app::widget_from_id::<input::Input>(id).is_some()
                    || app::widget_from_id::<button::Button>(id).is_some()
                    || app::widget_from_id::<menu::Choice>(id).is_some(),
                "missing options widget {id}"
            );
        }
    });
}

#[test]
fn locate_edit_dialog_matches_cpp_layout() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let dialog = fluid_ui::dialog_setlocate::make_window();
        assert_eq!(dialog.editwindow.label(), "Edit locate point");
        assert_eq!(dialog.editwindow.x(), 160);
        assert_eq!(dialog.editwindow.y(), 247);
        assert_eq!(dialog.editwindow.w(), 385);
        assert_eq!(dialog.editwindow.h(), 100);
        assert_eq!(dialog.button_ok.label(), "OK");
        assert_eq!(dialog.button_cancel.label(), "Cancel");
        assert_eq!(dialog.hr.label(), "New locate point:");
        assert_eq!(dialog.min.label(), ":");
        assert_eq!(dialog.sec.label(), ":");
        assert_eq!(dialog.subsec.label(), ".");
        assert_eq!(dialog.button_mode.label(), "Frames");
        assert_eq!(dialog.locname.label(), "Location Name:");
        assert_eq!(dialog.setasrange.label(), "Set as start of export range");
        assert!(dialog.setasrange.value());
    });
}

#[test]
fn locate_edit_button_tracks_selected_locate_point() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("locate_edit_button");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let edit = app::widget_from_id::<button::Button>("song_edit_locate").unwrap();

        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        assert!(edit.active());

        let mut choice = app::widget_from_id::<menu::Choice>("song_locate_points").unwrap();
        choice.set_value(LOCATE_POINT_COUNT as i32);
        choice.do_callback();
        assert!(!edit.active());
    });
}

#[test]
fn applying_locate_edit_result_updates_song_metadata() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("locate_edit_gui");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let before = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let wamples = before.projects[0].songs[0].locate_point_wamples[LOCATE_LOOP_START]
            + before.projects[0].songs[0].sample_rate * 2;
        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_LOOP_START,
            locate_edit::LocateEditResult {
                wamples,
                name: "CHORUS".to_owned(),
                use_as_range: true,
            },
        );

        let after = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let song = &after.projects[0].songs[0];
        assert_eq!(song.locate_point_wamples[LOCATE_LOOP_START], wamples);
        assert_eq!(song.locate_point_names[LOCATE_LOOP_START], "CHORUS  ");
        assert_ne!(
            song.locate_point_names[LOCATE_LOOP_START],
            before.projects[0].songs[0].locate_point_names[LOCATE_LOOP_START]
        );

        let choice = app::widget_from_id::<menu::Choice>("song_locate_points").unwrap();
        assert_eq!(choice.value(), LOCATE_LOOP_START as i32);
        let points = selected_copy_range_points();
        let expected = points
            .iter()
            .position(|(_, value)| *value == wamples)
            .unwrap() as i32;
        let from = app::widget_from_id::<menu::Choice>("copy_from").unwrap();
        assert_eq!(from.value(), expected);
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn setting_locate_points_preserves_armed_tracks() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("locate_preserves_arms");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        enable_drive_write_mode();
        if !select_first_fixture_song(&catalog) {
            return;
        }
        recorder::set_all_armed(true);
        let expected = recorder::state().armed;
        assert!(recorder::all_channels_armed());
        let assert_armed = |context: &str| {
            assert_eq!(
                recorder::state().armed,
                expected,
                "{context} unarmed tracks"
            );
        };

        apply_menu_action(MenuAction::SetEditStart);
        assert_armed("Set Edit Start menu action");
        apply_menu_action(MenuAction::SetEditEnd);
        assert_armed("Set Edit End menu action");

        let start = menu_shortcut_action(enums::Shortcut::Ctrl | '[').unwrap();
        apply_menu_action(start);
        assert_armed("Set Edit Start keyboard shortcut");
        let end = menu_shortcut_action(enums::Shortcut::Ctrl | ']').unwrap();
        apply_menu_action(end);
        assert_armed("Set Edit End keyboard shortcut");

        for point in [
            RecorderLocatePoint::LoopStart,
            RecorderLocatePoint::LoopEnd,
            RecorderLocatePoint::PunchIn,
            RecorderLocatePoint::PunchOut,
        ] {
            apply_command(Command::Recorder(RecorderCommand::SetLocate(
                super::control::SetLocateAction::Hold,
            )));
            recorder::seek(4_800);
            apply_command(Command::Recorder(RecorderCommand::Locate(point)));
            assert_armed("recorder locate point");
        }

        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_IN,
            locate_edit::LocateEditResult {
                wamples: 4_800,
                name: "IN".to_owned(),
                use_as_range: false,
            },
        );
        assert_armed("Edit In locate dialog");
        apply_locate_edit_result(
            &catalog,
            0,
            1,
            LOCATE_EDIT_OUT,
            locate_edit::LocateEditResult {
                wamples: 9_600,
                name: "OUT".to_owned(),
                use_as_range: false,
            },
        );
        assert_armed("Edit Out locate dialog");
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn track_slip_edit_dialog_matches_fluid_controls() {
    on_gui_thread(|| {
        let _app = app::App::default();
        group::Group::set_current(None::<&group::Group>);
        let mut dialog = fluid_ui::dialog_trackslip::make_window();
        group::Group::set_current(None::<&group::Group>);
        track_slip_edit::setup(&mut dialog, 3, 480, 48_000);

        assert_eq!(dialog.track_label.label(), "Track 03");
        assert_eq!(dialog.value.value(), "480");
        assert_eq!(dialog.button_mode.label(), "Samples");
        assert_eq!(dialog.button_ok.label(), "OK");
        assert_eq!(dialog.button_cancel.label(), "Cancel");
        dialog.button_mode.do_callback();
        assert_eq!(dialog.button_mode.label(), "msec");
        assert_eq!(dialog.value.value(), "10.0");
    });
}

#[test]
fn track_slip_choice_lists_logical_tracks() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("track_slip_choice");
        let mut catalog = DriveCatalog::empty();
        catalog.path = image.path().to_path_buf();
        catalog.projects.push(ProjectCatalog {
            name: "Project".to_owned(),
            songs: vec![song("Slips")],
        });
        let _window = build_window(&catalog);
        apply_command(Command::SelectSong(1));

        let choice = app::widget_from_id::<menu::Choice>("song_track_slip").unwrap();
        assert!(choice.active());
        assert_eq!(choice.size(), 3);
        assert_eq!(
            choice.text(0).as_deref(),
            Some(track_slip_edit::label(1, 0, 48_000).as_str())
        );
        assert_eq!(
            choice.text(1).as_deref(),
            Some(track_slip_edit::label(2, 0, 48_000).as_str())
        );
    });
}

#[test]
fn track_slip_socket_command_updates_metadata_and_widgets() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("track_slip_gui");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        apply_command(parse_command("track-slip 2 480").unwrap());

        let after = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(after.projects[0].songs[0].track_slips[1], 480);
        let choice = app::widget_from_id::<menu::Choice>("song_track_slip").unwrap();
        assert_eq!(
            choice.text(1).as_deref(),
            Some(track_slip_edit::label(2, 480, after.projects[0].songs[0].sample_rate).as_str())
        );
        assert_eq!(choice.value(), 1);
        let snapshot = current_snapshot().text();
        assert!(
            snapshot.contains("track_slips=0,480"),
            "snapshot was: {snapshot}"
        );
        apply_command(Command::DriveSafety(false));
    });
}

fn stored_slip(image: &TempPath, track: usize) -> i32 {
    let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
    catalog.projects[0].songs[0].track_slips[track - 1]
}

#[test]
fn track_slip_row_spacing_matches_song_name_spacing() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let song_name = app::widget_from_id::<menu::Choice>("song_name").unwrap();
        let tracks = app::widget_from_id::<output::Output>("song_tracks").unwrap();
        let go = app::widget_from_id::<button::Button>("song_go_locate").unwrap();
        let slip = app::widget_from_id::<menu::Choice>("song_track_slip").unwrap();
        let edit = app::widget_from_id::<button::Button>("song_edit_track_slip").unwrap();
        let song_gap = tracks.y() - (song_name.y() + song_name.h());
        let slip_gap = slip.y() - (go.y() + go.h());

        assert_eq!(slip_gap, song_gap);
        assert_eq!(edit.y(), slip.y());
        assert_eq!(edit.h(), slip.h());

        let minus = app::widget_from_id::<button::Button>("song_track_slip_minus").unwrap();
        let reset = app::widget_from_id::<button::Button>("song_track_slip_reset").unwrap();
        let plus = app::widget_from_id::<button::Button>("song_track_slip_plus").unwrap();
        assert_eq!(minus.y(), slip.y());
        assert_eq!(reset.y(), slip.y());
        assert_eq!(plus.y(), slip.y());
        assert!(minus.x() >= edit.x() + edit.w());
        assert!(reset.x() >= minus.x() + minus.w());
        assert!(plus.x() >= reset.x() + reset.w());
    });
}

#[test]
fn track_slip_edit_keeps_playback_and_cursor() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("track_slip_live_playback");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut renderer = PlaybackRenderer::open(image.path(), 1, 1).unwrap();
        let mut state = renderer.recorder();
        state.set_song_length(48_000 * 10);
        state.position_wample = 1234;
        state.play();
        renderer.set_recorder_state(state);
        let renderer = Arc::new(Mutex::new(renderer));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend: Box<dyn AudioBackend> =
            Box::new(hd24_rust::audio_backend::NullAudioBackend::new());
        backend.start(48_000, source).unwrap();
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer,
            name: "null",
            kind: AudioBackendKind::Null,
        });

        apply_command(parse_command("track-slip 2 480").unwrap());

        {
            let sessions = playback_sessions();
            let session = sessions.as_ref().unwrap();
            assert!(session.backend.is_running());
            let renderer = renderer_lock(session).unwrap();
            let state = renderer.recorder();
            assert_eq!(state.transport, TransportState::Playing);
            assert_eq!(state.position_wample, 1234);
        }
        let during = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(during.projects[0].songs[0].track_slips[1], 0);
        let snapshot = current_snapshot().text();
        assert!(
            snapshot.contains("track_slips=0,480"),
            "snapshot was: {snapshot}"
        );

        apply_command(Command::Recorder(RecorderCommand::Stop));

        let after = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        assert_eq!(after.projects[0].songs[0].track_slips[1], 480);
        *playback_sessions() = None;
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn track_slip_step_buttons_adjust_by_quarter_millisecond_and_clamp() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("track_slip_step_buttons");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let mut minus = app::widget_from_id::<button::Button>("song_track_slip_minus").unwrap();
        let mut reset = app::widget_from_id::<button::Button>("song_track_slip_reset").unwrap();
        let mut plus = app::widget_from_id::<button::Button>("song_track_slip_plus").unwrap();
        assert!(minus.active());
        assert!(reset.active());
        assert!(plus.active());
        let rate = catalog.projects[0].songs[0].effective_rate();
        let step = (hd24_rust::track_slip_rate(rate) / 4000) as i32;
        let limit = hd24_rust::track_slip_limit(rate);

        plus.handle_event(enums::Event::Push);
        plus.handle_event(enums::Event::Released);
        assert_eq!(stored_slip(&image, 1), step);

        minus.handle_event(enums::Event::Push);
        minus.handle_event(enums::Event::Released);
        assert_eq!(stored_slip(&image, 1), 0);

        apply_command(parse_command(&format!("track-slip 1 {}", limit + step)).unwrap());
        plus.handle_event(enums::Event::Push);
        plus.handle_event(enums::Event::Released);
        assert_eq!(stored_slip(&image, 1), limit);

        apply_command(parse_command(&format!("track-slip 1 {}", -limit - step)).unwrap());
        minus.handle_event(enums::Event::Push);
        minus.handle_event(enums::Event::Released);
        assert_eq!(stored_slip(&image, 1), -limit);

        reset.do_callback();
        assert_eq!(stored_slip(&image, 1), 0);
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn track_slip_hold_repeats_every_fifth_second() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("track_slip_step_hold");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let mut window = build_window(&catalog);
        window.show();
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let rate = catalog.projects[0].songs[0].effective_rate();
        let step = (hd24_rust::track_slip_rate(rate) / 4000) as i32;
        let mut plus = app::widget_from_id::<button::Button>("song_track_slip_plus").unwrap();

        assert!(plus.handle_event(enums::Event::Push));
        let initial = stored_slip(&image, 1);
        for _ in 0..50 {
            app::wait();
            if stored_slip(&image, 1) != initial {
                break;
            }
        }
        assert!(plus.handle_event(enums::Event::Released));

        assert_eq!(stored_slip(&image, 1), step * 2);
        apply_command(Command::DriveSafety(false));
    });
}

/// Builds a playback session that is only good for exercising UI <-> renderer
/// state synchronisation. It is **not** suitable for capture/recording tests:
///
/// - `PlaybackRenderer::new` installs `SilentCaptureSink`, so captured samples
///   are discarded and `take_capture_sink_error` always returns `None`.
/// - The null backend never spawns a render thread (`start` only stores the
///   source), so `render_capture` is never called and the capture-flush /
///   disk-write path never runs.
///
/// A test that only drives this session and asserts `transport == Playing`
/// passes even when recording is completely broken. Recording tests must use a
/// real image (`writable_recording_catalog`), start playback through
/// `Command::Recorder(RecorderCommand::Play)` and advance the renderer with
/// `drive_playback_render` so the real capture path runs.
fn install_input_test_playback(auto_input: bool, all_input: bool) -> Arc<Mutex<PlaybackRenderer>> {
    let tracks = 2;
    let mut state = hd24_rust::RecorderState::new(tracks, 48_000);
    state.set_song_length(48_000);
    state.set_auto_input(auto_input);
    state.set_all_input(all_input);
    state.play();
    let renderer = Arc::new(Mutex::new(PlaybackRenderer::new(
        Box::new(LoudWampleSource { tracks }),
        state,
        hd24_rust::MixerState::new(tracks, 48_000),
    )));
    let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
    let mut backend = audio_backend();
    assert!(backend.start(48_000, source).is_ok());
    *playback_sessions() = Some(PlaybackSession {
        backend,
        renderer: renderer.clone(),
        name: "null",
        kind: AudioBackendKind::Null,
    });
    renderer
}

fn stop_input_test_playback(renderer: &Arc<Mutex<PlaybackRenderer>>) {
    let mut renderer = renderer.lock().unwrap();
    let mut state = renderer.recorder();
    state.stop();
    renderer.set_recorder_state(state);
    drop(renderer);
    let _ = playback_stop();
    sync_playback_position();
}

/// Advances a real playback session by rendering `frames` of input.
///
/// The null backend used by the tests has no audio thread, so without calling
/// this the renderer, capture flush and disk writer never run.
fn drive_playback_render(frames: usize) {
    let sessions = playback_sessions();
    let Some(session) = sessions.as_ref() else {
        panic!("playback session was not started");
    };
    let Ok(mut renderer) = session.renderer.lock() else {
        return;
    };
    let chunk_frames = frames.clamp(1, 128);
    let mut remaining = frames;
    while remaining > 0 {
        let count = remaining.min(chunk_frames);
        let input = hd24_rust::CaptureFrames::stereo(vec![0.5; count], vec![0.5; count]);
        let mut output = vec![0.0; count * 2];
        if renderer.render_capture(count, &mut output, &input) == 0 {
            break;
        }
        remaining -= count;
    }
    renderer.drain_capture();
}

#[test]
fn all_input_stays_set_across_playback_timer_sync() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::Recorder));
        let renderer = install_input_test_playback(false, false);
        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        let mut all_input =
            app::widget_from_id::<button::Button>("recorder_visual_all_input").unwrap();
        all_input.set_value(true);
        all_input.do_callback();
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().all_input);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_all_input"),
            Some(true)
        );
        assert!(current_snapshot().all_input);
        assert!(renderer.lock().unwrap().recorder().all_input);
        assert!(renderer_state_from_ui(&renderer.lock().unwrap()).all_input);

        sync_playback_position();

        assert!(recorder::state().all_input);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_all_input"),
            Some(true)
        );
        assert!(current_snapshot().all_input);
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn auto_input_stays_set_across_playback_timer_sync() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::Recorder));
        let renderer = install_input_test_playback(false, false);
        apply_command(Command::Recorder(RecorderCommand::AutoInput(true)));
        assert!(recorder::state().auto_input);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_auto_input"),
            Some(true)
        );
        assert!(current_snapshot().auto_input);
        assert!(renderer.lock().unwrap().recorder().auto_input);
        assert!(renderer_state_from_ui(&renderer.lock().unwrap()).auto_input);

        sync_playback_position();

        assert!(recorder::state().auto_input);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_auto_input"),
            Some(true)
        );
        assert!(current_snapshot().auto_input);
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn recorder_arm_stays_set_across_playback_timer_sync() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectTab(Tab::Recorder));
        apply_command(Command::Recorder(RecorderCommand::Play));
        apply_command(Command::Recorder(RecorderCommand::Arm(1, true)));

        sync_playback_position();

        assert!(recorder::state().armed[0]);
        let widget = app::widget_from_id::<button::CheckButton>("recorder_arm_01").unwrap();
        assert!(widget.value());
        apply_command(Command::Recorder(RecorderCommand::Stop));
    });
}

fn writable_recording_catalog(prefix: &str) -> (TempPath, DriveCatalog) {
    let temp = TempPath::new(prefix);
    let params = FormatParams::new(MIN_TOTAL_SECTORS + 50_000_000);
    create_smart_hd24_image(temp.path(), &params, false).unwrap();
    create_song(temp.path(), 1, "Take", 48_000, 8).unwrap();
    hd24_rust::set_song_length(temp.path(), 1, 1, 96_000, false).unwrap();
    let catalog = DriveCatalog::open(temp.path(), OpenMode::ReadWrite).unwrap();
    (temp, catalog)
}

fn configure_stop_state() {
    recorder::seek(1_234);
    recorder::set_arm(0, true).unwrap();
    recorder::set_arm(2, true).unwrap();
    recorder::set_routing(hd24_rust::InputRoutingPreset::MixToMono);
    let mut state = recorder::state();
    state
        .set_track_input(3, hd24_rust::TrackInputSource::JackPort(5))
        .unwrap();
    recorder::apply_state(state);
}

fn assert_stop_state() {
    let state = recorder::state();
    assert_eq!(state.position_wample, 1_234, "playhead was reset");
    assert!(state.armed[0], "track 1 lost its arm");
    assert!(!state.armed[1], "track 2 gained an arm");
    assert!(state.armed[2], "track 3 lost its arm");
    assert_eq!(
        state.input_routing,
        hd24_rust::InputRoutingPreset::MixToMono,
        "input mapping was reset"
    );
    assert_eq!(
        state.input_source_for_track(3),
        hd24_rust::TrackInputSource::JackPort(5),
        "per-track input mapping was reset"
    );
}

#[test]
fn stop_preserves_playhead_arms_and_input_mapping() {
    on_gui_thread(|| {
        let _restore = RecorderRestoreGuard::new(hd24_rust::RecorderState::new(MAX_TRACKS, 48_000));
        let (_temp, catalog) = writable_recording_catalog("stop_preserves_state");
        let _app = app::App::default();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        configure_stop_state();

        apply_command(Command::Recorder(RecorderCommand::Play));
        apply_command(Command::Recorder(RecorderCommand::Stop));

        assert_stop_state();
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn stop_after_recording_preserves_playhead_arms_and_input_mapping() {
    on_gui_thread(|| {
        let _restore = RecorderRestoreGuard::new(hd24_rust::RecorderState::new(MAX_TRACKS, 48_000));
        let (temp, catalog) = writable_recording_catalog("stop_after_recording");
        let _app = app::App::default();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        configure_stop_state();

        apply_command(Command::Recorder(RecorderCommand::Play));

        let (preview, _) = hd24_rust::SongAudio::open(temp.path(), 1, 1).unwrap();
        let wamples_per_block = preview
            .song()
            .wamples_per_block(preview.superblock().audio_block_sectors)
            .unwrap();
        {
            let slot = recording_capture_slot().clone();
            let mut slot = recording_capture_lock(&slot);
            let capture = slot.as_mut().expect("recording capture was not opened");
            for wample in 0..wamples_per_block {
                capture.write(wample, 0, 1_111_111);
            }
            capture.flush();
        }
        {
            let mut sessions = playback_sessions();
            let session = sessions.as_mut().expect("playback session was not started");
            let mut renderer = renderer_lock(session).unwrap();
            let mut state = renderer.recorder();
            state.position_wample = wamples_per_block;
            renderer.set_recorder_state(state);
        }

        apply_command(Command::Recorder(RecorderCommand::Stop));

        assert_stop_state();
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn widget_pdial_push_does_not_change_value() {
    on_gui_thread(|| {
        let mut dial = valuator::Dial::new(0, 0, 30, 30, None);
        dial.set_range(-20.0, 20.0);
        dial.set_value(5.0);
        fluid_setup::configure_pdial(&mut dial);
        let consumed = dial.handle_event(enums::Event::Push);
        assert!(consumed);
        assert_eq!(dial.value(), 5.0);
    });
}

#[test]
fn widget_pdial_drag_value_uses_anchor_without_push_jump() {
    let unchanged = fluid_setup::widget_pdial_drag_value(42.0, 290, 290, -127.0, 127.0, false);
    let coarse = fluid_setup::widget_pdial_drag_value(0.0, 290, 280, -127.0, 127.0, false);
    let fine = fluid_setup::widget_pdial_drag_value(0.0, 290, 280, -127.0, 127.0, true);
    assert_eq!(unchanged, 42.0);
    assert!((coarse - 12.7).abs() < 0.0001, "coarse={coarse}");
    assert!((fine - 1.27).abs() < 0.0001, "fine={fine}");
    let high = fluid_setup::widget_pdial_drag_value(100.0, 290, 240, -127.0, 127.0, false);
    let low = fluid_setup::widget_pdial_drag_value(-100.0, 290, 340, -127.0, 127.0, false);
    assert_eq!(high, 127.0);
    assert_eq!(low, -127.0);
}

#[test]
fn widget_pdial_colors_follow_cpp_palette() {
    assert_eq!(
        fluid_setup::pdial_color(190, 190, 200, true),
        enums::Color::from_rgb(190, 190, 200)
    );
    assert_eq!(
        fluid_setup::pdial_color(0, 100, 200, false),
        enums::Color::from_rgb(107, 173, 173)
    );
    assert_eq!(
        fluid_setup::pdial_gradient_color(0, 30, true),
        enums::Color::from_rgb(230, 230, 240)
    );
    assert_eq!(
        fluid_setup::pdial_gradient_color(15, 30, true),
        enums::Color::from_rgb(207, 207, 215)
    );
    assert_eq!(
        fluid_setup::pdial_gradient_color(30, 30, true),
        enums::Color::from_rgb(140, 140, 140)
    );
}

#[test]
fn widget_pdial_value_fraction_handles_bounds_and_flat_range() {
    assert_eq!(fluid_setup::pdial_value_fraction(0.0, -20.0, 20.0), 0.5);
    assert_eq!(fluid_setup::pdial_value_fraction(30.0, -20.0, 20.0), 1.0);
    assert_eq!(fluid_setup::pdial_value_fraction(-30.0, -20.0, 20.0), 0.0);
    assert_eq!(fluid_setup::pdial_value_fraction(0.0, 5.0, 5.0), 0.0);
}

#[test]
fn widget_pdial_angles_match_cpp() {
    assert!((fluid_setup::pdial_scale_angle(0, 0.0) + 45.0).abs() < 0.0001);
    assert!((fluid_setup::pdial_scale_angle(11, 0.0) + 375.0).abs() < 0.0001);
    assert!((fluid_setup::pdial_scale_angle(0, 1.0) + 315.0).abs() < 0.0001);
    assert!((fluid_setup::pdial_needle_angle(0.0) + 45.0).abs() < 0.0001);
    assert!((fluid_setup::pdial_needle_angle(1.0) + 315.0).abs() < 0.0001);
    assert_eq!(fluid_setup::pdial_endpoint(0, 0, 30, 45.0), (25, 25));
    assert_eq!(fluid_setup::pdial_endpoint(0, 0, 30, 315.0), (4, 25));
}

#[test]
fn widget_pdial_custom_draw_renders() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut win = window::Window::default().with_size(100, 100);
        let mut dial = valuator::Dial::new(10, 10, 30, 30, None);
        dial.set_range(-20.0, 20.0);
        dial.set_value(0.0);
        fluid_setup::configure_pdial(&mut dial);
        win.end();
        win.show();
        app::flush();
        dial.redraw();
        app::flush();
    });
}

#[test]
fn selection_callbacks_persist_last_project_and_song_in_write_mode() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = TempPath::new("selection_persist");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        create_project(image.path(), "Second").unwrap();
        create_song(image.path(), 1, "First Song", 48_000, 2).unwrap();
        create_song(image.path(), 2, "Second Song", 48_000, 2).unwrap();
        hd24_rust::set_last_project(image.path(), 1).unwrap();
        hd24_rust::set_last_song(image.path(), 1, 1).unwrap();

        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadWrite).unwrap();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        update_widgets(&catalog);
        enable_drive_write_mode();

        let mut project_choice = app::widget_from_id::<menu::Choice>("project_name").unwrap();
        project_choice.set_value(1);
        project_choice.do_callback();
        let mut song_choice = app::widget_from_id::<menu::Choice>("song_name").unwrap();
        song_choice.set_value(1);
        song_choice.do_callback();

        assert_eq!(
            hd24_rust::last_project_index(image.path()).unwrap(),
            Some(1)
        );
        assert_eq!(
            hd24_rust::last_song_index(image.path(), 2).unwrap(),
            Some(1)
        );
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn selection_commands_ignore_last_metadata_in_read_only_mode() {
    on_gui_thread(|| {
        let _app = app::App::default();
        apply_command(Command::DriveSafety(false));
        let image = TempPath::new("selection_read_only");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        create_project(image.path(), "Second").unwrap();
        create_song(image.path(), 1, "First Song", 48_000, 2).unwrap();
        create_song(image.path(), 2, "Second Song", 48_000, 2).unwrap();
        hd24_rust::set_last_project(image.path(), 2).unwrap();
        hd24_rust::set_last_song(image.path(), 2, 1).unwrap();

        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        update_widgets(&catalog);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        assert_eq!(
            hd24_rust::last_project_index(image.path()).unwrap(),
            Some(1)
        );
        assert_eq!(
            hd24_rust::last_song_index(image.path(), 2).unwrap(),
            Some(1)
        );
    });
}

#[test]
fn catalog_open_restores_last_project_and_song_selection() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = TempPath::new("selection_restore");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        create_project(image.path(), "Second").unwrap();
        create_song(image.path(), 1, "First Song", 48_000, 2).unwrap();
        create_song(image.path(), 2, "Second Song", 48_000, 2).unwrap();
        hd24_rust::set_last_project(image.path(), 2).unwrap();
        hd24_rust::set_last_song(image.path(), 2, 1).unwrap();

        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        update_widgets(&catalog);

        assert_eq!(choice_value("project_name"), 1);
        assert_eq!(choice_value("song_name"), 1);
    });
}

#[cfg(jack)]
mod jack_preparation {
    use super::*;

    struct SilentSource;

    impl AudioSource for SilentSource {
        fn render(&mut self, frames: usize, output: &mut [f32]) -> usize {
            output.fill(0.0);
            frames
        }
    }

    struct RecordingBackend {
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl AudioBackend for RecordingBackend {
        fn name(&self) -> &'static str {
            "recording"
        }

        fn start(
            &mut self,
            _sample_rate: u32,
            _source: Arc<Mutex<dyn AudioSource>>,
        ) -> Result<(), AudioBackendError> {
            self.calls.lock().unwrap().push("start".to_owned());
            Ok(())
        }

        fn stop(&mut self) -> Result<(), AudioBackendError> {
            self.calls.lock().unwrap().push("stop".to_owned());
            Ok(())
        }

        fn is_running(&self) -> bool {
            true
        }

        fn set_transport(&mut self, playing: bool) -> Result<(), AudioBackendError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("transport:{playing}"));
            Ok(())
        }

        fn locate(&mut self, frame: u32) -> Result<(), AudioBackendError> {
            self.calls.lock().unwrap().push(format!("locate:{frame}"));
            Ok(())
        }
    }

    #[test]
    fn jack_playback_preparation_starts_transport_at_song_position() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let source: Arc<Mutex<dyn AudioSource>> = Arc::new(Mutex::new(SilentSource));
        let started =
            prepare_playback_backend(&[AudioBackendKind::Jack], 48_000, 4_321, source, |_kind| {
                Box::new(RecordingBackend { calls: log.clone() })
            })
            .unwrap();

        assert_eq!(started.kind, AudioBackendKind::Jack);
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["start", "locate:4321", "transport:true"]
        );
    }
}

#[test]
fn import_warning_confirmation_requires_ok() {
    assert!(confirm_import_warning(Some(0)));
    assert!(!confirm_import_warning(Some(1)));
    assert!(!confirm_import_warning(None));
}

#[test]
fn import_warning_dialog_text_explains_cause_and_outcome() {
    let warning = ImportWarning {
        title: "Source bit depth differs",
        message: "Source is 16-bit; HD24 audio is 24-bit.".to_owned(),
        cause: "Preferred input is 24-bit audio at the song rate.".to_owned(),
        consequence: "OK shifts samples up 8 bits.".to_owned(),
        source: PathBuf::new(),
    };

    let text = warning.dialog_text();

    assert!(text.contains("Source is 16-bit"));
    assert!(text.contains("Cause: Preferred input"));
    assert!(text.contains("OK shifts samples up 8 bits"));
}

#[test]
fn scripted_transfer_reports_warnings_without_prompting() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let directory = TempDir::new("transfer_warnings");
        let source = directory.path().join("track.wav");
        let list = directory.path().join("tracks.txt");
        let image = directory.path().join("warn.h24");
        let mut pcm = Vec::new();
        pcm.extend(10i16.to_le_bytes());
        let mut wav = WavWriter::new(File::create(&source).unwrap(), 1, 44_100, 16).unwrap();
        wav.write_pcm(&pcm).unwrap();
        wav.finish().unwrap();
        std::fs::write(&list, format!("{}\n", source.display())).unwrap();
        let _win = build_window(&DriveCatalog::empty());

        apply_command(Command::TransferClear);
        apply_command(Command::TransferImage(
            image.clone(),
            "Example".to_owned(),
            "Warnings".to_owned(),
        ));
        apply_command(Command::TransferSong("take_one".to_owned(), 48_000, 1));
        apply_command(Command::TransferCopies(1));
        apply_command(Command::TransferList(list));
        apply_command(Command::TransferRun);

        let status = app::widget_from_id::<output::Output>("status_message").unwrap();
        assert!(status.value().starts_with("Transfer complete: 1 tracks"));
        assert!(status.value().contains("warnings: 2"));
    });
}

struct FixedRateBackend {
    rate: Option<u32>,
}

impl AudioBackend for FixedRateBackend {
    fn name(&self) -> &'static str {
        "fixed"
    }

    fn start(
        &mut self,
        _sample_rate: u32,
        _source: Arc<Mutex<dyn AudioSource>>,
    ) -> Result<(), AudioBackendError> {
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioBackendError> {
        Ok(())
    }

    fn is_running(&self) -> bool {
        true
    }

    fn sample_rate(&self) -> Option<u32> {
        self.rate
    }
}

#[test]
fn backend_rate_mismatch_is_surfaced() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Rate", 48_000, 96_000, 1, 2, false);
        let renderer = install_input_test_playback(false, false);
        {
            let mut sessions = playback_sessions();
            let session = sessions.as_mut().unwrap();
            session.backend = Box::new(FixedRateBackend { rate: Some(44_100) });
        }

        if let Some(session) = playback_sessions().as_ref() {
            apply_playback_backend_rate(session);
        }
        update_snapshot();

        assert_eq!(renderer.lock().unwrap().recorder().jack_rate, Some(44_100));
        assert!(current_snapshot().rate_mismatch);
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn playback_start_state_includes_recording_controls() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let tracks = 2;
        let mut renderer_state = hd24_rust::RecorderState::new(tracks, 48_000);
        renderer_state.set_song_length(96_000);
        let renderer = PlaybackRenderer::new(
            Box::new(LoudWampleSource { tracks }),
            renderer_state,
            hd24_rust::MixerState::new(tracks, 48_000),
        );
        let mut ui = hd24_rust::RecorderState::new(tracks, 48_000);
        ui.set_song_length(96_000);
        ui.set_auto_rec(true);
        ui.set_all_input(true);
        ui.set_rehearsal(true);
        ui.set_punch_enabled(true);
        ui.set_punch_in(1_000);
        assert!(ui.set_punch_out(2_000));
        ui.set_routing(hd24_rust::InputRoutingPreset::RightOddLeftEven);
        ui.set_jack_rate(Some(44_100));
        ui.set_write_protected(true);
        ui.set_arm(0, true).unwrap();
        ui.seek(5_000);
        let _restore = RecorderRestoreGuard::new(ui);

        let built = renderer_state_from_ui(&renderer);

        assert_eq!(built.position_wample, 5_000);
        assert!(built.auto_rec);
        assert!(built.all_input);
        assert!(built.rehearsal);
        assert!(built.punch_enabled);
        assert_eq!(built.punch_in_wample, 1_000);
        assert_eq!(built.punch_out_wample, 2_000);
        assert_eq!(
            built.input_routing,
            hd24_rust::InputRoutingPreset::RightOddLeftEven
        );
        assert_eq!(built.jack_rate, Some(44_100));
        assert!(built.rate_mismatch());
        assert!(built.write_protected);
        assert!(built.armed[0]);
    });
}

#[test]
fn recorder_sync_keeps_renderer_playhead() {
    on_gui_thread(|| {
        let renderer = install_input_test_playback(false, false);
        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.seek(1_234);
            renderer.set_recorder_state(state);
        }
        let mut ui = recorder::state();
        ui.position_wample = 0;
        ui.auto_rec = true;
        recorder::apply_state(ui);

        playback_sync_recorder();

        let state = renderer.lock().unwrap().recorder();
        assert_eq!(state.position_wample, 1_234);
        assert!(state.auto_rec);
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn rec_visual_syncs_from_recorder_state() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::DriveSafety(true));
        recorder::set_song("Three", 48_000, 96_000, 1, 2, false);

        apply_command(Command::Recorder(RecorderCommand::Record(true)));
        assert!(recorder::state().record_ready);
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_rec"),
            Some(false),
            "armed but not recording must leave the LED off"
        );

        apply_command(Command::Recorder(RecorderCommand::Stop));
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_rec"),
            Some(false)
        );
    });
}

#[test]
fn punch_points_load_with_song_metadata() {
    on_gui_thread(|| {
        let _app = app::App::default();
        recorder::set_song("Reset", 48_000, 10_000, 1, 2, false);
        let mut points = vec![0; LOCATE_POINT_COUNT];
        points[LOCATE_PUNCH_IN] = 1_000;
        points[LOCATE_PUNCH_OUT] = 2_000;

        recorder::set_song_with_locate_points("Punch", 48_000, 10_000, 1, 2, false, &points);

        let state = recorder::state();
        assert_eq!(state.punch_in_wample, 1_000);
        assert_eq!(state.punch_out_wample, 2_000);
    });
}

#[test]
fn zero_punch_points_load_as_an_empty_window() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let mut points = vec![0; LOCATE_POINT_COUNT];
        points[LOCATE_LOOP_END] = 10_000;

        recorder::set_song_with_locate_points("Empty", 48_000, 10_000, 1, 2, false, &points);

        let state = recorder::state();
        assert_eq!(state.punch_in_wample, 0);
        assert_eq!(state.punch_out_wample, 0);
    });
}

#[test]
fn auto_rec_reaching_punch_in_with_play_only_does_not_start_capture() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let (_temp, catalog) = writable_recording_catalog("auto_rec_play_only");
        let _app = app::App::default();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        recorder::set_arm(0, true).unwrap();
        apply_command(Command::Recorder(RecorderCommand::Stop));
        apply_command(Command::Recorder(RecorderCommand::AutoRec(true)));
        recorder::set_punch_in(1);
        recorder::seek(0);

        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        recorder::play_button_press();
        assert_eq!(
            receiver.recv(),
            Some(Command::Recorder(RecorderCommand::Play)),
            "PLAY alone must start the transport"
        );
        assert!(
            receiver.recv().is_none(),
            "PLAY alone must not emit a record command"
        );

        apply_command(Command::Recorder(RecorderCommand::Play));
        assert_eq!(recorder::state().transport, TransportState::Playing);
        assert!(!recorder::state().record_ready);
        assert!(!recorder::state().recording);

        drive_playback_render(10);
        sync_playback_position();

        let state = recorder::state();
        assert!(
            state.position_wample >= 1,
            "transport must reach the punch-in point"
        );
        assert!(!state.record_ready, "REC must not self-enable");
        assert!(
            !state.recording,
            "auto rec must not capture without a REC+PLAY pair"
        );
        assert!(!fluid_setup::visual_button_value("recorder_visual_rec").unwrap_or(false));

        apply_command(Command::Recorder(RecorderCommand::Stop));
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn auto_rec_capture_lights_led_without_pressing_the_rec_button() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let mut state = recorder::state();
        state.transport = TransportState::Playing;
        state.auto_rec = true;
        state.record_ready = true;
        state.recording = true;
        recorder::apply_state(state);

        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_rec"),
            Some(false),
            "auto rec must leave the REC button in the up position"
        );
        assert_state_gif("recorder_visual_rec", "button_rec_up_on.gif");
        recorder::set_held_button(recorder::HeldButton::None);
    });
}

fn auto_rec_visual_state(
    record_ready: bool,
    recording: bool,
    position_wample: u32,
) -> hd24_rust::RecorderState {
    let mut state = recorder::state();
    state.transport = TransportState::Playing;
    state.auto_rec = true;
    state.record_ready = record_ready;
    state.recording = recording;
    state.position_wample = position_wample;
    state.punch_in_wample = 1_000;
    state.punch_out_wample = 2_000;
    for armed in state.armed.iter_mut().take(2) {
        *armed = true;
    }
    recorder::set_held_button(recorder::HeldButton::None);
    state
}

#[test]
fn auto_rec_record_led_flashes_while_waiting_for_punch_in() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let state = auto_rec_visual_state(true, false, 500);

        fluid_setup::set_recorder_blink_counter_for_test(7);
        recorder::apply_state(state.clone());
        assert_state_gif("recorder_visual_rec", "button_rec_up_on.gif");
        assert_eq!(
            fluid_setup::visual_button_value("recorder_visual_rec"),
            Some(false),
            "auto rec must never press the REC button down"
        );
        assert!(
            fluid_setup::led_visible("recorder_visual_recled_01"),
            "armed track REC LED must be lit on the blink-on phase"
        );
        assert_state_gif("recorder_visual_play", "button_play_dn.gif");

        fluid_setup::set_recorder_blink_counter_for_test(0);
        recorder::apply_state(state);
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");
        assert!(
            !fluid_setup::led_visible("recorder_visual_recled_01"),
            "armed track REC LED must be off on the blink-off phase"
        );
        assert_state_gif("recorder_visual_play", "button_play_dn.gif");
    });
}

#[test]
fn auto_rec_record_and_track_leds_remain_lit_during_capture() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let state = auto_rec_visual_state(true, true, 1_500);

        for blink_counter in [0, 7] {
            fluid_setup::set_recorder_blink_counter_for_test(blink_counter);
            recorder::apply_state(state.clone());
            assert_state_gif("recorder_visual_rec", "button_rec_up_on.gif");
            assert_eq!(
                fluid_setup::visual_button_value("recorder_visual_rec"),
                Some(false),
                "auto rec must never press the REC button down"
            );
            assert!(
                fluid_setup::led_visible("recorder_visual_recled_01"),
                "track REC LED must stay lit while capturing"
            );
            assert_state_gif("recorder_visual_play", "button_play_dn.gif");
        }
    });
}

#[test]
fn auto_rec_punch_out_returns_to_play_with_record_led_off() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let state = auto_rec_visual_state(false, false, 2_000);

        fluid_setup::set_recorder_blink_counter_for_test(7);
        recorder::apply_state(state.clone());
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");
        assert!(
            fluid_setup::led_visible("recorder_visual_recled_01"),
            "armed track REC LED must flash after punch-out"
        );
        assert_state_gif("recorder_visual_play", "button_play_dn.gif");

        fluid_setup::set_recorder_blink_counter_for_test(0);
        recorder::apply_state(state);
        assert_state_gif("recorder_visual_rec", "button_rec_up_off.gif");
        assert!(
            !fluid_setup::led_visible("recorder_visual_recled_01"),
            "armed track REC LED must continue flashing after punch-out"
        );
        assert_state_gif("recorder_visual_play", "button_play_dn.gif");
    });
}

#[test]
fn recording_is_refused_for_write_protected_or_read_only_drives() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::DriveSafety(true));
        recorder::set_song("Protected", 48_000, 96_000, 1, 2, true);

        apply_command(Command::Recorder(RecorderCommand::Record(true)));

        assert!(!recorder::state().record_ready);
        assert_eq!(
            output_value("status_message"),
            "Cannot arm recording: recording is unavailable"
        );

        recorder::set_song("Writable", 48_000, 96_000, 1, 2, false);
        apply_command(Command::DriveSafety(false));
        apply_command(Command::Recorder(RecorderCommand::Record(true)));

        assert!(!recorder::state().record_ready);
        assert_eq!(
            output_value("status_message"),
            "Cannot arm recording: recording is unavailable"
        );
        apply_command(Command::DriveSafety(false));
    });
}

struct StatusErrorSink;

impl CaptureSink for StatusErrorSink {
    fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}

    fn take_error(&mut self) -> Option<String> {
        Some("injected app write failure".to_owned())
    }
}

#[derive(Clone, Default)]
struct AppLocateEditSink {
    edits: Arc<Mutex<Vec<(usize, u32)>>>,
}

impl CaptureSink for AppLocateEditSink {
    fn write(&mut self, _wample: u32, _track: usize, _sample: i32) {}

    fn stage_locate_edit(&mut self, index: usize, wamples: u32) {
        self.edits.lock().unwrap().push((index, wamples));
    }
}

fn install_erroring_recording(renderer: &Arc<Mutex<PlaybackRenderer>>) {
    {
        let mut renderer = renderer.lock().unwrap();
        renderer.set_capture_sink(Box::new(StatusErrorSink));
        let mut state = renderer.recorder();
        state.set_writable(true);
        state.set_input_available(true);
        state.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, MAX_TRACKS));
        state.set_arm(0, true).unwrap();
        state.set_arm(1, true).unwrap();
        state.set_record(true).unwrap();
        renderer.set_recorder_state(state);
    }
    let mut ui = recorder::state();
    ui.set_writable(true);
    ui.set_input_available(true);
    ui.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, MAX_TRACKS));
    ui.set_arm(0, true).unwrap();
    ui.set_arm(1, true).unwrap();
    ui.set_record(true).unwrap();
    recorder::apply_state(ui);
}

#[test]
fn playback_timer_detects_capture_write_error_and_stops_take() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let renderer = install_input_test_playback(false, false);
        install_erroring_recording(&renderer);

        sync_playback_position();

        assert!(!recorder::state().record_ready);
        assert!(!playback_is_active());
        assert_eq!(
            output_value("status_message"),
            "Recording write error: injected app write failure"
        );
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn playback_stop_commits_recording_admin_mirrors() {
    on_gui_thread(|| {
        let temp = TempPath::new("commit_stop");
        create_smart_hd24_image(temp.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
        create_song(temp.path(), 1, "Take", 48_000, 2).unwrap();
        let catalog = DriveCatalog::open(temp.path(), OpenMode::ReadWrite).unwrap();
        let _app = app::App::default();
        let _window = build_window(&catalog);
        apply_command(Command::DriveSafety(false));

        let (preview, _) = hd24_rust::SongAudio::open(temp.path(), 1, 1).unwrap();
        let wamples_per_block = preview
            .song()
            .wamples_per_block(preview.superblock().audio_block_sectors)
            .unwrap();

        let renderer = open_playback_renderer(temp.path(), 1, 1).unwrap();
        let renderer = Arc::new(Mutex::new(renderer));
        let source: Arc<Mutex<dyn AudioSource>> = renderer.clone();
        let mut backend = audio_backend();
        assert!(backend.start(48_000, source).is_ok());
        *playback_sessions() = Some(PlaybackSession {
            backend,
            renderer: renderer.clone(),
            name: "null",
            kind: AudioBackendKind::Null,
        });

        let slot = recording_capture_slot().clone();
        {
            let mut capture = recording_capture_lock(&slot);
            let capture = capture.as_mut().unwrap();
            capture.write(0, 0, 1_111_111);
            capture.flush();
        }
        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.position_wample = wamples_per_block;
            renderer.set_recorder_state(state);
        }

        let _ = playback_stop();

        let (audio, _) = hd24_rust::SongAudio::open(temp.path(), 1, 1).unwrap();
        assert_eq!(audio.song().wamples, wamples_per_block);
        assert_eq!(audio.song().audio_blocks, 1);
    });
}

#[test]
fn playback_sync_detects_capture_write_error_and_stops_take() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let renderer = install_input_test_playback(false, false);
        install_erroring_recording(&renderer);

        playback_sync_recorder();

        assert!(!recorder::state().record_ready);
        assert!(!playback_is_active());
        assert_eq!(
            output_value("status_message"),
            "Recording write error: injected app write failure"
        );
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn track_slip_edits_are_refused_during_recording() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let image = gui_test_image("track_slip_recording");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let renderer = install_input_test_playback(false, false);
        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.set_arm(0, true).unwrap();
            state.recording = true;
            renderer.set_recorder_state(state);
        }
        sync_playback_position();
        assert!(
            !app::widget_from_id::<button::Button>("song_edit_track_slip")
                .unwrap()
                .active()
        );

        let before = stored_slip(&image, 1);
        set_track_slip(1, before.saturating_add(1));

        assert_eq!(stored_slip(&image, 1), before);
        assert_eq!(
            output_value("status_message"),
            "Track slip cannot be changed during recording"
        );
        stop_input_test_playback(&renderer);
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn mount_speed_gate_reaches_recorder_and_snapshot() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let fast = required_capture_bytes_per_second(96_000, MAX_TRACKS);

        recorder::set_mount_speed_bytes_per_second(fast);
        recorder::set_song("speed", 48_000, 48_000, 1, 2, false);

        assert_eq!(recorder::state().drive_bytes_per_second(), fast);
        assert!(recorder::state().drive_speed_ok());
        let snapshot = snapshot_from_widgets();
        assert_eq!(snapshot.drive_bytes_per_second, fast);
        assert_eq!(
            snapshot.capture_bytes_per_second,
            required_capture_bytes_per_second(48_000, 2)
        );
        assert!(snapshot.drive_speed_ok);

        recorder::set_mount_speed_bytes_per_second(0);
        recorder::set_song_with_locate_points("slow", 48_000, 48_000, 1, 2, false, &[]);
        assert!(!recorder::state().drive_speed_ok());

        recorder::set_mount_speed_bytes_per_second(fast);
    });
}

#[test]
fn mount_speed_update_affects_current_recorder_state() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let fast = required_capture_bytes_per_second(96_000, MAX_TRACKS);

        recorder::set_song("speed", 48_000, 48_000, 1, 2, false);
        recorder::set_mount_speed_bytes_per_second(0);
        assert!(!recorder::state().drive_speed_ok());

        recorder::set_mount_speed_bytes_per_second(fast);
        assert_eq!(recorder::state().drive_bytes_per_second(), fast);
        assert!(recorder::state().drive_speed_ok());
    });
}

#[test]
fn mount_speed_stall_reaches_recorder_and_snapshot() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let fast = required_capture_bytes_per_second(96_000, MAX_TRACKS);

        recorder::set_mount_speed_details(fast, std::time::Duration::from_millis(250));
        recorder::set_song("stall", 48_000, 48_000, 1, 2, false);

        assert_eq!(
            recorder::state().drive_max_stall(),
            std::time::Duration::from_millis(250)
        );
        let snapshot = snapshot_from_widgets();
        assert_eq!(snapshot.drive_max_stall_ms, 250);

        recorder::reset_mount_speed();
        assert_eq!(
            recorder::state().drive_max_stall(),
            std::time::Duration::ZERO
        );
    });
}

#[test]
fn manual_punch_stages_locate_edits_for_stop_commit() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let renderer = install_input_test_playback(false, false);
        let sink = AppLocateEditSink::default();
        {
            let mut renderer = renderer.lock().unwrap();
            renderer.set_capture_sink(Box::new(sink.clone()));
            let mut state = renderer.recorder();
            state.position_wample = 1_234;
            state.record_ready = false;
            state.recording = false;
            state.auto_rec = false;
            state.rehearsal = false;
            renderer.set_recorder_state(state);
        }
        let mut ui = recorder::state();
        ui.record_ready = true;
        ui.recording = false;
        ui.auto_rec = false;
        ui.rehearsal = false;
        recorder::apply_state(ui);

        playback_sync_recorder();

        assert_eq!(
            sink.edits.lock().unwrap().as_slice(),
            &[(LOCATE_PUNCH_IN, 1_234)]
        );

        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.position_wample = 2_345;
            state.record_ready = true;
            state.recording = true;
            renderer.set_recorder_state(state);
        }
        let mut ui = recorder::state();
        ui.record_ready = false;
        ui.recording = false;
        recorder::apply_state(ui);

        playback_sync_recorder();

        assert_eq!(
            sink.edits.lock().unwrap().as_slice(),
            &[(LOCATE_PUNCH_IN, 1_234), (LOCATE_PUNCH_OUT, 2_345)]
        );
        recorder::stop();
        let _ = playback_stop();
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn rehearsal_punch_stages_locate_edits_for_stop_commit() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let renderer = install_input_test_playback(false, false);
        let sink = AppLocateEditSink::default();
        {
            let mut renderer = renderer.lock().unwrap();
            renderer.set_capture_sink(Box::new(sink.clone()));
            let mut state = renderer.recorder();
            state.position_wample = 1_234;
            state.record_ready = false;
            state.recording = false;
            state.auto_rec = false;
            state.rehearsal = true;
            renderer.set_recorder_state(state);
        }
        let mut ui = recorder::state();
        ui.record_ready = true;
        ui.recording = false;
        ui.auto_rec = false;
        ui.rehearsal = true;
        recorder::apply_state(ui);

        playback_sync_recorder();

        assert_eq!(
            sink.edits.lock().unwrap().as_slice(),
            &[(LOCATE_PUNCH_IN, 1_234)]
        );

        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.position_wample = 2_345;
            state.record_ready = true;
            state.recording = true;
            renderer.set_recorder_state(state);
        }
        let mut ui = recorder::state();
        ui.record_ready = false;
        ui.recording = false;
        recorder::apply_state(ui);

        playback_sync_recorder();

        assert_eq!(
            sink.edits.lock().unwrap().as_slice(),
            &[(LOCATE_PUNCH_IN, 1_234), (LOCATE_PUNCH_OUT, 2_345)]
        );
        recorder::stop();
        let _ = playback_stop();
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn rec_button_during_playback_keeps_transport_running() {
    // Regression: clicking Record during playback used to stop the transport as
    // soon as the first capture flush crossed into a non-zero audio block.
    //
    // The previous version of this test used `install_input_test_playback`,
    // which installs `SilentCaptureSink` and starts a null backend that never
    // renders. The capture flush/disk-write path therefore never ran and the
    // bug went unseen. This version uses a real image and drives the renderer
    // so the real capture path executes (see the note on
    // `install_input_test_playback`).
    on_gui_thread(|| {
        let (temp, catalog) = writable_recording_catalog("rec_during_playback");
        let _app = app::App::default();
        let _window = build_window(&catalog);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut ui = recorder::state();
        ui.set_writable(true);
        ui.set_input_available(true);
        ui.set_drive_bytes_per_second(required_capture_bytes_per_second(96_000, 24));
        ui.set_arm(0, true).unwrap();
        ui.set_arm(1, true).unwrap();
        recorder::apply_state(ui);

        apply_command(Command::Recorder(RecorderCommand::Play));

        let (preview, _) = hd24_rust::SongAudio::open(temp.path(), 1, 1).unwrap();
        let wamples_per_block = preview
            .song()
            .wamples_per_block(preview.superblock().audio_block_sectors)
            .unwrap();
        let seek_to = wamples_per_block + 64;
        assert_eq!(seek_to / wamples_per_block, 1);
        apply_command(Command::Recorder(RecorderCommand::Seek(seek_to)));
        apply_command(Command::Recorder(RecorderCommand::Record(true)));

        {
            let sessions = playback_sessions();
            let session = sessions.as_ref().expect("playback session was not started");
            let renderer = session.renderer.lock().expect("renderer lock");
            assert!(
                renderer.recorder().recording,
                "record command did not engage"
            );
        }

        drive_playback_render(1_024);

        let capture_error = take_playback_capture_error();
        let realtime_error = take_playback_realtime_error();
        let transport = {
            let sessions = playback_sessions();
            let session = sessions.as_ref().expect("playback session was not started");
            session
                .renderer
                .lock()
                .expect("renderer lock")
                .recorder()
                .transport
        };
        assert_eq!(capture_error, None, "capture failed while recording");
        assert_eq!(realtime_error, None, "realtime error while recording");
        assert_eq!(
            transport,
            TransportState::Playing,
            "transport stopped after Record"
        );

        apply_command(Command::Recorder(RecorderCommand::Stop));
        apply_command(Command::DriveSafety(false));
    });
}

#[test]
fn bundled_icon_is_a_valid_ico_resource() {
    let data = icon::ICON_ICO;
    assert!(data.len() > 22, "icon resource is truncated");
    assert_eq!(&data[0..4], &[0, 0, 1, 0], "missing ICO header");
    assert_eq!(
        u16::from_le_bytes([data[4], data[5]]),
        1,
        "ICO should contain one image"
    );
}

#[test]
fn bundled_icon_loads_as_an_fltk_image() {
    on_gui_thread(|| {
        let icon =
            fltk::image::IcoImage::from_data(icon::ICON_ICO).expect("bundled icon should load");
        assert_eq!(icon.w(), 32);
        assert_eq!(icon.h(), 32);
    });
}

#[test]
fn about_dialog_shows_cargo_package_version() {
    let message = about_message();
    assert!(
        message.contains(env!("CARGO_PKG_VERSION")),
        "about dialog should contain the Cargo.toml version"
    );
    assert!(message.starts_with("About HD24connect"));
}

#[test]
fn track_meter_selection_is_controller_driven_and_cleared_on_context_changes() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        recorder::apply_state(hd24_rust::RecorderState::new(MAX_TRACKS, 48_000));
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let id = "recorder_visual_track_selection_02";
        let mut selection = app::widget_from_id::<frame::Frame>(id).unwrap();

        assert_eq!(selection.frame(), enums::FrameType::NoBox);
        assert_eq!(selection.tooltip().as_deref(), Some("Select track 2"));
        let (gx, gy, gw, gh) = fluid_setup::recorder_track_selection_geometry(2);
        assert_eq!(
            (selection.x(), selection.y(), selection.w(), selection.h()),
            (gx, gy + 40, gw, gh)
        );
        assert_eq!((selection.w(), selection.h()), (20, 122));
        assert!(!fluid_setup::visual_track_selected(id));

        let receiver = app::channel::<Command>().1;
        while receiver.recv().is_some() {}
        assert!(selection.handle_event(enums::Event::Push));
        let command = recv_control_command(&receiver);
        assert_eq!(
            command,
            Command::Recorder(RecorderCommand::TrackSelectToggle(2))
        );
        apply_command(command);
        assert!(recorder::state().is_track_selected(1));
        assert!(fluid_setup::visual_track_selected(id));

        let mut playing = recorder::state();
        playing.transport = TransportState::Playing;
        recorder::apply_state(playing);
        assert!(selection.handle_event(enums::Event::Push));
        apply_command(recv_control_command(&receiver));
        assert!(recorder::state().is_track_selected(1));
        assert!(fluid_setup::visual_track_selected(id));
        assert_eq!(
            output_value("status_message"),
            "Cannot select track: track selection is unavailable while playing or recording"
        );

        let mut stopped = recorder::state();
        stopped.transport = TransportState::Stopped;
        recorder::apply_state(stopped);
        assert!(selection.handle_event(enums::Event::Push));
        apply_command(recv_control_command(&receiver));
        assert!(!recorder::state().is_track_selected(1));
        assert!(!fluid_setup::visual_track_selected(id));

        apply_command(Command::Recorder(RecorderCommand::TrackSelectToggle(2)));
        apply_command(Command::SelectProject(1));
        assert!(!recorder::state().is_track_selected(1));
        assert!(!fluid_setup::visual_track_selected(id));

        apply_command(Command::Recorder(RecorderCommand::TrackSelectToggle(2)));
        apply_command(Command::SelectSong(1));
        assert!(!recorder::state().is_track_selected(1));
        assert!(!fluid_setup::visual_track_selected(id));
    });
}

#[test]
fn track_selection_box_is_cyan_rounded_and_follows_widget_bounds() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect/fluid_setup.rs"),
    )
    .unwrap();
    let draw = function_body(&source, "fn draw_track_selection(");

    assert!(draw.contains("enums::Color::Cyan"));
    assert!(draw.contains("draw_rounded_rect(widget.x(), widget.y(), widget.w(), widget.h(), 3)"));
    assert!(draw.contains("if !selected"));
}

#[test]
fn edit_menu_shortcuts_map_to_actions() {
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | 'z'),
        Some(MenuAction::Undo)
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | enums::Shortcut::Shift | 'z'),
        Some(MenuAction::Redo)
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | '['),
        Some(MenuAction::SetEditStart)
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | ']'),
        Some(MenuAction::SetEditEnd)
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | 'c'),
        Some(MenuAction::CopyEditRange)
    );
    assert_eq!(
        menu_shortcut_action(enums::Shortcut::Ctrl | enums::Shortcut::Shift | 'c'),
        Some(MenuAction::CopyMixEditRange)
    );
    assert_eq!(
        menu_path_for_action(MenuAction::CopyEditRange),
        Some("&Edit/&Copy")
    );
    assert_eq!(
        menu_path_for_action(MenuAction::CopyMixEditRange),
        Some("&Edit/&Copy Mix")
    );
}

#[test]
fn copy_region_uses_the_song_info_progress_bar() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let copy = function_body(&source, "fn copy_edit_range_ui(");

    assert!(copy.contains("\"Copy Region(s)\""));
    assert!(copy.contains("lcd_show_progress"));
    assert!(copy.contains("lcd_restore_song_info"));
    assert!(copy.contains("copy_region_to_clipboard"));
    assert!(copy.contains("No tracks selected for Copy"));
    assert!(copy.contains("show_copy_error(error)"));
    assert!(!copy.contains("require_write_mode"));
    let error = function_body(&source, "fn show_copy_error(");
    assert!(error.contains("Copy of data is too long"));
}

#[test]
fn copy_menu_writes_a_multitrack_clipboard_wav() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("copy_region_clipboard");
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 2).unwrap();
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, 10).unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut state = recorder::state();
        for track in 0..3 {
            state.toggle_track_selected(track).unwrap();
        }
        recorder::replace_state_without_refresh(state);

        apply_menu_action(MenuAction::CopyEditRange);

        let path = hd24_rust::clipboard_path();
        assert!(path.is_file(), "Copy did not write a clipboard WAV");
        let wav = hd24_rust::read_pcm_wav_file(&path).unwrap();
        assert_eq!(wav.channels, 3);
        assert_eq!(wav.sample_rate, 48_000);
        assert_eq!(wav.bits_per_sample, 24);
        assert_eq!(wav.samples.len(), 8 * 3);
        let _ = std::fs::remove_file(path);
        *clipboard_state() = previous_clipboard;
    });
}

#[test]
fn copy_mix_menu_writes_a_stereo_float_clipboard_wav() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("copy_mix_clipboard");
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 2).unwrap();
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, 10).unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        let previous_mixer = mixer::state();
        let mut mixer_state = previous_mixer.clone();
        mixer_state.set_bypass(false).unwrap();
        for channel in &mut mixer_state.channels {
            channel.mute = false;
            channel.solo = false;
        }
        mixer::set_state(mixer_state);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(2).unwrap();
        recorder::replace_state_without_refresh(state);

        apply_menu_action(MenuAction::CopyMixEditRange);

        let path = hd24_rust::clipboard_path();
        assert!(path.is_file(), "Copy Mix did not write a clipboard WAV");
        let wav = hd24_rust::read_pcm_wav_file(&path).unwrap();
        assert_eq!(wav.channels, 2);
        assert_eq!(wav.sample_rate, 48_000);
        assert_eq!(wav.bits_per_sample, 32);
        assert_eq!(wav.format, SampleFormat::Float);
        assert_eq!(wav.samples.len(), 8 * 2);
        let entry = clipboard_state().clone().expect("clipboard state missing");
        assert_eq!(entry.channels, 2);
        assert_eq!(entry.path, path);
        let state_after_copy = mixer::state();
        assert!(!state_after_copy.bypass);
        assert!(
            state_after_copy
                .channels
                .iter()
                .all(|channel| !channel.mute)
        );
        assert_eq!(selected_track_indices(), vec![0, 2]);

        let _ = std::fs::remove_file(path);
        *clipboard_state() = previous_clipboard;
        mixer::set_state(previous_mixer);
    });
}

#[test]
fn copy_mix_enables_replace_menu_for_two_selected_tracks() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("copy_mix_enables_replace_menu");
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 2).unwrap();
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, 10).unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        *clipboard_state() = None;
        let _ = std::fs::remove_file(hd24_rust::clipboard_path());

        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(1).unwrap();
        recorder::replace_state_without_refresh(state);
        refresh_edit_menu();

        let menu = app::widget_from_id::<menu::MenuBar>("main_menu_bar").unwrap();
        let before = menu.find_item("&Edit/&Replace").unwrap();
        assert!(
            !before.active(),
            "precondition: Replace disabled without clipboard"
        );

        apply_menu_action(MenuAction::CopyMixEditRange);

        let after = menu.find_item("&Edit/&Replace").unwrap();
        assert!(after.active(), "Replace should be enabled after Copy Mix");

        let _ = std::fs::remove_file(hd24_rust::clipboard_path());
        *clipboard_state() = previous_clipboard;
    });
}

#[test]
fn copy_sets_clipboard_state_and_file() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("copy_sets_clipboard_state");
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 2).unwrap();
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, 10).unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        *clipboard_state() = None;
        let _ = std::fs::remove_file(hd24_rust::clipboard_path());

        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(1).unwrap();
        recorder::replace_state_without_refresh(state);

        apply_menu_action(MenuAction::CopyEditRange);

        let path = hd24_rust::clipboard_path();
        assert!(path.is_file(), "clipboard file missing after copy");
        let clipboard = clipboard_state().clone();
        let entry = clipboard.expect("clipboard state missing after copy");
        assert_eq!(entry.channels, 2);
        assert_eq!(entry.path, path);
        assert_eq!(
            selected_track_indices().len(),
            2,
            "selection changed by copy"
        );

        let _ = std::fs::remove_file(path);
        *clipboard_state() = previous_clipboard;
    });
}

#[test]
fn copy_enables_replace_menu() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("copy_enables_replace_menu");
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_IN, 2).unwrap();
        set_song_locate_position(image.path(), 1, 1, LOCATE_EDIT_OUT, 10).unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let previous_clipboard = clipboard_state().clone();
        *clipboard_state() = None;
        let _ = std::fs::remove_file(hd24_rust::clipboard_path());

        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.toggle_track_selected(1).unwrap();
        recorder::replace_state_without_refresh(state);
        refresh_edit_menu();

        let menu = app::widget_from_id::<menu::MenuBar>("main_menu_bar").unwrap();
        let before = menu.find_item("&Edit/&Replace").unwrap();
        assert!(
            !before.active(),
            "precondition: Replace disabled without clipboard"
        );

        apply_menu_action(MenuAction::CopyEditRange);

        let after = menu.find_item("&Edit/&Replace").unwrap();
        assert!(after.active(), "Replace should be enabled after Copy");

        let _ = std::fs::remove_file(hd24_rust::clipboard_path());
        *clipboard_state() = previous_clipboard;
    });
}

#[test]
fn edit_menu_undo_redo_labels_and_enabled_state() {
    let (undo, undo_enabled, redo, redo_enabled) = edit_menu_state_for_test(None, None);
    assert_eq!(undo, "&Edit/&Undo");
    assert!(!undo_enabled);
    assert_eq!(redo, "&Edit/&Redo");
    assert!(!redo_enabled);

    let (undo, undo_enabled, redo, redo_enabled) =
        edit_menu_state_for_test(Some("Reverse track"), Some("Punch in"));
    assert_eq!(undo, "&Edit/&Undo Reverse track");
    assert!(undo_enabled);
    assert_eq!(redo, "&Edit/&Redo Punch in");
    assert!(redo_enabled);
}

#[test]
fn edit_menu_item_labels_use_leaf_text() {
    let (undo, redo) = edit_menu_item_labels_for_test(None, None);
    assert_eq!(undo, "&Undo");
    assert_eq!(redo, "&Redo");

    let (undo, redo) = edit_menu_item_labels_for_test(Some("Reverse audio"), Some("Punch in"));
    assert_eq!(undo, "&Undo Reverse audio");
    assert_eq!(redo, "&Redo Punch in");
}

#[test]
fn edit_menu_paths_do_not_include_shortcut_tab() {
    let (undo, redo) = edit_menu_paths_for_test(None, None);
    assert_eq!(undo, "&Edit/&Undo");
    assert_eq!(redo, "&Edit/&Redo");

    let (undo, redo) = edit_menu_paths_for_test(Some("Reverse audio"), Some("Punch in"));
    assert_eq!(undo, "&Edit/&Undo Reverse audio");
    assert_eq!(redo, "&Edit/&Redo Punch in");

    assert_eq!(menu_path_for_action(MenuAction::Undo), Some("&Edit/&Undo"));
    assert_eq!(menu_path_for_action(MenuAction::Redo), Some("&Edit/&Redo"));
}

#[test]
fn refresh_edit_menu_sets_leaf_labels() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn refresh_edit_menu_bar(");
    assert!(body.contains("menu_item_label_undo("));
    assert!(body.contains("menu_item_label_redo("));
    assert!(body.contains("set_label(&undo_item_label)"));
    assert!(body.contains("set_label(&redo_item_label)"));
}

#[test]
fn clear_song_clears_loop_auto_flags() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let _window = build_window(&DriveCatalog::empty());
        recorder::set_loop_enabled(true);

        recorder::clear_song();

        let state = recorder::state();
        assert!(!state.loop_enabled);
        assert!(!state.auto_play);
        assert!(!state.auto_return);
    });
}

#[test]
fn auto_loop_rejects_equal_loop_bounds_and_stays_off() {
    on_gui_thread(|| {
        fluid_setup::reset_visual_cache();
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        recorder::set_song("Loop", 48_000, 96_000, 1, 2, false);
        apply_command(Command::Recorder(RecorderCommand::Loop(false)));

        recorder::set_loop_end(1_000);
        recorder::set_loop_start(1_000);

        apply_command(Command::Recorder(RecorderCommand::LoopToggle));

        let state = recorder::state();
        assert!(!state.loop_enabled);
        assert!(!state.auto_play);
        assert!(!state.auto_return);
    });
}

#[test]
fn loop_locate_edits_sync_bounds_to_active_renderer() {
    let path = gui_test_image("loop_bounds_sync");
    let catalog = DriveCatalog::open(path.path(), OpenMode::ReadOnly).unwrap();

    on_gui_thread(move || {
        let _app = app::App::default();
        let _window = build_window(&catalog);
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));
        let renderer = install_input_test_playback(false, false);
        {
            let mut renderer = renderer.lock().unwrap();
            let mut state = renderer.recorder();
            state.set_loop(100, 200, true).unwrap();
            renderer.set_recorder_state(state);
        }

        apply_command(Command::Recorder(RecorderCommand::SetLocate(
            super::control::SetLocateAction::Hold,
        )));
        recorder::seek(1_000);
        apply_command(Command::Recorder(RecorderCommand::Locate(
            RecorderLocatePoint::LoopStart,
        )));

        apply_command(Command::Recorder(RecorderCommand::SetLocate(
            super::control::SetLocateAction::Hold,
        )));
        recorder::seek(2_000);
        apply_command(Command::Recorder(RecorderCommand::Locate(
            RecorderLocatePoint::LoopEnd,
        )));

        let state = renderer.lock().unwrap().recorder();
        assert_eq!(state.loop_start, 1_000);
        assert_eq!(state.loop_end, 2_000);
        stop_input_test_playback(&renderer);
    });
}

#[test]
fn locate_point_refresh_stops_active_playback() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let catalog = gui_test_catalog();
        let _window = build_window(&catalog);
        let renderer = install_input_test_playback(false, false);
        assert!(playback_sessions().is_some());

        let refreshed = refresh_locate_point_ui(&catalog, 0, 1, LOCATE_LOOP_START);
        let still_active = playback_sessions().is_some();
        stop_input_test_playback(&renderer);

        assert!(refreshed.is_some());
        assert!(!still_active, "locate refresh must stop active playback");
    });
}

#[test]
fn drive_safety_radio_callbacks_refresh_recorder_write_availability() {
    on_gui_thread(|| {
        let _app = app::App::default();
        apply_command(Command::DriveSafety(true));
        let catalog = gui_test_catalog();
        let mut win = build_window(&catalog);
        win.show();
        app::flush();
        assert!(recorder::state().writable);

        let mut readonly =
            app::widget_from_id::<button::RoundButton>("drivesafety_readonly").unwrap();
        readonly.set_value(true);
        readonly.do_callback();

        let state = recorder::state();
        assert!(!state.writable);
        assert_eq!(state.drive_bytes_per_second(), 0);
    });
}

#[test]
fn generate_silence_pushes_undo_layer_without_confirmation() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn generate_ui(");
    assert!(body.contains("ensure_undo_stack(&catalog.path)"));
    assert!(
        body.contains("push_edit_undo_layer(&catalog.path, \"Generate silence\")")
            || body.contains("push_edit_undo_layer(&catalog.path, undo_label)")
    );
    assert!(body.contains("erase_track_on_source("));
    assert!(!body.contains("erase_track(&catalog.path"));
}

#[test]
fn generate_silence_is_undoable() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = gui_test_image("generate_silence_undo");
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadOnly).unwrap();
        let _window = build_window(&catalog);
        let _restore = RecorderRestoreGuard::new(recorder::state());
        let clipboard_path = gui_clipboard_file("generate_silence_undo", 1_000);
        let _clipboard = ClipboardRestoreGuard::set(clipboard_path, 1);
        enable_drive_write_mode();
        apply_command(Command::SelectProject(1));
        apply_command(Command::SelectSong(1));

        let mut state = recorder::state();
        state.toggle_track_selected(0).unwrap();
        state.position_wample = 0;
        recorder::replace_state_without_refresh(state);
        apply_menu_action(MenuAction::ReplaceClipboard);

        generate_tracks_with_undo(
            image.path(),
            GenerateKind::Silence,
            1,
            0,
            &[0],
            Timecode::default(),
        )
        .unwrap();

        assert_eq!(undo_label().as_deref(), Some("Generate silence"));
        let (audio, _source) = hd24_rust::SongAudio::open(image.path(), 1, 1).unwrap();
        let sample = |wample| {
            let mut state = undo_state();
            let stack = &mut state.as_mut().unwrap().stack;
            audio.read_track_samples(stack, 0, wample, 1).unwrap()[0]
        };
        assert_eq!(sample(500), 0, "silence was not applied");

        apply_menu_action(MenuAction::Undo);
        assert_eq!(sample(500), 1_000, "silence was not undoable");
        remove_undo_sidecars(image.path());
        *undo_state() = None;
    });
}

#[test]
fn unmount_commits_numbered_undo_layers_to_base() {
    on_gui_thread(|| {
        let _app = app::App::default();
        let image = TempPath::new("unmount_commit");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
        stack.push_new_undo_layer(image.path(), "Fade out").unwrap();
        let data = vec![0xAA; SECTOR_SIZE];
        stack.write_sectors(2, &data).unwrap();
        stack.sync().unwrap();
        *undo_state() = Some(GuiUndoState {
            path: image.path().to_path_buf(),
            stack,
        });

        commit_pending_undo_changes(image.path()).unwrap();

        assert!(undo_state().is_none());
        let mut plain =
            hd24_rust::open_sector_source_plain(image.path(), OpenMode::ReadOnly).unwrap();
        let mut buf = vec![0u8; SECTOR_SIZE];
        assert_eq!(plain.read_sectors(2, &mut buf).unwrap(), 1);
        assert!(buf.iter().all(|byte| *byte == 0xAA));
        assert!(!hd24_rust::overlay_has_pending_changes(image.path()).unwrap());
    });
}

#[test]
fn explicit_unmount_commits_when_writable_and_skips_read_only() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn deselect_drive()");
    assert!(body.contains("dismount_label("));
    assert!(body.contains("report_dismount_progress("));
    assert!(body.contains("commit_pending_undo_changes_on_unmount("));
    assert!(body.contains("report_dismount_ready()"));
    assert!(!body.contains("pending_undo_prompt("));
    let helper = function_body(
        &source,
        "fn commit_pending_undo_changes_on_unmount(label: &str)",
    );
    assert!(helper.contains("write_mode_error().is_none()"));
    assert!(helper.contains("commit_pending_undo_changes_with_progress("));
    assert!(helper.contains("report_dismount_progress("));
    let ready = function_body(&source, "fn report_dismount_ready()");
    assert!(ready.contains("\"Ready\""));
    assert!(ready.contains("lcd_restore_song_info"));
}

#[test]
fn project_change_commits_pending_undo_without_prompt() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    for signature in [
        "fn project_choice_changed_ui()",
        "fn select_project(index: usize)",
    ] {
        let body = function_body(&source, signature);
        assert!(
            body.contains("commit_pending_undo_changes_on_selection()"),
            "{signature} does not commit pending undo"
        );
        assert!(
            !body.contains("pending_undo_prompt("),
            "{signature} still prompts instead of committing"
        );
    }
}

#[test]
fn song_change_commits_pending_undo_without_prompt() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    for signature in [
        "fn song_choice_changed_ui()",
        "fn select_song(index: usize)",
    ] {
        let body = function_body(&source, signature);
        assert!(
            body.contains("commit_pending_undo_changes_on_selection()"),
            "{signature} does not commit pending undo"
        );
        assert!(
            !body.contains("pending_undo_prompt("),
            "{signature} still prompts instead of committing"
        );
    }
}

#[test]
fn selection_commit_helper_commits_when_writable_and_skips_read_only() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin/hd24connect.rs"),
    )
    .unwrap();
    let body = function_body(&source, "fn commit_pending_undo_changes_on_selection()");
    assert!(body.contains("write_mode_error().is_none()"));
    assert!(body.contains("commit_pending_undo_changes("));
}

#[test]
fn selection_commit_helper_flattens_numbered_undo_layers_to_base() {
    on_gui_thread(|| {
        let _app = app::App::default();
        apply_command(Command::DriveSafety(false));
        let image = TempPath::new("selection_commit");
        create_smart_hd24_image(image.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false)
            .unwrap();
        let catalog = DriveCatalog::open(image.path(), OpenMode::ReadWrite).unwrap();
        store_catalog(catalog);
        enable_drive_write_mode();

        let mut stack = hd24_rust::open_undo_stack(image.path(), OpenMode::ReadWrite).unwrap();
        stack.push_new_undo_layer(image.path(), "Fade out").unwrap();
        let sector = u64::from(MIN_TOTAL_SECTORS / 2);
        let data = vec![0xAA; SECTOR_SIZE];
        stack.write_sectors(sector, &data).unwrap();
        stack.sync().unwrap();
        *undo_state() = Some(GuiUndoState {
            path: image.path().to_path_buf(),
            stack,
        });

        assert!(commit_pending_undo_changes_on_selection());

        assert!(undo_state().is_none());
        let mut plain =
            hd24_rust::open_sector_source_plain(image.path(), OpenMode::ReadOnly).unwrap();
        let mut buf = vec![0u8; SECTOR_SIZE];
        assert_eq!(plain.read_sectors(sector, &mut buf).unwrap(), 1);
        assert!(buf.iter().all(|byte| *byte == 0xAA));
        store_catalog(DriveCatalog::empty());
        *undo_state() = None;
        remove_undo_sidecars(image.path());
        apply_command(Command::DriveSafety(false));
    });
}
