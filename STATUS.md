# Status for next session

## Current objective

- P0 audio export and `hd24towav` is **complete**.
- UI port is active: the **Drive**, **Project/Song**, **Recorder**, **Mixer**
  and **Copy to PC** tabs of `hd24connect` are implemented as FLTK views with
  safe write actions.
- A Unix control socket drives tab/project/song selection, recorder and mixer
  state changes, offline preview and state reporting for automated UI tests.
  Commands, aliases, arguments and snapshot fields are documented in
  `hd24_rust/socket_api.md`.
- Generated button/layout visuals are derived from shared command state, so
  socket commands and UI clicks produce the same C++-style GIF/value changes.
- The library and control socket support song lengthening with cluster
  allocation and optional silence; C++ exposes this through the Recovery menu
  set-length dialog, not a Project/Song button.
- Per-track signed track-slip offsets are stored in song metadata, edited from
  the Project/Song tab or control socket, and applied during live playback. The
  track-slip dropdown is a deliberate Rust-only UI extension below **Go**;
  write-protect and recovery messages are shifted down to make room. The row also
  has `-`, Reset and `+` buttons for quarter-millisecond steps with fifth-second
  hold repeat.
- Header-file save/load and power-failure recovery are available from the GUI
  and control socket; the drive itself is never modified by recovery. Recovery >
  Load header file overlays the header on the selected drive/image, and invalid
  sources can be force-opened with the C++ warning flow.
- FST metadata mutations now finalize block signatures/checksums and mirror
  changed blocks to the end-of-disk backup, with `commit_ok_sectors` verification
  and an `hd24hexview` `commit` command.
- Drive Safety follows the C++ policy: Read only is the default, Read/write
  opens images and physical devices for writes, failed device write opens retry
  read-only, and writable UI actions show the read-only warning until enabled.
- Recorder and Mixer now provide testable transport/mixer models, control
  commands, `.mix` load/save, a five-second offline mixdown preview and live
  stereo playback through a backend-agnostic audio API.
- The main FLTK window shell, the From/To range dialog, the New Song dialog and
  the Edit locate point dialog are generated from sanitized FLUID `.fl` files
  via `fl2rust` in `build.rs`.
- Realtime audio playback is implemented with PortAudio default stereo output
  and a Linux JACK backend exposing 24 dry track outputs, 24 monitor inputs and
  stereo master outputs. `auto` prefers JACK when a server is reachable, then
  falls back to PortAudio; Stop rechecks availability like C++. Both backends
  drive full Mixer fader/pan/mute/solo/bypass DSP. VU meters follow playback peaks with C++
  no-hold/momentary/continuous peak
  modes and peak clear; mixer control changes preserve live peaks so the meters do
  not blink; recording, EQ DSP and mixer DSP in exported audio are
  still pending.
- The Recorder 7-segment timecode follows the playhead, while the character LCD
  keeps showing the song length; peak mode temporarily replaces it and restores
  the song info after 30 recorder polls, matching C++.
- Startup can reopen the last successfully used drive image when no drive is
  detected. This is a Rust-only extension beyond C++ parity.
- P2 `hd24wavefix` remains pending and can be resumed independently.
- A standalone SMPTE ST 12-1 LTC generator now exists in `hd24_rust/src/smpte.rs`;
  it reimplements the protocol rather than copying the flawed C++ timing.
- Phase-1 HD24-to-PC transfer parity is implemented: WAV/AIFF mono, stereo and
  multi-channel exports, reel offsets, C++-style timestamps and split accounting.
- Phase-1 PC-to-HD24 import foundations are implemented in the library: PCM WAV
  mono/mixdown/channel import with length growth and read-modify-write safety.
- PC-to-HD24 input now reads WAV and AIFF/AIFC by container content, with PCM,
  IEEE-float, 16/24/32-bit and big/little-endian conversion to signed 24-bit.
  Source-rate and non-24-bit differences now produce OK/Cancel warnings that
  explain the cause and outcome instead of failing the transfer; no resampling
  is performed. Multi-channel sources used for mono import also warn. The
  Copy-to-HD24 tab prompts interactively, while scripted `transfer-run`
  auto-accepts warnings and appends `warnings: N` to the status line.
- Library track actions now include whole-track erase and wample-range silence.
- Scripted batch transfer is implemented: control-socket `transfer-*` commands set
  drive/project/song details, load a track list and create a sparse smart image
  with 4x audio headroom, updating the Copy to HD24 rows, status message and
  catalog. Round-trip `copy_to_pc` tests confirm sample data is preserved.
- Copy to PC, scripted batch import and Copy-to-HD24 track actions now report
  progress and support cancellation through `TransferController`, the generated
  **Cancel** button and control-socket `transfer-cancel`.
- Copy-to-PC overwrite preflight now matches the C++ 100-prefix collision scan
  and adds `SongNN-` prefixes for duplicate song names when templates lack
  `<s#>`.
- The generated Project/Song write-protect checkbox now invokes the C++-parity
  lock handler; previously the handler existed but the live FLUID widget had no
  callback.
- The generated Copy to PC project directory input and Project/Song Go locate
  button now invoke C++-parity callbacks instead of remaining inert.
- The generated Recorder SET LOC, loop/punch locate, rewind and fast-forward
  buttons now invoke C++-parity handlers; SET LOC persists locate points in song
  metadata.
- User priorities: HD24 drive to PC first, then PC to HD24 with track erase and
  SMPTE striping. The audio backend is an abstraction like the C++ Connect/backend
  split; PortAudio is the default implementation and JACK is available behind the
  optional `jack` feature. Undo stays deferred because C++ has no undo; the signal
  generator is skipped for now.
- No commit has been made.

## Completed this session

- Implemented radio-controlled Drive Safety parity:
  - persisted `drive_writeenabled=0/1` with Read only as the default
  - the generated Drive-tab radios select `OpenMode::ReadOnly` or
    `OpenMode::ReadWrite`, persist changes, and silently reopen the current image
    or device with the selected mode
  - `drive-safety <bool>` control-socket command and `drive_write_enabled`
    snapshot field, documented in `hd24_rust/socket_api.md`
  - `open_sector_source` retries read-only after failed read/write opens;
    `RawSectorSource::open_read_write` no longer rejects block devices
  - write gates for metadata/import actions show the C++-style read-only warning;
    read-only recovery, Copy to PC and header export remain available
  - tests cover preferences, radio callbacks, socket parsing/snapshot output,
    open retry behavior and gated write actions
  - backup: `backup/src_cargo_20261127_150829_before_write_mode.tgz`
- Implemented C++-parity recovery/header-overlay behavior:
  - `CatalogOpenOptions` adds force and header-overlay catalog opening; forced
    catalogs are empty, write-protected recovery views
  - `--force` and `--header=<path>` are accepted by `hd24connect` startup
  - File > Open drive image and Recovery > Select device use the exact C++
    invalid-source prompts, force-open fallback and header-load question
  - Recovery > Load header file and `load-header <path>` overlay the header on
    the current source; power-failure recovery keeps that source selected
  - C++ create-header/recovery failure messages are reused verbatim
  - header/forced state survives Drive Safety changes; ordinary drive writes
    are blocked while recovery mode is active
  - backup: `backup/src_cargo_20261127_160832_before_header_recovery.tgz`
- Added `hd24_rust/src/smpte.rs` with standard 80-bit LTC code-word generation,
  biphase-mark polarity correction and an exact-timing sample iterator:
  - bit positions, user-data groups and sync word follow SMPTE ST 12-1
  - sample-to-bit mapping uses integer ratios, so 44.1/88.2 kHz frames never
    read past bit 79 as the C++ `smpte.cpp` does
  - 13 focused tests cover BCD layout, polarity, user bits, 25 fps mode,
    validation, frame mapping and a full 48 kHz biphase frame
  - re-exported from `lib.rs` and documented in README/RUST_TODO
- Added the C++-parity Project/Song tab:
  - project/song selectors with `-- All songs --` and empty-project handling
  - song tracks, duration, sample rate, bit depth and locate-point display
  - C++-formatted locate-point labels including `END`
  - write-protected indicator and disabled write actions
- Added C++-parity song locking through the Project/Song tab:
  - the write-protect checkbox is active only for a selected song
  - toggling asks the C++ confirmation texts and restores the checkbox on cancel
  - `set_song_write_protected` changes only the song lock bit and rewrites the
    song entry signature/checksum before saving
  - tests cover lock/unlock persistence, invalid indices, read-only sources and
    checkbox state
- Added `SongEntry::duration_string_at` and `SongCatalog::locate_points`.
- Added `hd24_rust/src/mutation.rs` with `set_volume_name`, `set_project_name`
  and `set_song_name`:
  - opens writable raw/smart images and writable devices according to Drive Safety
  - updates long and obsolete short names
  - rewrites the drive-info, project-info or song-info signature and checksum
  - tests compare renamed sectors against freshly formatted references or a
    copied fixture
- Enabled the Drive, project and song **Rename...** actions for loaded images
  and refresh the catalog after a successful write.
- Added a Drive-tab **New Image...** action:
  - asks for path, size, volume name and initial project name
  - reuses `format::sectors_for_size`, now shared with `hd24create`
  - creates a sparse smart image and opens it in the catalog view
  - Drive Safety keeps the default read-only radio active until the user selects
    Read/write; new images are always files
