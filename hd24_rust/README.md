# hd24_rust

Rust implementation of the HD24tools command-line tools and an incremental
FLTK GUI port. It reads Alesis HD24 drives, raw drive images and sparse smart
drive images through one `SectorSource` abstraction.

The Rust port is an incremental replacement for the C++ tools. The working plan
and current status live in `../RUST_TODO.md`. Format details are in
`../doc/ADATFS.txt` and `../doc/smart_drive_images.txt`.

## Safety rules

- Drive Safety defaults to Read only. Select Read/write in `hd24connect` to
  permit writes to images and block devices; a failed read/write device open
  retries read-only.
- `hd24hexview` only persists writes when `--expert` is given.
- Word swapping applies to FST metadata only. Audio data is never word-swapped.
- `hd24create` refuses to overwrite an existing file unless `--force` is given.
- Examples use drive images; physical devices are opened only by explicit user
  action and are not used by automated tests.

## Build and test

```sh
cargo build
cargo build --features gui --bin hd24connect
cargo test --features gui
cargo clippy --all-targets --features gui -- -D warnings
cargo fmt --check
```

The GUI feature is enabled by default and `hd24connect` is the default binary,
so `cargo run` launches the GUI. Use `cargo run --bin hd24info -- ...` for a
specific CLI tool. The GUI uses the bundled FLTK build, so the first GUI build
compiles FLTK and takes longer than the CLI-only build.

The Makefile builds all release binaries into `bin/`, including `hd24connect`:

```sh
make all
make all MODE=debug
make all GUI=0      # CLI-only build
make check
make test
make clean
```

`make test` uses `xvfb-run` when available, so GUI tests do not blink or steal
focus. When `xvfb-run` or `xauth` is unavailable it falls back to plain
`cargo test`; set `HD24_RUST_TEST_NO_XVFB=1` to force the fallback.

## Tools

### hd24connect

FLTK frontend prototype. The **Drive** and **Project/Song** tabs include safe
metadata/image actions, **Copy to PC** exports selected tracks to WAV or AIFF
(mono, stereo or multi-channel), and the **Recorder** and **Mixer** tabs expose
transport/mixer state, live stereo playback, control commands and an offline
mixdown preview.