- Added File > Save drive image and Tools > Format image:
  - `image::save_drive_image` copies every sector to a new raw image, rejects
    same-file targets and requires explicit overwrite
  - `image::format_image` quick-formats writable images while preserving size
  - GUI confirms destructive operations twice and supports control-socket tests
- Added empty project/song creation and deletion:
  - `create_project`/`delete_project` update the drive-info project list and
    checksum; deleting the last project or a project with songs is refused
  - `create_song`/`delete_song` write the C++ empty-song template, update song
    usage and `current_songs`, and refuse songs that still contain audio
  - the Project/Song tab exposes **New Project...**, **Delete**, **New Song...**
    and song **Delete**, using the drive rate/track selectors for new songs
  - tests cover project/song creation, deletion, usage bits, superblock counts,
    read-only rejection and recorded-song refusal
- Added song lengthening without inventing a Project/Song button:
  - the C++ Recovery menu uses a set-length dialog and orphan clusters are
    appended automatically when a song with an unexpected end is selected
  - `wamples_from_seconds` uses the interlaced effective rate for high-rate songs
  - the control socket exposes `lengthen <wamples> <silence|keep>` for tests
- Added header-file save/load and power-failure recovery:
  - `header::save_header_file` copies the leading `0x701` metadata sectors
  - `header::open_header_overlay` layers a header file over the live drive
  - `header::recover_song_from_power_failure` builds a temporary `0x10c77`-sector
    header and writes only the selected song length into it
  - File > Create header file, File > Load header file and File > Recover song
    from power failure are wired into the FLTK GUI
  - control commands: `save-header <new|overwrite> <path>`, `load-header <path>`
    and `recover <wamples>`
  - `SongCatalog::locate_point_wamples` maps displayed locate points to recovery
    lengths
- Added the `--control-socket=<path>` UI API:
  - `tab`, `project`, `song`, `lengthen`, `save-header`, `load-header`,
    `recover`, `state` and `quit` commands
  - tab visibility, selected project/song and counts in `state`
  - parser, socket and headless GUI integration tests
- Verified `tab project/song` through the control socket shows the Project/Song
  content in the running FLTK window.
- Added `hd24_rust/src/catalog.rs`:
  - read-only `DriveCatalog`, `ProjectCatalog`, `SongCatalog`
  - volume/project/song metadata traversal
  - free-space preview for a rate/track combination
  - deterministic catalog text for the GUI
- Added `hd24_rust/src/catalog/tests.rs`:
  - empty formatted smart image
  - `images/longliverec.h24` fixture
  - write-protected marker
  - zero-rate/zero-track free-space guards
- Added optional GUI support:
  - `gui` Cargo feature, enabled by default
  - `fltk` 1.5.23 with `fltk-bundled`
  - `hd24connect` binary behind `required-features = ["gui"]`
  - `cargo run` defaults to `hd24connect` via `default-run`
- Added `hd24_rust/src/bin/hd24connect.rs`:
  - FLTK Drive tab matching the C++ widget geometry and labels
  - catalog display, drive-name choice, status bar and safety/help controls
  - File > Open drive image
  - opens the UI even when no drive is detected, with the C++ no-drive message
  - free-space preview with rate/track selectors
  - read-only safety selector; read/write disabled
  - placeholder Recorder and Mixer tabs (Copy to PC was added later)
- Added `hd24_rust/src/bin/hd24connect/tests.rs` for argument parsing.
- Updated `hd24_rust/Makefile`:
  - GUI builds by default
  - `GUI=0` gives a CLI-only build
  - `make check` and `make test` include the GUI feature
- Updated `hd24_rust/README.md` and `RUST_TODO.md`.

## Recorder locate controls (this session)

- Added `set_song_locate_position` to `hd24_rust/src/mutation.rs`:
  - writes one 1-based project/song locate-point wample value
  - rejects invalid indices, read-only sources and write-protected songs
  - rewrites the song metadata block signature and checksum
- Added `RecorderLocatePoint` and `rec-rew`, `rec-ffwd`, `rec-setloc` and
  `rec-locate` control commands; `state` now reports `set_locate`.
- Rewired the generated rewind/fast-forward buttons to five-second seeks and the
  SET LOC/loop/punch buttons to the shared handler. SET LOC highlights locate
  LEDs without seeking; a locate button then writes the playhead into the
  selected song and clears the mode, or seeks to the stored point when off.
- Loading a song restores its stored locate points and loop bounds. With looping
  on, playback wraps from loop end to loop start rather than locate 0. REHEARSE
  remains inert, matching the empty C++ callback, because realtime recording is
  not ported.
- Added focused control, mutation and GUI tests, including metadata persistence
  and button wiring.

## Locate-point editing (this session)

- Added `hd24_rust/ui/fluid/dialog_setlocate.fl`, generated via `build.rs` and
  included by `src/bin/hd24connect/fluid_ui.rs`.
- Added `hd24_rust/src/bin/hd24connect/locate_edit.rs`:
  - pure C++-style wample/field conversions for Sec/100, Samples/2*Sams and
    Frames modes with upper-bound clamping
  - eight-byte name truncation matching the C++ input callback
  - modal dialog setup, OK/Cancel, mode cycling and range checkbox handling
- Added `set_song_locate_point` to `hd24_rust/src/mutation.rs` and re-exported it
  from `src/lib.rs`; it writes the 8-byte name and 32-bit wample offset in one
  sector write with metadata checksum/signature finalization.
- Added `locate_point_names` to `SongCatalog` so the dialog can edit the raw
  eight-byte name instead of the formatted locate-list label.
- Wired the generated Project/Song **Edit...** button to the dialog. It is
  disabled for the virtual `END` point, rejects write-protected songs, restores
  the selected project/song/locate point after refresh and can set the Copy to
  PC export range from loop start/end.
- Save/Load locate-point files remain intentionally unported, as documented in
  the UI tooltips.

## Copy to PC (this session)

- Added `hd24_rust/src/transfer.rs`: `CopyFormat`, `CopyOptions`, `PlannedFile`,
  `CopyReport`, `TransferError`, `FilenameParts`, `render_filename`, `plan_copy`
  and `copy_to_pc`.
  - exports mono WAV files at 16/24/32 bits for selected tracks and songs
  - supports wample ranges, custom output sample rate and filename templates
  - refuses to overwrite existing files unless explicitly requested
- Added `SongAudio::write_track_wav_range` and `WavRange`; `write_track_wav`
  delegates to it.
- Added the Copy to PC FLTK tab with 24 track checkboxes, invert, project dir
  and Browse, From/To locate choices, format and rate controls, and Transfer.
- Added control commands: `copy <new|overwrite> <dir>`, `copy-tracks`,
  `copy-format`, `copy-rate` and `copy-range`.
- Added library tests in `src/transfer/tests.rs`, range tests in
  `src/audio/tests.rs`, control tests and GUI integration assertions.
- Exports now clamp unknown-length songs to the valid allocated audio sectors,
  so a preview cannot request sectors beyond the image fixture.

## Export parity (this session)

- Added `hd24_rust/src/aiff.rs` and `hd24_rust/src/audio_writer.rs`:
  - AIFF writer patches `FORM`/`SSND` sizes and encodes 24-bit big-endian PCM.
  - `AudioContainer`, `AudioSpec` and `AudioWriter` share WAV/AIFF output.
  - AIFF rejects float input; tests cover header patching, unaligned data and
    container selection.
- Extended `hd24_rust/src/pcm.rs` with big-endian encoding/conversion helpers and
  `hd24_rust/src/audio.rs` with `AudioRange`, `write_track_audio_range` and
  `write_interleaved_audio_range`.
- Extended `hd24_rust/src/transfer.rs`:
  - `CopyFormat` now has WAV 24-bit stereo/multi and AIFF 24-bit mono/stereo/multi.
  - `CopyOptions.reel_offset` and filename token `<t#+off>` match C++ reel
    offsets.
  - `format_timestamp()` produces the C++ timestamp shape in UTC instead of
    local time.
  - output directories are created when missing.
  - stereo/multi plans group selected tracks into interleaved files; split size
    estimates now count output channels.
- Copy-to-PC format descriptions now follow C++ bracketing for all formats
  (`WAV (16 bit), mono`, `AIF (24 bit), multi`, etc.), with a consistency test.
  The descriptive labels widen FLTK's Choice, so the reference mixer geometry
  test allows 3px drift rather than shortening the labels.
- Removed the duplicate runtime track checkboxes. The FLUID checkboxes are named
  `track01`..`track24`, receive `copy_track_NN` IDs, and are the only set; a test
  asserts the eight-track gap pattern from the C++ layout.
- Control-socket `copy-format` still stores only bit depth, so scripted 24-bit
  values select WAV mono; the new variants are selectable in the GUI choice.
- Not ported yet: progress/cancel parity, resampling, the C++ 100-part collision
  scan and libsndfile dynamic loading.

## Copy-to-HD24 SMPTE striping (this session)

- Action-only rows are now valid Copy-to-HD24 jobs: rows with `Erase` or `SMPTE`
  are collected even when no source file is selected.
- Added `stripe_smpte_track` and `stripe_smpte_track_on_source` to write a
  full-song SMPTE/LTC signal from the existing `smpte` generator. The target
  song must already have a length; zero-length songs are rejected.
- The Copy-to-HD24 GUI now stripes the selected track and reports `striped`
  separately from imported and erased tracks. No control-socket command was
  added for this action.
- Tests cover no-file action rows, error-only erase, LTC bytes on a track,
  zero-length rejection and GUI status reporting.

## Batch transfer control API (this session)

- Added `ImportListOptions`, `ImportListReport`, `read_track_list`,
  `estimate_sectors` and `import_track_list` to `hd24_rust/src/import.rs`.
- `estimate_sectors` sizes one song from its wample count, track count, sample
  rate and copy count. It rounds to whole 1152-sector audio blocks and includes
  the formatter's metadata overhead. A 44.1 kHz, 16-track, 3,985,408-wample
  song with four copies needs 2,850,412 virtual sectors (1.359 GiB).
- `import_track_list` formats a sparse smart image, creates one song and imports
  each listed WAV as one mono track, with optional overwrite and source-channel
  selection.
- Added control commands `transfer-image`, `transfer-song`, `transfer-copies`,
  `transfer-list`, `transfer-overwrite`, `transfer-run` and `transfer-clear`.
  They set `TransferSettings`, expose all details and the status message in
  `state`, fill the Copy to HD24 file/action rows, and reload the generated
  catalog after a run.
- `transfer-list` parses one path per line, ignores blank/`#` lines and accepts
  quoted arguments elsewhere so paths with spaces work.
- Added library parser/sizing/import tests, control parser/snapshot tests and
  headless GUI tests that render the rows and run a complete two-track transfer.
- `round_trips_track_list_samples_through_copy_to_pc` exports imported tracks
  back to 24-bit WAV and compares the samples with the source mono mixdown.
- Real transfer run used the control API to create `images/weekend.h24` from
  `tracks.txt`: 14 tracks, 2,850,412 virtual sectors, `Example`/`Weekend`/
  `weekend_v1`, 44.1 kHz, 16 tracks, 4 copies. All 14 exported tracks matched
  their expected mono mixdowns with zero sample mismatches.
- README and `RUST_TODO.md` document the new commands and library entry points.

## Last-used image default (this session)

- Added `hd24_rust/src/bin/hd24connect/settings.rs` using FLTK preferences under
  `HD24`/`HD24connect` to remember the exact last successfully opened drive
  image. Physical devices are not saved. Preference access failures are ignored.
- Startup precedence is: explicit `--dev`/positional path, first detected HD24
  drive, then the saved image. A stale saved path is ignored and falls back to
  the no-drive UI rather than exiting with an error. This is documented as a
  Rust-only extension beyond C++ parity; C++ remembers only the image directory.
- `refresh_catalog()` updates the saved path whenever any image is opened
  successfully, including File > Open drive image and explicit `--dev` images.
- Added tests for selection precedence, stale saved paths, explicit open failures,
  preference round-trips and ignoring non-file paths. Tests use `Root::MEMORY`,
  so they do not write to the user's real preferences.
- Backup before changes:
  `backup/hd24tools_src_20261126_094124_before_last_image_default.tgz`.

## Realtime playback (this session)

- Added `hd24_rust/src/audio_backend.rs` with `AudioBackend`, `AudioSource`,
  `NullAudioBackend`, `PortAudioBackend` and `AudioBackendError`. PortAudio is
  loaded dynamically through `libc` (`libportaudio.so.2`/`.so`/`.dylib` or
  `portaudio.dll`), opens the default output device as stereo float32 and uses
  512-frame callbacks. No Cargo audio dependency was added.
- `SectorSource` is now `Send` so audio sector sources can cross into the
  PortAudio callback via `Arc<Mutex<dyn AudioSource>>`.
- Added `SongAudio::open(image, project, song)` to reuse FST metadata and
  allocation traversal from the library instead of duplicating it in the UI.
- Added `hd24_rust/src/playback.rs` with `PlaybackRenderer`, a `WampleSource`
  abstraction and a song source backed by `SongAudio`. The song source caches
  one full HD24 audio block per track and refills it when the playhead crosses a
  block boundary, matching the C++ realtime cache strategy. The renderer decodes
  16/24/32-bit big-endian samples, applies `MixerState::mix_frame`, honours
  transport/loop/end-of-song and emits silence after the last frame. High-rate
  songs use `effective_sample_rate()` (half rate) like the C++ frontend.
- `play` now opens the selected catalog image/project/song and starts the
  backend through the control layer; `pause`, `stop` and `rec-seek` update the
  renderer, mixer commands refresh its mixer state, and song changes stop
  playback. Both the control socket and the generated Recorder transport buttons
  enqueue `Command::Recorder` through `app::channel`, and the main loop applies
  those commands. A 30 ms FLTK timeout syncs the renderer playhead back to the
  Recorder widgets and stops the backend at end of song. Transport, loop, arm,
  solo, mute and channel-selection visuals now update from the same state for
  both socket commands and UI clicks.
- Added per-track peak tracking to `PlaybackRenderer`. The 30 ms refresh now
  drives Recorder VU LEDs from those peaks and clears them when playback stops.
  The Copy to PC track-number boxes follow the same peaks using the C++
  `trackled` colour tiers (green above 0.01, yellow above 0.7, red above 0.9,
  light grey otherwise) and reset on stop. Cached GIF/LED updates also make the
  7-segment timecode and LCD song-info cells redraw as the playhead moves. The
  REC button callback is intentionally inert, matching the current C++
  implementation until realtime recording is ported.
- `Snapshot` exposes `audio_backend` and `audio_running`. Tests use the null
  backend; the real binary uses PortAudio. If PortAudio is missing or cannot open
  a stream, `status_message` reports the error without panicking.
- Added playback unit tests for gain/pan/mute/solo, stereo output, loop wrap,
  end-of-song silence, invalid song selection and opening a smart-image fixture,
  plus backend tests, GUI/control assertions for playback state, a GUI test
  proving Recorder buttons/slider/loop controls emit the same control commands
  as the socket API, and a test proving socket commands update C++-style button
  GIFs and values.
- Live control-socket check against `../images/weekend.h24` started
  `audio_backend=portaudio`, advanced the playhead during `play`, held it steady
  during `pause`, and returned `audio_backend=none`/`audio_running=false` after
  `stop`. ALSA/JACK warnings from PortAudio device probing were non-fatal.
- Backup before playback changes:
  `backup/hd24_rust_playback_20261125_215912_before_changes.tgz`.
- Backup before VU/time/REC changes:
  `backup/hd24tools_src_20261126_090646_before_vu_time.tgz`.
- Backup before Copy-to-PC highlight changes:
  `hd24_rust/backup/20261126_174940_before_copy_to_pc_highlight.tgz`.

## JACK backend (this session)

- Added `hd24_rust/src/audio_backend.rs` JACK support compiled in on Linux via
  `build.rs` custom `cfg(jack)`; there is no Cargo `jack` feature. `JackBackend`
  loads `libjack.so`/`libjack.dylib`/`libjack.dll` with `dlopen`/`dlsym`, creates
  the `HD24connect` client, registers `output1`..`output24`, `input1`..`input24`,
  `master_out_L` and `master_out_R`, and follows JACK transport position/state
  in the process callback. Non-Linux builds reject `--audio-backend=jack` and can
  add a feature flag later.
- Added `JackRenderRequest` and `AudioSource::render_jack()`. `PlaybackRenderer`
  writes dry or all-input monitored audio to the 24 track outputs, feeds the same
  signal into the live Mixer and writes its stereo result to the master outputs.
  An idle renderer outputs silence while JACK remains registered after Stop.
- Added `--audio-backend=<auto|null|portaudio|jack>` and
  `--audio-backend <value>` to `hd24connect`. Default Linux selection is `auto`:
  JACK is tried first, then PortAudio. `jack` uses the JACK server sample rate.
- Added JACK transport control with start, stop and locate. Play, Pause and seek
  drive JACK transport; Stop keeps the transport stopped and rechecks
  availability so a server started or stopped while idle changes the backend
  used by the next Play. Explicit backend selections are not switched.
- Added fake-JACK API tests for client setup, callback argument stability,
  invalid transitions, availability probing, port/transport output, transport
  start/stop, transport locate, plus renderer tests for dry tracks, monitoring,
  stopped transport and idle silence. Tests do not require a JACK server or
  hardware.
- Updated `RUST_TODO.md`, `STATUS.md`, `hd24_rust/README.md` and
  `hd24_rust/socket_api.md`; the command example is
  `cargo run -- --dev=../images/longliverec.h24 --audio-backend=jack`.
- Verified with `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo build --all-targets` and `cargo test`, with default features and
  `--no-default-features`; both Linux builds include JACK through the custom cfg.
  Production sources contain no `unwrap()` or `expect()`; `make quality` and
  `build/count_unwraps.sh` are not present in this workspace.
- Backup before JACK changes: `backup/pre_jack_20261128_092017.tar.gz`.
- Backup before Stop/auto re-detection changes:
  `backup/pre_jack_stop_parity_20261128_094314.tgz`.

## JACK transport and port persistence fix (this session)