The main window shell, Drive, Project/Song, Copy to PC, Recorder, Mixer and New
Song dialog layouts are generated from sanitized FLUID `.fl` files by `build.rs`
using `fl2rust`; the original C++ `.fl` files remain references. FLUID emits tab groups
hidden and selects `tabDrive` with `Tabs->value(tabDrive)`; the Rust port mirrors
that with `Tabs::set_value`. FLTK's current group is cleared before and after
generating each FLUID layout so the main window remains top-level and the tabs
attach to it. The generated From/To dialog is available from the Copy to PC
**Range...** button. The stripped custom C++ widget classes in the Recorder and
Mixer layouts are replaced with Rust-built controls (channel fader/pan/mute/solo,
master fader/MONO, transport buttons, 7-segment frames, arm buttons, scrub wheel,
locate/loop controls, peak-driven per-channel level LEDs, LCD matrix display
and 7-segment timecode); GIF resources live in `hd24_rust/ui/images`. Mixer
channel/master strips follow the manual screenshots at a 23px mixer channel pitch;
the sanitized `ui/fluid/ui_mixer.fl` carries the same `17 + 23*track` geometry,
with 1-based track numbers on the mute buttons and a separate visible label frame
below each mute button as in C++. Mixer visual channel IDs are zero-based
(`mixer_visual_*_00` .. `mixer_visual_*_23`), matching the callbacks and `sync_mixer()`.
Channel and master faders use `Align::Center` for `fader.gif`, matching the C++
`FL_ALIGN_CENTER`; otherwise FLTK draws the image at the bottom of the slider instead of on the moving handle. A `FlatBox` frame matches C++ nice-slider construction and clears the strip behind the GIF, so moving a fader leaves no stale pixels.
The Bypass Mixer toggle activates and deactivates the generated channel and EQ groups as in C++. Channel strips start with per-channel bypass off, so clearing Bypass Mixer makes faders, pan and EQ active. Bypassed channels copy the mono sample at half level to both outputs without pan attenuation, matching C++ `getsample()`; neutral faders and disabled EQ therefore keep the same level across the toggle.
Mixer content is shifted down 49px via `MIXER_Y_OFFSET` so Bypass Mixer clears the tab header; geometry tests follow that offset.
Pan and EQ dials use anchored vertical dragging derived from generated `WidgetPDial.cxx`: the initial click only anchors, and dragging changes the value without a jump. The custom handler runs before FLTK's built-in dial handler so `Push` cannot change the value. FLUID still supplies the dial widgets and geometry.
Hidden bridge widgets keep the existing control-socket IDs, while most visual
widgets use `recorder_visual_*` / `mixer_visual_*` IDs synchronized from `refresh()`.
The Copy to PC track-number boxes use `copy_track_led_*` IDs.
Transport, loop, arm and channel-selection GIFs follow the shared command state
for both socket commands and UI clicks. Solo/mute values and GIFs follow shared
mixer state on both Mixer and Recorder tabs. While the mixer is bypassed, both
tabs keep the current solo/mute artwork and only the Mixer tab buttons are
inactive, matching the C++ image-button draw path; the `*_dn.gif` artwork lights
whenever the shared flag is on.
Recorder VU meters are ten LED boxes per channel plus the arm `recled`; the arm
LED follows arm state, and the current signal lights the contiguous bottom LEDs
from the C++ amplitude thresholds. Peak hold adds only one sticky LED at the
held top position while the lower LEDs keep following the signal, matching C++.
The C++ dB scale (`-60 -48 -36 -24 -15 -9 -6 -3 -1 CLIP`)
and `REC`/`INP` labels are drawn in the track-info gaps. The 24 LED strips form
three banks of eight at `x = 27 + 15*bank + (track-1)*23` relative to the canvas,
with dB meters at x=202 and x=401; arm/solo/mute buttons keep the C++ x-positions.
Visual children are placed directly in the canvas because nested group offsets
were not applied to the generated custom-widget children. The recorder page is
shifted 40px down to clear the tab header and match the C++ black margin above
`CLIP`. Mixer meters are C++-style two-pixel green/black line bars on the C++ gray
channel background, driven by post-EQ, post-fader, pre-pan channel peaks on a 60 dB
scale; bypassed channels read zero while master meters still follow output. Unchanged
meter values skip redraw, so idle playback updates do not make every meter blink. LRC images are
drawn as button backdrops,
centered in the button box. The LCD writes C++ control bytes and maps bytes 1-4
to the named write-protect, write-enable and arrow GIFs. The 7-segment timecode
follows the playhead, while the LCD status line shows the selected song's total
length, as in C++. Peak mode temporarily replaces the LCD with the C++ "No",
"Momentary" or "Continuous" message and restores the song info after 30 recorder
polls.
Recorder arm buttons follow C++ static button images and blinking record LEDs;
the arm dot arms or clears all logical tracks. Releasing an arm button before the
two-second hold toggles one track. Once the hold completes, it immediately arms
or clears the inclusive range from the last clicked arm button to the held track,
and the later release sends no second command. Arming is inferred when the held
track is unarmed and clearing when it is armed; the last range endpoints use the
non-pressed `button_small_range.gif` highlight, and buttons return to the up
state. Arming does not change the REC button, matching C++; the REC button is a
single-click Record Ready/manual punch control whose artwork remains a local
toggle, and only the per-track record LEDs follow arm state. The jog wheel seeks 300 wamples per
pixel of horizontal drag, clamped to the song bounds. The **AUTO IN** and
**ALL IN** buttons independently drive the C++ input-monitoring matrix and
per-track input LEDs. Both flags are carried into the live playback renderer when
playback starts and whenever they change, so the button state survives the 30 ms
position sync and **ALL IN** switches JACK dry outputs to monitor inputs.
Recorder solo/mute buttons change shared mixer state and
update both tabs, a deliberate deviation from the current C++ handlers where the
mixer calls are commented out. `mix-solo` and `mix-mute` use the same shared
state, so socket commands and UI clicks cannot leave the tabs out of sync.