- Fixed the JACK FFI signature: current `jack_transport_start` and
  `jack_transport_stop` return `void`, not `int`. `set_transport` now uses a
  `JackTransportControl` function type and always returns `Ok(())` after the
  call. `JACK_TRANSPORT_STOPPED` replaces the magic stopped-state value.
- Fixed fresh `playback_start()` to locate the song position and start JACK
  transport through `prepare_playback_backend()`, matching the existing-session
  path. Failed preparation stops the partially started backend and reports the
  error through `status_message`.
- Added real-JACK tests that spawn a dummy server through `libjack` directly:
  transport reaches rolling state, stop returns to stopped state, and stopping
  transport does not remove `HD24connect` ports. Fake-JACK tests cover the void
  transport API. Added a binary test for fresh JACK playback preparation.
- Verified with `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo build --all-targets` and `cargo test`; production sources contain no
  `unwrap()` or `expect()`. Live check with a dummy JACK server showed
  `audio_backend=jack`, `audio_running=true`, 50 `HD24connect` ports retained
  after stop, and JACK transport state `1` (rolling) during Play.
- Backups: `backup/src_cargo_20261128_105818_before_jack_port_tests.tgz` and
  `backup/src_cargo_20261128_110510_before_jack_fix.tgz`.

## JACK server shutdown handling (this session)

- Registered the JACK shutdown callback with the real user-data pointer and
  added a shared `alive` flag. The shutdown callback clears the flag; process
  cycles, `set_transport` and `locate` then avoid the dead client, and `stop()`
  releases local state without calling `jack_deactivate`/`jack_client_close`.
- Removed the deprecated `jack_client_new` fallback when `jack_client_open` is
  available. A failed no-start open now reports JACK unavailable instead of
  returning a stale client that can segfault during availability probing.
- The playback timer now drops a disconnected session and sets the recorder to
  Stopped, avoiding stale `transport=PLAY` state after the server exits.
- Added fake-JACK tests for shutdown cleanup, ignored post-shutdown process
  cycles and the failed-open path. Verified live by killing `jackd` during
  playback: hd24connect stayed alive, `transport=STOP`, `audio_backend=none`.
- Backup: `backup/src_cargo_20261128_111955_before_jack_shutdown_fix.tgz`.

## Platform source cleanup (this session)

- `open_sector_source()` now rejects character devices before smart-image
  detection on Unix and for reserved console/COM/LPT names on Windows. Tests
  cover both open modes and the path classifier.
- Added a unit test for `seek_file_size()` restoring the original file position,
  covering the portable Unix block-device sizing fallback.
- Removed both completed items from `RUST_TODO.md`.
- Backup: `backup/src_cargo_20261128_113854_before_device_cleanup.tgz`.

## Headless GUI testing (this session)

- Added `hd24_rust/tools/test.sh`. `make test` now uses `xvfb-run -a` when
  `xvfb-run` and `xauth` are available, preventing GUI tests from blinking or
  stealing focus. It falls back to plain `cargo test` otherwise;
  `HD24_RUST_TEST_NO_XVFB=1` forces the fallback and `HD24_RUST_TEST_XVFB=1`
  prevents double wrapping.
- Added a source-level test for the runner and Makefile wiring.
- Backup: `backup/src_cargo_20261128_115032_before_xvfb_test_runner.tgz`.

## PC-to-HD24 import foundations (this session)

- Added `hd24_rust/src/import.rs` with `ImportWavOptions`, `ImportError`,
  `import_wav_to_track` and `import_wav_to_track_on_source`.
- Added a canonical PCM WAV reader in `hd24_rust/src/wav.rs` for 16/24/32-bit
  files; samples are scaled to signed 24-bit values like C++ `sf_read_int / 256`.
- `SongAudio::write_track_wamples` performs read-modify-write block updates,
  preserves unselected tracks and splits high-rate sample pairs into the two
  physical track halves.
- Import validates source/song rates, target track, write protection, overwrite
  permission and source channel. It lengthens the song with silenced clusters,
  then writes only the selected logical track.
- Nine import tests cover mono, stereo mixdown, channel selection, high-rate
  wamples, output pointer preservation, read-only sources, non-empty songs,
  rate mismatch and invalid indices.
- Added `erase_track`, `silence_track_wamples` and their `_on_source` variants;
  they zero one logical track over the whole song or a wample range while
  preserving other tracks. `SongAudio::silence_track_wamples` handles both
  physical halves at high sample rates.
- A regression test exposed and fixed non-zero high-rate write offsets: each
  wample half advances by one sample width, not the channel multiplier.
- The Copy-to-HD24 tab now wires WAV import plus erase/mono track actions;
  AIFF, resampling, SMPTE striping, progress and cancellation remain future work.

## Recorder and Mixer foundations (this session)

- Added `hd24_rust/src/recorder.rs`: `TransportState`, `RecorderState` and
  `RecorderError` with play/pause/stop/seek, end-of-song handling, loop points,
  arm flags and song length state.
- Added `hd24_rust/src/mixer.rs`: `EqBand`, `MixerChannel`, `MixerState`,
  `MixError`, fader/gain conversion, channel pan/mute/solo/bypass state,
  `mix_frame`, and C++-compatible `.mix` load/save.
- Replaced the placeholder tabs with `hd24connect/recorder.rs` and
  `hd24connect/mixer.rs` FLTK views holding their state behind `OnceLock`.
- Added control commands: `play`, `pause`, `stop`, `rec-seek`, `rec-loop`,
  `rec-arm`, `rec-leds <on|off>` (default off), `rec-preview`, `mix-select`, `mix-fader`, `mix-pan`, `mix-mute`,
  `mix-solo`, `mix-bypass`, `mix-load` and `mix-save`.
- Added `Recorder` and `Mixer` fields to the control socket snapshot.
- Added `rec-preview <dir>`, which renders a five-second float stereo mixdown
  from the current playhead using the existing Copy to PC writer. It clamps to
  the selected song length and valid allocation. Mixer UI state is not yet
  applied to exported audio.
- Added library, parser, snapshot and GUI integration tests for the new state
  and actions.

## FLUID UI generation (this session)

- Added `fl2rust = "0.7"` as a build dependency and `hd24_rust/build.rs`, which
  generates Rust UI modules from sanitized `.fl` files into `OUT_DIR`.
- Added sanitized copies under `hd24_rust/ui/fluid/`: `dialog_fromto.fl`,
  `ui_hd24connect.fl`, `ui_mixer.fl` and `ui_recorder.fl`.
  - C++ callbacks, `code*`, `decl`, image and custom-class declarations were
    removed; geometry, labels and standard widget types were kept.
  - The original C++ `.fl` files remain untouched as references.
- Added `fluid_ui.rs` to include the generated Rust modules and a
  `ScrollbarType as RollerType` alias for FLUID roller widgets.
- The main window now uses the generated `HD24Layout` for the top-level shell,
  Drive tab, Project/Song tab and Copy to PC tab. `fluid_setup.rs` assigns the
  existing widget IDs, reparents generated tab groups, adds widgets that the
  C++ code created dynamically, populates choices and wires callbacks.
  - The C++ FLUID tab pages are hidden and made visible by
    `Tabs->value(tabDrive)`; the Rust port mirrors this with
    `tabs.set_value(&fluid_layout.tabDrive)` before closing the tab group.
  - Generated FLUID windows leave FLTK's current group pointing at a hidden
    window. `build_window()` now calls
    `group::Group::set_current(None::<&group::Group>)` immediately after
    `fluid_setup::setup()`. Without it, `main_window` itself became a child of
    the hidden generated window, so `show()` never mapped a top-level window and
    the event loop exited immediately after the "No valid HD24 drive" alert.
  - GUI tests now assert that `main_window` is top-level, the tabs are its
    children, Drive is selected and exactly one tab page is visible.
- The generated From/To dialog is reachable from the Copy to PC **Range...**
  button; GUI tests verify its labels and geometry.
- The generated Recorder and Mixer layouts are now wired into their tabs.
  `fluid_setup::attach_recorder` / `attach_mixer` create the generated windows,
  reset FLTK's current group before and after creation, hide the generated root
  window, reparent its children into `HD24Layout.recorder` / `HD24Layout.mixer`,
  and add the tab to the main `Tabs`. The stripped custom C++ widgets
  (`MixerChannelUI`, `MasterChannelUI`, `RecorderUI`, `WidgetPDial`,
  `MixerLevelMeterUI`) are replaced with Rust-built controls: per-channel
  select/pan/mute/solo/fader, master fader and MONO, transport buttons, 7-segment
  frames and arm buttons. GIF resources were copied from `src/frontend/images`
  to `hd24_rust/ui/images`.
  - Hidden bridge widgets keep the existing control-socket IDs and types
    (`recorder_song`, `recorder_arm_NN`, `mixer_fader_NN`, `mixer_mute_NN`,
    `mixer_selected`, etc.) so refresh, control commands and tests keep working.
  - Visual widgets use `recorder_visual_*` / `mixer_visual_*` IDs;
    `sync_recorder` / `sync_mixer` push state into them from `refresh()`.
  - The hand-built `recorder::build_tab` / `mixer::build_tab` are retained but
    marked `#[allow(dead_code)]`.
  - GUI tests assert the generated `recorder_visual_i7seg_0` frame and
    `mixer_visual_fader_02` slider exist.
  - Remaining fidelity gaps addressed: a `recorder_visual_scrub` Roller jogs the
    playhead via `recorder::scrub`; locate/loop buttons (`locate0`, `loopmode`,
    `loopstart`, `loopend`, `setlocate`) are wired to `recorder::seek` /
    `set_loop_*`. Recorder VU meters are built as ten `Fl_Box` LED segments per
    channel (`recorder_visual_meter_NN_ledK`) plus the arm `recled` and
    `inputled` boxes, matching `HD24TrackChannel::make_window()`; `recled` is
    driven by arm state, LED segments follow playback peaks and clear on stop.
    Mixer meters use a green `VerticalFill` slider so they are
    actually visible, driven by fader state. LRC buttons use
    `Align::ImageBackdrop | <C++ align>` so GIFs fill the button box and labels
    use the exact C++ alignment (`TopLeft` for locate0/loopmode/setloc/rehearse,
    `Top` for loopstart/punchin, `TopRight` for loopend/punchout). The jog wheel
    is a horizontal `Fl_Roller` (`SliderType::Horizontal`) with C++ bounds
    (-1..1), step 2, label size 12 and top alignment. Recorder LED boxes live in an inner black 20x120 group matching
    `HD24TrackChannel::make_window()`.
  - Button GIF resources are assigned to locate/loop/rehearse/punch, arm
    (`button_small.gif`), solo (`button_solo.gif`) and mute (`button_mute.gif`)
    buttons; recorder arm/solo/mute buttons use the C++ 23px channel pitch and
    15px bank gap. Visual LED strips use a 15px canvas bank gap with a 16px
    origin; LED frames are at x+10 so they align with the track numbers. The LCD display cells (`l1c*`/`l2c*`) use
    `HD24_matrix_<ascii>.gif` and the timecode digits (`ho/mi/se/fr`) use
    `7seg_<digit>.gif`, driven by `recorder::timecode()` (30 fps).
  - Mixer channel strips mirror the C++ `MixerChannelUI::make_window()` geometry
    (round select button, pan dial, solo/mute image toggles, reversed-range
    fader with `fader.gif`, level meter at 18,93,4,132); the master strip mirrors
    `MasterChannelUI` (left/right meters, fader at 6,92, MONO toggle). A single
    channel builder is instantiated for all 24 strips, as in C++, spaced at the
    screenshot-derived 23px pitch.

## Recorder UI fidelity and New Song dialog (this session)

- Added a sanitized `hd24_rust/ui/fluid/dialog_newsong.fl` from
  `src/frontend/dialog_newsong.fl`; `build.rs` now generates five FLUID modules.
- Added `hd24connect/new_song.rs` with a modal dialog, name filtering,
  hh/mm/ss/frames parsing, sample-rate handling, track-count choices and the
  C++ 12-track cap at 88.2 kHz and above; `create_song_ui()` now calls it before
  `create_song` and optionally sets the initial length.
- Recorder row labels use named S/M frames, arm/solo/mute buttons follow the C++
  `23 + 15*bank + (track-1)*23` x-position, and visual LED strips use
  `16 + 15*bank + (track-1)*23` relative to the canvas, with LED frames at x+10. Visual children are
  placed directly in `channelcanvas` at absolute canvas coordinates: nested
  FLTK group offsets were not applied to the generated custom-widget children,
  which previously stacked all 24 track numbers at the same local position and
  showed only `24`. The whole recorder page is shifted 40px down from its FLUID
  position so the tab header no longer covers the top of the VU display and the
  black margin above `CLIP` matches the C++ screenshot.
- Added the C++ VU decibel scale (`-60 -48 -36 -24 -15 -9 -6 -3 -1 CLIP`) and
  `REC`/`INP` labels in the gap groups at x=202 and x=401 relative to the
  channel canvas. The segments follow playback peaks and clear on stop.
- Recorder LCD text now emits the C++ quote/control bytes for protection,
  write-enable and the direction arrow; `lcd_gif_name()` maps control bytes 1-4
  to the C++ named GIFs instead of the missing numbered GIF files.
- Added focused tests for New Song helpers/layout, row labels, control button
  geometry, VU dB scale, LCD control bytes, LCD GIF mapping and the full
  reference screenshot geometry.

## Mixer single-channel layout (this session)

- Added `mixer_first_channel_matches_cpp_single_channel` to lock the first
  channel against `MixerChannelUI::make_window()`:
  - round select at (0,0,15,20) with rounded down frame
  - oval pan dial at (0,25,20,20) with -127..127 range and inactive selection
    color
  - solo/mute image toggles at (0,45,20,15) and (0,65,20,15) with tooltips,
    selection colors and the channel number on the mute button
  - `VerticalNice` fader at (0,92,18,128), range 127..0, step 1 and value 90
  - level meter at (18,93,4,132)
- Solo/mute toggles now swap C++ up/down GIFs on state changes; all mixer GIFs
  are byte-identical to `src/frontend/images`, verified by
  `mixer_channel_image_resources_match_cpp_resources`.
- Added `mixer_track_numbers_match_cpp`: all 24 generated mute buttons now show
  1-based track numbers with bold 10px bottom-aligned labels, matching
  `MixerChannelControl::channel_number()`.
- Added `mixer_track_numbers_are_visible`: a separate `mixer_visual_tracknum_NN`
  frame below each mute button renders the number, because FLTK's plain button
  image drawing hid the label.
- `doc/manual/mixer.png` and `doc/manual/mixer_bypass.png` show the intended
  C++ Mixer appearance. Use `hd24_rust/tools/ui_visual_check.py` as the pixel
  inspector to measure component heights from those images.
- Each mixer track has, top to bottom, the select radio button, pan dial, solo,
  mute and track number, then the fader, with a VU meter beside the fader.
- The C++ equalizer knobs use `WidgetPDial.fl` (generated `WidgetPDial.cxx`), an
  external custom `Fl_Dial`; Rust keeps FLUID's dial geometry and ported the C++
  gradient/needle draw, plus the vertical-drag scale from the generated CXX
  source, with Push anchoring the drag so the initial click does not move the
  dial. The custom handler must run before FLTK's built-in dial handler, which
  otherwise changes the value on Push.
- The manual screenshots are the authoritative expected layout. Their 615x558
  size includes 5px left/right frame, 23px titlebar and 5px bottom frame; crop
  to (5,23,605,530) for the FLTK client area. Inside that client, the menu bar
  is 24px, the tab header 20px and the status bar 20px, leaving a 465px-high
  Mixer page. Fader GIF matches show a 23px channel pitch, so Rust now uses
  `MIXER_STRIP_X`/`MIXER_STRIP_PITCH` to match the screenshot exactly; the C++
  FLUID source still encodes 20px.

## Menu and Copy-to-HD24 UI parity (this session)

- Rebuilt the menu bar with all 30 visible C++ labels, submenus, divider flags
  and disabled mixer-drive items. Renamed Rust-only labels back to `E&xit`,
  `Format...`, `Load &header file...` and the C++ menu paths.
- Added pure menu-path dispatch tests plus easy callbacks: drive detection,
  catalog export/print, mixer file load/save, recovery actions and help dialogs.
  Wavefix, sort, options and the disabled mixer-drive items report that they
  are not implemented yet where no Rust dialog/workflow exists.
- Copy-to-HD24 move buttons now load the C++ `up.gif` and `down.gif` images, with
  a GUI assertion that both buttons have images.

## Recorder peak display parity (this session)

- Fixed the LCD split: 7-segment digits follow `recorder::timecode()` while the
  2x16 character display uses `recorder::song_timecode()` for the song length.
- Added `PeakMode` (`NoHold`, `Momentary`, `Continuous`) in the control layer and
  routed `rec-peakmode` / `rec-peakclear` through the shared command path; both
  generated buttons enqueue the same commands as the socket API.
- Added C++-style timed LCD messages for peak mode, snapshot/restore after 30
  recorder polls, and gating so normal song-info refresh cannot overwrite them.
- Implemented per-track peak hold states: no hold, momentary hold (34 updates),
  continuous hold and explicit clear. `Peak clear` preserves the C++ quirk of
  advancing the mode counter without applying the new mode to tracks.
- Corrected VU rendering to match C++ `HD24TrackChannel::setval()`: the current
  signal lights only the contiguous bottom LEDs, while a held peak lights one
  extra LED at the top position instead of filling the whole strip.
- Added GUI tests for LCD song length, message cycling/restore, hold durations,
  peak clear, the C++ mode-counter divergence and single-LED peak rendering,
  plus parser tests for the two
  new socket commands.
- Backup before the VU peak fix:
  `backup/hd24tools_src_20261126_102442_before_vu_peak_fix.tgz`.

## Split collision preflight (this session)

- `hd24_rust/src/transfer.rs` now probes `Song00-` through `Song99-` names and
  their `_part1` variants before a non-overwrite transfer, matching the C++
  frontend's split-collision preflight.
- Duplicate song names in a multi-song export add the C++ `SongNN-` prefix to
  track filenames unless the template contains `<s#>`; single-song exports and
  explicit song-number templates stay unchanged.
- Added transfer tests for prefixed `_part1` collisions, duplicate-name prefixing
  and explicit `<s#>` templates. `with_context` now generates the timestamp once
  so planning and collision checking use the same basename.