Display content and layout must follow the C++ frontend exactly; do not invent
labels or rearrange widgets. C++ is the source of truth unless a bug is found,
and deliberate deviations must be documented in `STATUS.md`. The Project/Song
tab therefore has no **Lengthen...** or **Recover Orphans...** buttons; the
control socket still exposes song lengthening, and C++ appends orphan clusters
automatically when a song with an unexpected end is selected. The generated
FLUID song write-protect checkbox is wired to the C++-parity callback: it is
enabled only when a song is selected, asks the C++ confirmation text, saves the
lock bit and restores the checkbox when cancelled. The generated **Go** locate
button is wired to the selected locate point and is enabled only when a song is
selected. The generated **Edit...** button opens a C++-style modal dialog for
locate points 0-24: hours/minutes/seconds, frame/sample/hundredth subseconds,
an eight-byte name and, for loop start/end, the export-range checkbox. It is
disabled for the virtual `END` point, and OK writes both name and position into
the song metadata. The generated track-slip dropdown and **Edit...** button are a
deliberate Rust-only extension below **Go**, with write-protect and recovery
messages shifted down to make room. The dropdown lists one entry per logical
track with signed milliseconds and sample offset. **Edit...** opens a modal dialog
accepting signed samples or milliseconds; OK applies the canonical sample offset,
clamped to the ADATFS +/-170 ms range, to playback immediately. The `-` and `+`
buttons step the selected track by one quarter millisecond (effective rate / 4000
samples), clamped to the same range; holding either button repeats every fifth
second. **Reset** sets the selected track to zero. If the transport is playing,
the song metadata write is deferred until the transport stops, so editing does not
stop playback or reset the cursor. At high sample rates the logical track's two
physical slots are updated together. The `track-slip` control socket command
applies the same change. The Copy to PC **Project directory** input appends the platform
separator when edited and restores the last used directory at startup. Drive
safety uses plain round buttons whose callbacks set both values, as in C++.
The recorder LCD reproduces the C++ `song()`
strings (`    No Song     ` / `    Selected    `, or `S<id>:\<name>` with
duration, write-protect and track count), and the timecode digits use the C++
`HH:MM:SS:FF` cursor format.
The Mixer tab's first channel mirrors `MixerChannelUI::make_window()`: round
select at (0,0,15,20), oval pan dial at (0,25,20,20), solo image toggle at
(0,48,20,15), mute image toggle at (0,65,20,15), a separate channel-number frame
below mute, `VerticalNice` fader at (0,92,18,128) and level meter at (18,93,4,132).
The meter is a `NoBox` percent widget whose custom draw uses the C++ 128px green
fill and black erase lines. Moving a fader, pan or master control updates the
control widgets without clearing live meter peaks, so channel VU meters do not
blink. The solo/mute toggles use the C++ up and down GIFs, and a test verifies
that all mixer GIFs are byte-identical to `src/frontend/images`. The channel
pitch is 23px, matching `MixerUI::init_gui()`.

UI geometry can be checked numerically from screenshots without viewing them by
using `tools/ui_visual_check.py` (requires Python 3 with `numpy` and `pillow`).
It reports colored-run spans, centers and pitches over a y band, exact RGB runs
along a row or column, and alpha-aware template matches for GIF buttons. All
reported coordinates are relative to the optional crop.

```sh
python3 tools/ui_visual_check.py /tmp/hd24_ref_recorder.png \
  --region leds:60,220 --region buttons:280,440
python3 tools/ui_visual_check.py /tmp/hd24_rust_recorder.png \
  --crop X,Y,W,H --row 120 --row 145 --min-run 4 --max-runs 30
python3 tools/ui_visual_check.py /tmp/hd24_rust_recorder.png \
  --crop X,Y,W,H --template ui/images/button_solo.gif \
  --threshold 0.97 --match-y0 120 --match-y1 150 --max-matches 30
```

`--merge-gap N` can join split color runs when a widget uses several bright
colors. The default is zero, which keeps raw segments separate and is usually
the clearest way to see a regular pitch.

The GUI regression test `reference_screenshot_geometry_fits_main_window` asserts
that recorder strips retain the C++-derived pitches and offsets and that mixer
fader centers match the screenshot's 23px pitch exactly. Mixer strips stay inside
the 605x530 window; recorder LED
strips are checked
against the 615px C++ reference-screenshot envelope and must be canvas siblings,
so all 24 track numbers remain visible. `recorder_visual_scale_clears_tab_header`
checks the page offset and the full dB scale:

```sh
cargo test --features gui --bin hd24connect \
  reference_screenshot_geometry_fits_main_window -- --test-threads=1
```

The single-channel mixer layout and image-resource tests can be run separately:

```sh
cargo test --features gui --bin hd24connect \
  mixer_first_channel_matches_cpp_single_channel -- --test-threads=1
cargo test --features gui --bin hd24connect \
  mixer_channel_image_resources_match_cpp_resources -- --test-threads=1
```

GUI-feature tests create real FLTK windows and may briefly appear on the
desktop; wrapping the command in `xvfb-run` is optional.

```sh
cargo run -- --dev=../images/longliverec.h24
cargo run -- ../images/longliverec.h24
cargo run -- --dev=recovered-drive.h24 --force --header=recovered.h24
```