## Write-protect checkbox callback (this session)

- Audited live UI widgets with no Rust callback outside the Mixer tab and chose
  the generated Project/Song `writeprotected` checkbox.
- `wire_callbacks()` now wires that widget to `update_song_write_protection()`,
  which mirrors C++ `cb_writeprotected_i` in `bin/ui_hd24connect.cxx:1172`:
  confirm the requested lock state, save on yes, and restore the checkbox on no.
- Added a GUI test that calls `do_callback()` with no catalog selected and checks
  that the checkbox resets to unchecked/disabled; it fails without the wiring.

## Project directory and Go locate callbacks (this session)

- Continued the non-Mixer callback audit and chose the generated Copy to PC
  `projectdir` input and Project/Song `button_golocatepoint` button.
- `wire_callbacks()` now wires `projectdir` to `update_project_dir_from_widget()`,
  which mirrors C++ `cb_projectdir_i` in `bin/ui_hd24connect.cxx:2056`: append the
  platform separator and remember the directory for the next launch.
- Directory normalization lives in `hd24_rust/src/lib.rs` as
  `normalize_directory_path` so pure logic is covered by CLI/no-default tests;
  only widget callback tests need the GUI feature.
- `wire_callbacks()` now wires `button_golocatepoint` to `go_to_locate_point()`,
  which mirrors C++ `cb_button_golocatepoint_i` in `bin/ui_hd24connect.cxx:1201`:
  seek the selected locate point through the existing recorder/playback command
  path. The button is active only for a selected song.
- Added GUI tests for both callbacks, plus preference and normalization tests.

## New song track label (this session)

- Removed the stray backslash from the generated New song `numtracks` label in
  `hd24_rust/ui/fluid/dialog_newsong.fl`; it now matches C++ `# of Tracks:` from
  `src/frontend/dialog_newsong.cxx:353`.
- Extended `new_song_dialog_matches_fluid_layout` with a label assertion so the
  generated FLUID label cannot regress.
- Backup before this change:
  `backup/hd24_rust_src_20261126_164212_before_newsong_tracks_label.tgz`.

## Print catalog parity (this session)

- `MenuAction::PrintCatalog` now generates the C++ catalog timestamp line and
  trailing form feed, writes the document to a unique temp file, invokes `lp`
  (`print` on Windows) without a shell, removes the file and shows only non-empty
  printer output.
- The unique temp file replaces C++'s fixed `_hd24cat.txt` so an existing file is
  not overwritten; the printed document is otherwise the same.
- Added tests for document layout, C++ `%a %Y-%m-%d %H:%M:%S %Z` timestamp format,
  command output capture and temp-file cleanup.
- Backup before this change:
  `backup/hd24_rust_src_20261126_165347_before_print_catalog.tgz`.

## Song sorting and options dialog (this session)

- `MenuAction::SortSongs` now calls `sort_project_songs` on the selected
  project. The sort is stable, case-sensitive and byte-wise like C++
  `hd24project::sort()`, permutes only song sector pointers and leaves the
  last-song pointer untouched.
- `MenuAction::Options` now opens a generated Catalog/Transfers/Safety dialog
  matching `src/frontend/dialog_options.fl`, with a corrected `Song size:` label
  where C++ duplicates `Locate points:`.
- Options persist `filenameformat`, `catalog_locpoints` and `catalog_songsize`
  in FLTK preferences. The output template is applied to Copy to PC. Catalog
  display uses locate-point and song-size choices; export and print use only the
  locate-point choice, matching C++.
- Deliberate deviation: `safety_fstmode` is stored under its own preference key.
  C++ reads and writes the locate-point key for this control by mistake.
- Added sorting, settings round-trip, dialog layout, filename sanitization and
  catalog-option rendering tests.
- Backup before this change:
  `backup/hd24_rust_src_20261126_170641_before_sort_and_options.tgz`.

## Recorder controls and solo/mute parity (this session)

- Arm buttons use a two-second hold: a release before the hold toggles one
  track, while a completed hold arms or clears the inclusive range from the last
  clicked arm button to the held track. The later release sends no second
  command, and range endpoints use the non-pressed `button_small_range.gif`
  highlight.
- The REC button image stays up when tracks are armed, matching C++; only the
  per-track record LEDs follow arm state. Jog wheel seeking now uses pointer
  deltas from every event, so the first drag does not jump.
- Recorder tab solo/mute buttons toggle only their own up/down GIFs and values.
  They no longer send `mix-solo`/`mix-mute`, mutate shared mixer state, or
  update Mixer tab visuals. `mix-solo`/`mix-mute` continue to drive shared mixer
  state and Mixer tab button images/values.
- Added tests for hold timing, range endpoint visuals, no duplicate command on
  release, jog pointer tracking and recorder solo/mute isolation.
- Backup before this change:
  `backup/hd24_rust_src_20261126_183305_before_recorder_controls.tgz`.

## Verification

- `cargo test --no-default-features`: pass, **354 tests**:
  - 315 library tests (including SMPTE, AIFF, audio-writer, PCM, WAV, import,
    raw track write, erase/silence, format-consistency, expanded transfer,
    split-collision preflight, locate-point mutation, song sorting, catalog
    options, recorder arm-range logic, playback, audio-backend, FST
    checksum/commit, open-mode fallback, forced-open and header-overlay tests)
  - 7 `hd24bin2syx`, 6 `hd24create`, 4 `hd24hexview`, 6 `hd24info`,
    6 `hd24syx2bin`, 10 `hd24towav`
- `cargo test -- --test-threads=1` with default GUI features: pass, **516 tests**,
  including 162 `hd24connect` tests.
- `make check`: pass (`cargo fmt --check` and `cargo clippy --all-targets -- -D
  warnings`).
- `cargo clippy --all-targets --no-default-features -- -D warnings`: clean.
- Production source contains no `unwrap()` or `expect()` calls.
- `make all MODE=debug`: pass, installs `hd24_rust/bin/hd24connect`.
- GUI smoke test: `timeout 3 ./bin/hd24connect --dev=../images/longliverec.h24`
  stayed running until the timeout (exit 124), with no stderr output.
- Control-socket smoke test: `tab project/song` selected the tab and `state`
  reported `tab=Project/Song`, `tab_visible=true`, `project=1`, `song=1`,
  `projects=4`, `songs=5`; a screenshot confirmed the content was visible.
- Volume- and project-rename tests compare mutated metadata sectors with
  reference images formatted directly with the new names; the song-rename test
  uses a copied fixture. Create/delete tests verify project lists, song pointers,
  song usage bits and superblock song counts.
- Added `set_song_length` with whole-cluster allocation, optional silence,
  allocation-table rewriting, drive-usage checksum updates and superblock
  free-cluster updates. Tests cover normal and high-rate geometry, live-recovery
  length rounding, zeroing without word swaps, shrink/out-of-space rejection,
  read-only sources and invalid indices.
- Added transfer progress/cancellation parity:
  - `hd24_rust/src/progress.rs` provides `TransferProgress::percent()` and an
    `Arc<AtomicBool>`-backed `TransferController`.
  - `copy_to_pc_with_progress` and `import_track_list_with_progress` keep the
    original APIs as thin wrappers and emit byte-based progress during writes.
  - Low-level audio block writers call `TransferMonitor::check()` before work
    and `advance()` after each block, so cancelled transfers stop between blocks
    and files with `TransferError::Cancelled` / `ImportError::Cancelled`.
  - `hd24connect` shows the generated **Cancel** button only while a transfer
    is active, disables both transfer start buttons, calls `app::check()` from
    the progress callback and updates status/snapshot fields.
  - The control socket accepts `transfer-cancel`, cancels immediately in the
    socket thread and reports `transfer_running`, `transfer_percent` and
    `transfer_cancelled` in `state`.
  - Tests cover progress percentages, pre-cancelled transfers, cancellation
    during Copy to PC and batch import, GUI Cancel wiring and socket forwarding.
- Copy-to-PC collision checks cover prefixed `_part1` files, duplicate song
  prefixing and explicit `<s#>` templates; overwrite=true leaves conflicting
  prefixed files untouched.
- `hd24connect --help` and invalid-argument handling verified.

## Important UI decisions

- Use FLTK initially, but keep the GUI as a thin view over library models.
- `DriveCatalog` is the reusable model for both FLTK and a future HTML UI.
- The Drive and Project/Song views allow only metadata writes: rename and empty
  project/song create/delete. Do not enable recorded-audio writes until their P3
  allocation support exists.
- Recorder and Mixer views own state models and drive realtime playback through
  the audio backend abstraction, but they do not alter exported mixdowns.
- FLUID layouts are sanitized UI-only `.fl` files; C++ callbacks and custom
  widget classes are ported separately in Rust, never compiled as C++.
- Main window remains 605x530 to match the C++ UI. Recorder arm/solo/mute
  columns use `x = 23 + 15*bank + (track-1)*23`, while the visual LED strips use
  `x = 16 + 15*bank + (track-1)*23` relative to the channel canvas and LED frames
  at x+10. This fits three 8-track banks plus two dB meters inside the 595px
  canvas while aligning LED columns with their track numbers.
- C++ is the source of truth for UI structure and labels unless a bug is found;
  document any deliberate deviation in this file and in `hd24_rust/README.md`.