With no path, `hd24connect` auto-detects attached HD24 drives on Linux, macOS
and Windows. Linux enumerates whole devices from `/sys/class/block`, covering
`/dev/sd*`, `/dev/hd*`, `/dev/nvme*`, `/dev/mmcblk*`, `/dev/vd*` and `/dev/xvd*`
across distributions; external USB drives, USB sticks and SD cards appear under
one of those names when the kernel exposes them as block devices. MTP-only
phones are not block devices and cannot be probed; phones in USB mass-storage
mode appear as `/dev/sd*`. macOS uses whole `/dev/diskN` nodes and Windows uses
`\\.\PhysicalDriveN` handles. Reading a physical drive on Windows requires
Administrator rights. If no valid drive is found, it reopens the last
successfully used drive image saved in FLTK preferences. This is a Rust-only extension beyond the C++ source of truth;
C++ remembers the last image directory rather than the exact image. If there is
no saved image or it can no longer be opened, the UI still opens and shows a
message; use File > Open drive image to select one. Drive Safety opens drives
read-only by default and opens them read/write after selecting the Drive tab
**Read/write** radio or sending `drive-safety on` to the control socket. It
shows volume/project/song metadata, provides a free-space
preview and lists locate points. The menu bar reproduces the C++ labels,
submenus, dividers and disabled items; easy callbacks cover drive detection,
catalog export and C++-style print, mixer file load/save and the help/recovery
dialogs. Print catalog writes a timestamped catalog with a trailing form feed to
a temporary file, sends it to `lp` (`print` on Windows), removes the file and
shows printer output only when it is non-empty. Some C++ workflows without a
Rust dialog report that they are not implemented yet.
The Drive tab can rename the volume label, create new sparse smart images,
save the current drive to a raw image, quick-format writable image files, save
a header file, load a header file and recover a song length from a power failure
into a temporary header. Loading a header overlays its leading metadata on the
current drive/image, so audio still comes from the selected source. Invalid
images and devices can be force-opened through the C++ warning prompts; forced
and header-overlaid sources are read-only recovery views even in Read/write
mode. `--force` and `--header=<path>` apply the same behavior at startup. The
Project/Song tab can rename projects and songs and
create/delete empty projects and songs. Its **New Song...** action opens the
generated C++-style dialog for name, hh/mm/ss/frames length, mode, rate and
track count, then creates the song and optionally applies the initial length.
Song lengthening with optional silence is available through the control socket
on a writable raw or smart image. Tools > Alter order of songs in project >
Sort Alphabetically sorts the selected project's song pointers by name, using
the C++ case-sensitive byte comparison and stable ordering. Tools > Options
opens the generated Catalog/Transfers/Safety dialog. Locate-point and song-size
choices affect the catalog pane, export and print use the locate-point choice as
in C++, and the output filename template is used by Copy to PC. The safety FST
choice is stored under its own preference key; C++ mistakenly reads and writes
the locate-point key. The Drive Safety choice is stored in
`drive_writeenabled` and permits physical drive writes only in Read/write mode.
Copy to PC reads audio read-only and writes WAV or AIFF files to a chosen
directory. Formats are WAV (16/24/32 bit), mono, WAV (24 bit), stereo/multi and
AIFF (24 bit), mono/stereo/multi. It honours the project/song selection, track
checkboxes, From/To locate points, an optional output rate stamp and filename
templates (`<pn>`, `<sn>`, `<p#>`, `<s#>`, `<t#>`, `<t#+off>`, `<vol>`, `<time>`).
The 24 track checkboxes come from FLUID, clustered below the track numbers with
a gap after every eight tracks. The `<time>` token uses UTC in Rust; C++ uses
local time. Large exports can be
split on audio-block boundaries into `_partN` files; the size limit is
approximate and counts output audio data, not container headers. Stereo and
multi exports interleave selected tracks into one file per group. Selecting
Mixer Left or Right writes one 32-bit float stereo `_mixdown.wav` per song with
the default mixer bypass (each mono sample is copied to both sides at half
amplitude). The custom rate stamp applies only to mono track files; mixdowns use
the source song's rate. Output directories are created when missing. The **Project directory** input
normalizes its trailing separator and persists the last used directory. Existing
files are not replaced without confirmation. Before a non-overwrite export the
library also probes `Song00-` through `Song99-` prefixed names and their
`_part1` variants, matching the C++ split-collision scan. When exporting a
project with duplicate song names, track files gain the C++ `SongNN-` prefix
unless the template already contains `<s#>`.
`copy_to_pc_with_progress` and `import_track_list_with_progress` add progress
callbacks and a shared `TransferController`; cancellation is checked between
audio blocks and files, and returns `TransferError::Cancelled` or
`ImportError::Cancelled` without claiming a partial transfer succeeded.
The library provides PC-to-HD24 import through `import_wav_to_track` and
`import_track_list`: it reads WAV and AIFF/AIFC files selected by container
content rather than file extension, supports PCM and IEEE-float samples, mixes
all source channels or selects one channel, lengthens the song with silenced
clusters and writes only the selected logical track. The preferred source is
24-bit audio at the song sample rate. A source-rate mismatch, non-24-bit input,
or multi-channel-to-mono conversion produces an `ImportWarning`; the
`*_with_warnings` variants pass it to a caller-supplied handler that returns
`true` for OK or `false` for Cancel, and batch imports collect every accepted
warning in `ImportListReport::warnings`. High-rate songs split each pair of
samples across the two physical track halves. The library also exposes
`erase_track`, `silence_track_wamples` and `stripe_smpte_track`, which zero one
logical track over the whole song or a wample range, or write a full-length
SMPTE/LTC signal to one track. The Copy-to-HD24 tab wires audio import and track
actions into that path, with C++ `up.gif` and `down.gif` icons on the list
movement buttons; `Erase` and `SMPTE` rows work without a source file, and SMPTE
striping uses the existing song length. There is no resampling: 16-bit input
shifts up 8 bits, 24-bit input is preserved, 32-bit input drops the low byte,
and IEEE-float input is scaled and clamped to signed 24-bit. AIFF and AIFC use
the `NONE` and `sowt` compression markers for big- and little-endian samples.
Active transfers report byte-based progress and can be cancelled from the
generated **Cancel** button or the control socket. The Recorder tab tracks
playhead, transport, loop points and arm flags, and `play` starts realtime
stereo playback from the selected song through the audio backend abstraction.
The first backend uses PortAudio's default output device with 512-frame float
buffers; tests use a null backend. JACK is compiled in on Linux and is the
preferred backend for the default `auto` selection when a JACK server is
reachable; `auto` falls back to PortAudio when JACK is absent or cannot be
started (for example, when real-time scheduling is unavailable). Use
`--audio-backend=<auto|null|portaudio|jack>` to override the selection; `jack`
is rejected on non-Linux builds, where it can be gated behind a future feature
flag. The JACK backend registers 24 dry track outputs (`output1`..`output24`),
24 monitor inputs (`input1`..`input24`) and stereo master outputs
(`master_out_L`/`master_out_R`). It follows JACK transport position and state,
writes pre-fader/pre-mixer dry audio to track outputs, copies monitor inputs to
the same outputs in all-input mode, and feeds the resulting tracks into the live
Mixer for master output. Play starts JACK transport from the song position on
both the initial Play and an existing session; real-JACK tests verify that
transport reaches rolling state and that stopping it leaves registered ports in
place. Stop rechecks JACK availability by trying to start a client, so enabling
or disabling a JACK server while stopped changes the backend used by the next
Play. If JACK cannot be activated with `auto` selection, Stop leaves no JACK
session and the next Play uses PortAudio instead. Stopping the JACK server
while playing invalidates the client through the JACK shutdown callback; the
process callback stops rendering and the next UI tick drops the session and
returns the recorder to Stopped. Play rechecks both availability and the requested
backend before reusing a session, so a stale JACK session is replaced by PortAudio
in `auto` mode and ignored when PortAudio or null was requested explicitly.
With armed tracks, or with ALL INPUT enabled, recorder meters follow live input
while stopped; the audio backend stays active for monitoring, outputs stay silent,
and playback does not advance.
JACK and PortAudio are loaded at runtime with
`dlopen` on Unix and `LoadLibraryA` on Windows, so no link-time audio-library
dependency is required.
Playback reads song audio through the same
library song/audio code as export, reads each full HD24 audio block once and
keeps the previous/current/next blocks centred on the playhead in a four-slot
ring. Entering a cached neighbour rotates the ring and reads only the new outer
block from the spare slot, so the playhead always has about 170 ms of audio on
each side while the buffer being read stays out of use. Each buffer has a
modified flag that is reset when that buffer is loaded from disk. Samples past
the end of the image decode as silence. Every track applies its signed track-slip
offset to the song cursor before decoding from the shared block buffer, so a
positive offset reads later samples and a negative offset reads earlier samples.
Edits take effect in the running renderer immediately. It applies the
current Mixer fader, pan, mute, solo and bypass values before output.
 Global bypass mirrors to every channel strip, matching C++ `mix()`. At 88.2/96 kHz it uses the C++
half-rate playback convention. The Mixer tab stores per-channel fader, pan,
mute, solo, bypass and four-band EQ state, and can load/save the C++ `.mix` text
format. Preview renders a five-second float stereo mixdown from the current
playhead, clamped to the selected song and valid audio allocation. Recorder VU
meters now follow playback peaks with C++ single-LED peak hold. The 24 Copy to PC
track-number boxes use the C++ `trackled` peak colours: green above 0.01, yellow
above 0.7, red above 0.9 and light grey otherwise; they clear when playback
stops. EQ and other audio-allocating writes are not ported yet; Mixer settings
do not yet affect exported audio. Realtime recording captures JACK inputs or the
default PortAudio stereo input, applies punch gating, routing and backend
round-trip latency compensation, writes raw PCM samples into the selected song's
HD24 audio blocks without metadata word swapping, and holds metadata writes behind
the stop commit barrier. Manual and rehearsal
punches stage Locate 21/22 updates at the punch edges; auto punches leave the
stored punch points unchanged. A normal read/write mount runs a bounded write
probe in the scratch undo area; recording is refused if the drive cannot sustain
the current capture rate.

For automated UI tests and external control, start a Unix control socket:

```sh
cargo run -- --dev=../images/longliverec.h24 \
    --control-socket=/tmp/hd24connect.sock
printf 'tab project/song\nstate\n' | nc -U /tmp/hd24connect.sock
```