- Do not take liberties with display content or layout: reproduce exactly what
  the C++ frontend shows (widget geometry, images, LCD text, timecode format).
  In particular the recorder LCD must show the C++ `song()` strings
  (`    No Song     ` / `    Selected    ` or `S<id>:\<name>` plus duration /
  protect / track count), never invented labels such as "HD24 RUST" or
  "STOP/PLAY/PAUSE".
- The Project/Song tab has no **Lengthen...** or **Recover Orphans...** buttons;
  those Rust additions clashed with the FLUID layout. Lengthening remains a
  control-socket operation, and orphan appending is automatic in C++ when a song
  with an unexpected end is selected.
- Drive safety uses plain round buttons with callbacks that set both values,
  matching `fswriteenabled(bool)` in `src/frontend/ui_hd24connect.fl:204-228`.
- Use `hd24_rust/tools/ui_visual_check.py` for numeric screenshot checks when
  comparing C++ and Rust UI geometry; it reports colored-run spans, centers and
  pitches, exact RGB row/column runs, and alpha-aware GIF template matches.
  Coordinates are relative to its optional `--crop`, and docs are in
  `hd24_rust/README.md`.
- `reference_screenshot_geometry_fits_main_window` asserts that recorder
  LED/button columns retain the C++-derived pitches and offsets, and that mixer
  fader centers match the screenshot's 23px pitch exactly. It also checks
  that each LED frame is a sibling of the other canvas widgets,
  preventing the nested-offset overlap that hid tracks 1-23. Recorder LED strips
  are checked against the 615px C++ reference-screenshot envelope; the mixer
  strips remain inside the 605x530 main window.
- `recorder_visual_scale_clears_tab_header` asserts the recorder page is shifted
  40px down and that the full `CLIP`..`INP` scale sits inside the VU display.
- Mixer visual widget IDs are zero-based; `sync_mixer()` uses the same IDs as the
  callback setters, so channel 0 is `mixer_visual_*_00`. `sync_mixer()` previously
  wrote `_01`..`_24`, which made selection/state highlights appear one channel to
  the right; `mixer_channel_callbacks_target_their_own_channel()` now locks the
  ID base for select, fader and solo callbacks.
- Channel and master faders now set `Align::Center` before attaching `fader.gif`,
  matching the C++ `FL_ALIGN_CENTER`. The Rust default was `Align::Bottom`, which
  pinned the image at value 0 instead of moving it with the slider handle.
- `hd24_rust/ui/fluid/ui_mixer.fl` uses the manual-screenshot 23px pitch
  (`x = 17 + 23*track`), and `rust_fluid_mixer_strips_use_screenshot_pitch()`
  parses the FLUID source directly so it cannot drift from the Rust geometry.
- Resolved Mixer click-offset issue: widgets used FLUID's 20px pitch while the
  manual screenshots use 23px. Rust now uses `MIXER_STRIP_PITCH=23`, and approved
  pointer probing with the mixer unbypassed hit the expected 0-based channels.
  Synthetic pointer permission has been withdrawn; use read-only inspection only.
- The C++ global mixer bypass defaults to enabled (`data->bypass=1` and bypass
  button `value 1`), so `Snapshot::default().mixer_bypass` is now `true`.
- Use bundled FLTK. System FLTK 1.3.8 is incompatible with fltk-rs 1.5.
- `hd24connect` auto-detects drives when no path is given; otherwise accepts
  `--dev=<path>` or a positional path.
- UI commands from the control socket are applied on the FLTK thread. They are
  asynchronous, so tests poll `state` for the resulting snapshot.
- Metadata writes only touch drive-info, project-info, song-info, song-usage or
  superblock fields. Writable raw/smart images and block devices opened in
  Read/write mode are allowed; failed device write opens retry read-only. Songs
  or projects that still contain audio are never deleted by these operations.

## Solo/mute artwork and tab synchronization (this session)

- Deliberate deviation: Recorder solo/mute clicks now mutate shared mixer state
  and synchronize both tabs. Current C++ recorder handlers have the mixer calls
  commented out, but the Rust version intentionally keeps the views in sync.
- `button_solo.gif` and `button_mute.gif` are the off artwork;
  `button_solo_dn.gif` and `button_mute_dn.gif` are the on artwork. While the
  mixer is bypassed both tabs show off artwork, and the disabled Mixer buttons
  use off artwork for the deimage as well as the image.
- Added pure `toggle_artwork()` coverage plus GUI tests for bypassed/off/on
  artwork, active state, and synchronization between Recorder and Mixer tabs.
- Backup before this change:
  `hd24_rust/backup/src_cargo_20261127_102120_before_solo_mute_tests.tgz`.

## GUI event-loop regression coverage (this session)

- Audited the jhurlbut fork's macOS busy-loop fix against the Rust port. The
  playback timer uses `app::add_timeout3`/`repeat_timeout3` at 0.03 s and the
  main loop is blocking `app::wait()`, so no production change was needed.
- Added two regression tests in `hd24_rust/src/bin/hd24connect/tests.rs`: one
  guards the timer refresh path from `app::check()`/`app::wait()`, and one
  verifies a due FLTK timeout stays undispatched until `app::check()` runs.
- Confirmed both tests fail when `app::check()` is temporarily injected into
  `sync_playback_position()`; the injection was reverted and the source diff
  against the backup is empty.
- Backup before this change:
  `hd24_rust/backup/src_cargo_20261127_171716_before_gui_busyloop_regression.tgz`.

## Windows DLL loading and cross-platform checks (this session)

- Replaced direct POSIX dynamic loading in `hd24_rust/src/audio_backend.rs`
  with wrappers: `dlopen`/`dlsym`/`dlclose` on Unix and `LoadLibraryA`/
  `GetProcAddress`/`FreeLibrary` on x86_64 Windows.
- Added portable loader tests; the Windows kernel32 lookup test is gated for
  native execution. Local tests pass and both x86_64 Windows and macOS
  no-default-feature cross-checks finish with zero warnings.
- Gated the Unix-only seek-size helper and tests so Windows builds stay clean.
- Updated `hd24_rust/README.md` and `RUST_TODO.md`.
- Backup before this change:
  `hd24_rust/backup/src_cargo_20261128_143743.tgz`.

## Superblock cluster-word formatter fix (this session)

- Fixed the superblock offset `0x40` calculation in `hd24_rust/src/format.rs`
  and in both C++ copies of `hd24fs::useinternalboot()`.
- The calculation now uses `ceil(allocatableaudioblocks / (32 * blockspercluster))`;
  the old code subtracted an audio-block remainder from a sector count.
- Added Rust regressions for the `example.h24` (`0x6e3`) and
  `longliverec.h24` (`0x42f`) geometries and corrected the 40 GiB expectation
  to `1120`.
- Updated `BUGS.txt` and `doc/ADATFS_corrected.txt`.
- Created `images/weekend_corrected.h24` from `images/weekend.h24`; the offset
  `0x40` value is already the corrected `0x29`, so the verified copy is
  byte-identical and the original image was left untouched.
- Backup before this change: `backup/src_cargo_20261128_150458.tgz`.

## Control socket CopyFormat fix (this session)

- `Command::CopyFormat` now carries the full `CopyFormat` enum instead of a
  bit-depth `u16`.
- `copy-format` keeps `16`, `24` and `32` as WAV mono aliases and also accepts
  canonical `<format>_<bits>_<channels>` names such as `aiff_24_stereo`.
- `state` reports `copy_format=<canonical-name>` instead of dropping stereo,
  multi and AIFF choices.
- Added parser, canonical-name round-trip, snapshot rendering and GUI state
  tests.
- The full GUI suite exposed a stale-snapshot issue that the name-filtered
  `copy` run missed; `Command::CopyFormat` now refreshes the snapshot and is
  covered by `copy_format_command_updates_snapshot`.
- Backup before this change:
  `backup/src_cargo_20261128_151930_before_copyformat_socket.tgz`.

## Port scope decisions (this session)

- Moved `hd24_rust/src/main.rs` to `hd24_rust/examples/describe_image.rs`; run it
  with `cargo run --example describe_image -- <device|image>`.
- Removed the stale `src/main.rs` install rule from `hd24_rust/Makefile`.
- Marked the manually created C++ Windows installer in `src/installer/setup.cpp`
  out of scope for the Rust port; modern Windows packaging tools are a better
  fit.
- Updated `hd24_rust/README.md` and `RUST_TODO.md` for these decisions.
- Added root `.gitignore` entries for Rust build/test outputs, generated firmware
  analysis, and local recovery artifacts; tracked fixtures remain tracked.

## Track slip and arm-state fix (this session)

- Added `TRACK_SLIP_LIMIT_MS`, `track_slip_rate`, `track_slip_limit`,
  `physical_track_slot` and `SongEntry::track_slip` in `src/fst/song_entry.rs`.
- Added `set_song_track_slip` with read/write gating, write-protect checks,
  one-based track validation, signed clamping and paired high-rate slot writes.
- `SongCatalog` now carries one signed slip per logical track and exposes the
  effective sample rate; GUI dropdown labels show milliseconds and samples.
- Added a FLUID-generated modal track-slip dialog accepting signed samples or
  milliseconds; OK writes the canonical sample offset and refreshes the catalog.