The complete command list, aliases, argument forms and state fields are in
[`socket_api.md`](socket_api.md). It covers tab/project/song selection, drive
image and header operations, Copy to PC settings, the scripted Copy to HD24 API,
Recorder playback/loop/arm/peak/recording/punch/routing controls, track-slip controls, SET
LOC/locate-point controls and Mixer controls. Loading a song restores its stored loop-start and loop-end points; when
looping is on, playback wraps from loop end back to loop start rather than locate
0. `rec-leds <on|off>` forces every recorder LED on or off for visual
tests; LEDs start hidden by default and follow playback peaks while audio is
running. `rec-peakmode` cycles no-hold, momentary and continuous peak hold, and
`rec-peakclear` resets held peaks. `rec-setloc <on|off>` toggles SET LOC mode;
`rec-locate <loopstart|loopend|punchin|punchout>` then writes the current
playhead into the selected song's metadata and clears SET LOC, or seeks to the
stored point when SET LOC is off. `track-slip <track> <samples>` writes a signed
sample offset to one logical track of the selected song, clamped to the ADATFS
+/-170 ms range; high sample rates update both physical slots of the track pair.
During playback the offset is applied immediately and the metadata write waits
until the transport stops. Track-slip edits are rejected while a take is active.
Loading a song restores its stored punch-in/punch-out points and refreshes write
protection. The REC button arms Record Ready while stopped and punches in/out
while playing; REHEARSE auditions the punch window without writing audio.
A capture write error stops the take and reports `Recording write error: ...` in
the status message. STOP commits song length, allocation, drive usage, staged punch
locate points and backup metadata after draining queued audio, then reports the
committed wamples and cluster count. `state` also reports `drive_bytes_per_second`,
`capture_bytes_per_second` and `drive_speed_ok`; REC is refused with
`drive too slow for capture rate` when the mount probe measured insufficient
throughput. The mount probe runs a bounded sustained-write test with periodic
cache flushes, reports the slowest short-window slice rather than a cache-absorbed
burst, and requires 25% headroom over the capture rate.
`state` returns `key=value` lines for the selected tab, its visibility, the
selected project/song, per-track signed sample offsets, recorder transport/position/loop and recording state, mixer
selection/bypass/master state, the active audio backend and running flag, the
current status message, scripted transfer settings, transfer running/percent/
cancelled flags and the available project/song counts. Commands are applied on the FLTK
thread, so poll `state`
after a command when a test needs the updated snapshot. The generated Recorder
transport buttons enqueue the same `Command::Recorder` values through
`app::channel` as the socket commands. The control socket carries the full
`CopyFormat` value, so scripts can select stereo, multi and AIFF variants.
`state` reports the choice as `copy_format=<format>_<bits>_<channels>`, for
example `copy_format=aiff_24_stereo`; numeric `16`, `24` and `32` remain
accepted aliases for WAV mono.

The `transfer-*` commands are the scripted PC-to-HD24 API. They set transfer
details through the same control layer as every other command, then update the
Copy to HD24 rows, status message and catalog widgets:

```sh
printf 'transfer-image "/tmp/weekend.h24" Example Weekend\n\
transfer-song weekend_v1 44100 16\n\
transfer-copies 4\n\
transfer-list /path/to/tracks.txt\n\
transfer-run\nstate\n' | nc -U /tmp/hd24connect.sock
```

`tracks.txt` contains one WAV or AIFF path per line; blank lines and `#`
comments are ignored. Quoted arguments allow spaces in paths. `transfer-run`
creates a sparse smart image sized with `estimate_sectors`, imports each source
as one mono track, and reloads the drive catalog. Source-rate, bit-depth and
channel-count warnings are auto-accepted in scripted mode and appended as
`warnings: N` to the status message; the interactive Copy-to-HD24 tab shows an
OK/Cancel dialog instead. While a transfer is active, the generated **Cancel**
button is visible and the start buttons are disabled; `transfer-cancel` requests
cancellation from the control socket. `transfer-clear` resets the details and
rows.

Verify a transfer by exporting it back with `copy`/`copy_to_pc` or
`hd24towav --image=<path> --song=1 --track=<n> --output=<file.wav>`. For 16-bit
stereo sources imported with the default mono mixdown, each exported 24-bit mono
sample should equal `(left + right) * 128`, because the importer averages after
scaling both source samples to 24-bit. The
`round_trips_track_list_samples_through_copy_to_pc` test checks this path.

### hd24info

Print the volume, projects and songs of a drive or image.

```sh
cargo run --bin hd24info -- --dev=../images/longliverec.h24
cargo run --bin hd24info -- ../images/longliverec.h24
```

With no path, `hd24info` auto-detects attached HD24 drives on Linux, macOS and
Windows.

### describe_image example

A small non-GUI example that opens a device or image and prints its FST summary.

```sh
cargo run --example describe_image -- ../images/longliverec.h24
```

### hd24hexview

Interactive hex viewer and metadata editor.

```sh
cargo run --bin hd24hexview -- --dev=../images/longliverec.h24
cargo run --bin hd24hexview -- --expert --dev=../images/longliverec.h24
cargo run --bin hd24hexview -- --header=header.h24 --dev=recovered-drive.h24
```

Writes require `--expert`. `--header` overlays an FST header file on the leading
sectors and never writes the audio data area.

### hd24create

Create a new smart drive image of a chosen virtual size and quick-format it as
an HD24 file system.

```
Usage: hd24create --size=<size> [--output=<path>] [--volume=<name>] [--project=<name>] [--force]

  --size=<size>      virtual drive size, e.g. 40G, 40GiB, 40000M
  --output=<path>    smart image file to create (default: hd24image.h24)
  --volume=<name>    volume name (default: Drive Name)
  --project=<name>   initial project name (default: Proj Name)
  --force            overwrite an existing output file
  -h, --help         show this help
```

Examples:

```sh
cargo run --bin hd24create -- --size=40G --output=drive40g.h24
cargo run --bin hd24create -- --size=40G --output=drive40g.h24 \
    --volume="Studio A" --project="Album 1"
cargo run --bin hd24create -- --size=40G --output=drive40g.h24 --force
```

Sizes use binary suffixes `K`, `M`, `G`, `T` (also `KiB`, `MiB`, `GiB`,
`TiB`). A bare number is bytes.

`hd24create` writes only the metadata sectors (superblock, drive info, usage
tables and the initial project). On a smart image these all fall inside the
already-reserved first cluster, so an empty 40 GiB image is about 6 MiB and
remains sparse until audio is recorded.

The virtual size must be at least the minimum HD24 drive size. The tool reports
the resulting sector count, audio blocks per cluster and free clusters after a
successful format.

### hd24towav

Convert raw 24-bit big-endian mono samples to WAV, or extract a logical track
from an HD24 drive or smart image.

```sh
cargo run --bin hd24towav -- --rate=48000 --bits=24 input.raw output.wav
cargo run --bin hd24towav -- --image=../images/longliverec.h24 --list
cargo run --bin hd24towav -- --image=../images/longliverec.h24 \
    --song=1 --track=1 --output=song1_track1.wav
```

Raw mode accepts `--input`/`--output` as well as positional paths. If the
output is omitted, it replaces the input extension with `.wav` and refuses to
overwrite the input file. The raw rate defaults to 48000 Hz; `--bits` accepts
16, 24 or 32.

Image mode reads FST metadata through `WordSwapSource`, then reads audio from
the underlying source so samples are never word-swapped. Song numbers are
1-based across active projects. Track numbers are 1-based logical tracks.
High-sample-rate tracks are deinterlaced into time order before WAV output.

Limitations: image mode requires a complete allocation for the song. It does
not repair missing audio blocks, apply track slip, or reconstruct locate-point
metadata. Channel order follows the HD24 logical track order.

### hd24syx2bin

Decode an HD24 OS update `.syx` file to a binary image.

```sh
cargo run --bin hd24syx2bin -- hd24_os_v121.syx hd24_os_v121.bin
```