- Added `track-slip <track> <samples>` to the control socket and `track_slips`
  to `state`; documented both in `hd24_rust/socket_api.md`.
- `SongWampleSource::read_sample()` shifts the song cursor by each track's slip,
  so playback reads earlier/later samples and returns silence past either end.
- Added sine-wave phase tests, mutation/metadata tests, socket tests and GUI
  integration tests for dropdown labels, dialog controls and socket writes.
- Fixed recorder arm buttons being reset by the playback timer sync; arming
  commands now synchronize from the recorder state rather than stale renderer UI.
- Fixed a playback cache-thrash regression when a slipped track crossed an audio
  block boundary: `SongWampleSource::read_sample()` now anchors the block ring to
  the song cursor before reading the shifted block, so both directions of slip
  reuse the cached neighbour blocks instead of rereading sectors every frame.
- Fixed track-slip edits stopping playback or resetting the song cursor. Edits now
  apply to the running renderer immediately; while the transport is playing, the
  song metadata write is queued and flushed on Stop via `flush_pending_track_slips`.
  Snapshot `track_slips` and dropdown labels show pending values immediately.
- Added `PlaybackRenderer::set_track_slip` and `WampleSource::set_track_slip` so a
  live edit updates `SongEntry::track_slips` without reopening or stopping audio.
- Aligned the track-slip row with the 5-pixel gap between Song name and Number of
  tracks; the Edit button stays level with the dropdown.
- Added `-`, Reset and `+` buttons beside the track-slip dropdown. `-`/`+` step by
  the effective sample rate / 4000 samples, clamp to the ADATFS +/-170 ms range and
  repeat every fifth second while held; Reset sets the selected track to zero.
- Added a TODO to ignore track-slip edits while recording is active once recording
  is supported; recording is not currently implemented.
- Verified track-slip spacing, live playback/cursor preservation, deferred writes,
  live renderer slip changes, and step/clamp/hold/reset GUI behavior with focused
  tests.
- Temporary release benchmarks (removed) measured 192000 frames of 24-track render
  at 425 ms with EQ and 412 ms without, about 10% of one core; the remaining
  PortAudio CPU pegging is more likely in the UI timer/snapshot path or driver.
- Verified with `cargo fmt --all`, `./tools/test.sh`, `cargo build`, `make check`,
  `git diff --check`, and a production `unwrap`/`expect` scan with zero hits. The
  final full suite passed with 194 hd24connect tests plus all library and binary
  test groups green.
- Backups before these changes:
  `backup/hd24_rust_20261128_165939.tgz`,
  `backup/hd24_rust_20261128_185207_before_slip_cache_fix.tgz`,
  `backup/hd24_rust_20261128_190542_before_live_slip_edit.tgz`, and
  `backup/hd24_rust_20261128_191819_before_slip_step_buttons.tgz`.

## Input-monitoring playback sync (this session)

- Fixed **ALL IN** and **AUTO IN** reverting during playback: the 30 ms timer
  copies renderer state back to the recorder UI, but input-flag commands did not
  copy UI state into the renderer. The flags now travel both ways, including when
  playback starts, so button values, input LEDs and the socket snapshot stay set.
- `PlaybackRenderer` now implements `AudioSource::all_input()` from its recorder
  state, so the JACK callback actually monitors input buffers when **ALL IN** is
  on instead of always reading the trait default.
- Added GUI tests that click/drive both flags while a playback session is running
  and check state, widget value, snapshot and renderer state after a timer sync,
  plus a JACK unit test for the `all_input()` report.
- Verified with `cargo fmt --check`, `make check` and the full single-threaded
  `./tools/test.sh` suite (618 tests) with no failures.
- Backup before this change:
  `hd24_rust/backup/src_cargo_20261128_222045_before_input_toggle_stick.tgz`.

## Safety / backup

- Latest workspace-level source backup is:
  `backup/hd24_rust_src_20261126_143449.tgz`
- Latest backup before the cluster-word formatter fix is:
  `backup/src_cargo_20261128_150458.tgz`
- Latest backup before FST checksum/backup work is:
  `backup/src_cargo_20261127_144229_before_fst_backup.tgz`
- Latest backup before JACK work is:
  `backup/pre_jack_20261128_092017.tar.gz`
- Latest backup before the SMPTE generator work is:
  `hd24_rust/backup/20261125_091412_before_smpte_generator.tgz`
- Latest backup before export-parity work is:
  `hd24_rust/backup/20261125_144600_before_export_parity.tgz`
- That backup includes the control socket parser/defaults, metadata mutations,
  `set_song_length`, the control-socket lengthening command, Drive
  **New Image...**, save-image, format-image, Copy to PC, block-aligned
  splitting, stereo mixdown, the Recorder/Mixer foundations, the unknown-length
  audio clamp, `build.rs`, the five sanitized FLUID files including the New Song
  dialog, the wired Recorder/Mixer FLUID layouts with Rust custom controls and
  GIF resources, C++-matching recorder x-positions/LCD GIF mapping/dB scale,
  the screenshot geometry checker, the alignment regression tests, the
  FLUID-matching Project/Song and Drive safety fixes, and the UI docs.
- Future source backups must also include `hd24_rust/tools` and the UI docs, for
  example with:
  `tar -czf backup/hd24_rust_src_<stamp>.tgz hd24_rust/src hd24_rust/Cargo.toml hd24_rust/Cargo.lock hd24_rust/build.rs hd24_rust/ui hd24_rust/tools STATUS.md RUST_TODO.md hd24_rust/README.md`

## Next immediate steps

1. Add realtime recording and EQ DSP, then connect Mixer state to exported
   mixdowns and replace placeholder meters with real peak/RMS values. When
   recording exists, apply the TODO in `set_track_slip` so track-slip settings are
   ignored while the record button is active.
2. Keep refining estimated progress for unusual export formats.
3. Profile the 30 ms `sync_playback_position`/`update_snapshot` path and the
   PortAudio callback if release CPU remains pegged; the render loop itself is
   about 10% of one core.
4. Add a waveform-based visual track-slip editor as described in `IDEAS.md`.

## Relevant files

- `hd24_rust/src/smpte.rs`
- `hd24_rust/src/smpte/tests.rs`
- `hd24_rust/src/audio_backend.rs`
- `hd24_rust/src/audio_backend/tests.rs`
- `hd24_rust/src/playback.rs`
- `hd24_rust/src/playback/tests.rs`
- `hd24_rust/src/aiff.rs`
- `hd24_rust/src/aiff/tests.rs`
- `hd24_rust/src/audio_writer.rs`
- `hd24_rust/src/audio_writer/tests.rs`
- `hd24_rust/src/mixer.rs`
- `hd24_rust/src/mixer/tests.rs`
- `hd24_rust/src/recorder.rs`
- `hd24_rust/src/recorder/tests.rs`
- `hd24_rust/src/transfer.rs`
- `hd24_rust/src/transfer/tests.rs`
- `hd24_rust/src/progress.rs`
- `hd24_rust/src/progress/tests.rs`
- `hd24_rust/src/import.rs`
- `hd24_rust/src/import/tests.rs`
- `hd24_rust/src/audio.rs`
- `hd24_rust/src/catalog.rs`
- `hd24_rust/src/catalog/tests.rs`
- `hd24_rust/src/image.rs`
- `hd24_rust/src/image/tests.rs`
- `hd24_rust/src/header.rs`
- `hd24_rust/src/header/tests.rs`
- `hd24_rust/src/mutation.rs`
- `hd24_rust/src/mutation/tests.rs`
- `hd24_rust/build.rs`
- `hd24_rust/ui/fluid/`
- `hd24_rust/src/bin/hd24connect.rs`
- `hd24_rust/src/bin/hd24connect/control.rs`
- `hd24_rust/src/bin/hd24connect/control/tests.rs`
- `hd24_rust/src/bin/hd24connect/fluid_setup.rs`
- `hd24_rust/src/bin/hd24connect/fluid_ui.rs`
- `hd24_rust/src/bin/hd24connect/track_slip_edit.rs`
- `hd24_rust/src/bin/hd24connect/track_slip_edit/tests.rs`
- `hd24_rust/ui/fluid/dialog_trackslip.fl`
- `hd24_rust/src/bin/hd24connect/mixer.rs`
- `hd24_rust/src/bin/hd24connect/new_song.rs`
- `hd24_rust/src/bin/hd24connect/recorder.rs`
- `hd24_rust/src/bin/hd24connect/tests.rs`
- `hd24_rust/src/lib.rs`
- `hd24_rust/Cargo.toml`
- `hd24_rust/Makefile`
- `hd24_rust/README.md`
- `hd24_rust/socket_api.md`
- `RUST_TODO.md`
- `BUGS.txt`
- `doc/ADATFS_corrected.txt`
- `hd24_rust/src/format.rs`
- `hd24_rust/src/tests.rs`
- `src/lib/hd24fs.cpp`
- `hd24tools-code/src/lib/hd24fs.cpp`
- C++ UI references:
  - `src/frontend/ui_hd24connect.cxx`
  - `src/frontend/ui_hd24connect.h`
  - `src/frontend/ui_hd24connect.fl`
  - `src/frontend/ui_recorder.cxx`
  - `src/frontend/ui_recorder.fl`
  - `src/frontend/hd24connect.cpp`