The tool prints the 8-bit running sum of the decoded bytes.

### hd24bin2syx

Encode a decoded HD24 OS binary as a `.syx` update file.

```sh
cargo run --bin hd24bin2syx -- hd24_os_v121.bin hd24_os_v121.syx
```

The tool updates the big-endian payload length at `0x2c` and the 32-bit OS code
checksum at `0x08`, pads the final 7-byte group, then writes the standard SysEx
wrapper. The checksum covers the code from `0x30` to the declared length and is
chosen so that `sum32be(code) + checksum == 0x3A342133` modulo 2^32.

### Modding an OS image

1. Build the tools:

   ```sh
   cargo build --release
   ```

   The binaries are `target/release/hd24syx2bin` and
   `target/release/hd24bin2syx`.

2. Decode an official `.syx`:

   ```sh
   target/release/hd24syx2bin hd24_os_v121.syx hd24_os_v121.bin
   ```

3. Edit the binary. Bytes from `0x30` onward are code covered by the checksum;
   header fields such as version, date and time can also be changed. For
   example, set byte `0x1234` to `0x01`:

   ```sh
   printf '\x01' | dd of=hd24_os_v121.bin bs=1 seek=$((0x1234)) conv=notrunc
   ```

4. Rebuild the `.syx`:

   ```sh
   target/release/hd24bin2syx hd24_os_v121.bin hd24_os_v121_mod.syx
   ```

   The printed `Checksum=` value is the new 32-bit checksum field.

5. Optionally decode the result again and inspect the checksum:

   ```sh
   target/release/hd24syx2bin hd24_os_v121_mod.syx hd24_os_v121_check.bin
   xxd -s 0x08 -l 4 hd24_os_v121_check.bin
   ```

   The four bytes should match the printed checksum, and bytes from `0x30`
   onward should match the edited binary.

The checksum formula was verified against official v1.18, v1.20 and v1.21
images, but it is still empirical: a modified image has not been tested on real
HD24 boot code. Keep a copy of the original `.syx`. Official files contain
ignored stale padding, so the rebuilt file is slightly shorter because it pads
with zeroes.

## Library

The crate also exposes the formatting API used by `hd24create`:

```rust
use hd24_rust::format::{FormatParams, create_smart_hd24_image};

let params = FormatParams::new(40 * 1024 * 1024 * 1024 / 512);
create_smart_hd24_image("drive40g.h24", &params, false)?;
```

Relevant modules:

- `sector`: `SectorSource`, `OpenMode`, sector range checks.
- `raw`: raw files and block devices.
- `smart`: `SMARTIMG` sparse image container.
- `fst`: superblock, drive info, projects, songs, allocation tables.
- `format`: geometry calculation, quick format and smart-image creation.
- `image`: whole-drive raw image export and writable image quick-format helpers.
- `header`: header-file save/load overlay and power-failure recovery.
- `import`: PCM WAV import, track-list parsing, sector estimation and smart-image
  batch import through `read_track_list`, `estimate_sectors` and
  `import_track_list`.
- `pcm`: signed 16/24/32-bit big-endian/little-endian PCM conversion.
- `smpte`: SMPTE ST 12-1 LTC code words and biphase-mark samples. Bit positions
  are derived with exact integer ratios, avoiding the truncated sample timing
  and out-of-range bit reads in the original C++ `smpte.cpp`.
- `wav`: in-tree RIFF/WAVE writer for 16/24/32-bit PCM.
- `aiff`: in-tree AIFF writer for 24-bit big-endian PCM.
- `audio_writer`: format-agnostic PCM container writer shared by WAV and AIFF.
- `audio`: song audio geometry, allocation traversal, high-rate deinterlace,
  track export and interleaved multi-channel range writing.
- `audio_backend`: backend-neutral duplex API, PortAudio default-device stereo
  input/output, Linux JACK 24-track/monitor/stereo-master output with stereo
  capture ports and a null backend for tests.
- `playback`: realtime song renderer that decodes track wamples, captures routed
  input and feeds the live Mixer state into stereo output.
- `recording`: capture sink that batches routed samples into HD24 audio blocks
  and drains them before the stop commit barrier.
- `transfer`: export planner, filename tokens, format/grouping options and split
  accounting for Copy to PC.
- `progress`: shared transfer progress values and an atomic cancellation
  controller used by export and import.
- `mutation`: checksum-safe metadata changes, end-of-disk backup mirroring,
  empty project/song create/delete and song lengthening with cluster allocation.
- `hexview`: testable hex-viewer core with metadata backup `commit`.
