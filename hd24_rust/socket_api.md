# hd24connect control socket API

`hd24connect` can expose a newline-delimited Unix socket control API:

```sh
hd24connect --dev=/path/to/image.h24 --control-socket=/tmp/hd24connect.sock
```

With no `--dev`, startup uses the first detected HD24 drive, otherwise the last
successfully opened image saved in FLTK preferences. The saved-image fallback is
a Rust-only extension beyond C++ parity; stale paths are ignored.

Send one UTF-8 command per line.
 Non-`state` commands reply `ok` after the
command has been queued for the FLTK thread. Invalid commands reply
`error: <reason>`. `state` replies with a `key=value` snapshot and no `ok`.

```sh
printf 'state\n' | socat - UNIX-CONNECT:/tmp/hd24connect.sock
printf 'play\n' | socat - UNIX-CONNECT:/tmp/hd24connect.sock
```

Commands are applied on the FLTK UI thread. Poll `state` after a command when a
test needs the updated snapshot. The same command enum is used by the generated
Recorder transport controls, so scripted commands and UI clicks update the same
state, widgets, playback renderer and button visuals.

## Values

- Booleans: `on`, `true`, `1` or `off`, `false`, `0`.
- Track numbers: one-based, `1` through `24`.
- Project and song numbers: one-based, parsed as integers.
- Wamples: sample-frame offsets, parsed as unsigned integers.
- Track-slip offsets: signed sample-frame offsets, parsed as signed integers and
  clamped to the ADATFS +/-170 ms range at the selected song's effective rate.
- Paths: the rest of the line after the required arguments; quoted paths are
  also accepted by `transfer-image` and `transfer-song`.
- Mixer fader/pan values: finite decimal numbers. C++-style fader units are
  `0..127` with `90` as unity; pan is `-1..1`.

## Commands

### Session and state

| Command | Description |
| --- | --- |
| `state` | Return the current snapshot described below. |
| `quit` | Queue application shutdown; replies `ok`. |
| `drive-safety <bool>` | Set Drive Safety to Read/write or Read only. Writable actions are refused in Read only mode. |
| `tab <name>` | Select a tab. Names: `drive`; `project`, `projectsong`, `song`, `projectsongs`; `recorder`; `mixer`; `copy`, `copytopc`; `copytohd24`, `tohd24`, `hd24`. |
| `project <index>` | Select a one-based project. |
| `song <index>` | Select a one-based song in the current project. |
| `lengthen <wamples> <silence\|keep>` | Lengthen the selected song. `silence`/`1` appends silence; `keep`/`0` keeps existing audio. |
| `track-slip <track> <samples>` | Set one logical track's signed sample offset, clamped to the ADATFS +/-170 ms range. Applies to playback immediately; during playback the metadata write waits until the transport stops. Rejected during active recording. Requires read/write mode. |

### Drive and song files

| Command | Description |
| --- | --- |
| `orphans` | Scan for orphan clusters and report through `status_message`. |
| `recover-orphans` | Recover orphan clusters and report through `status_message`. |
| `save-image <new\|overwrite> <path>` | Save the current drive image to `path`. |
| `format-image <path> <volume> <project>` | Create a new smart image. The three arguments are whitespace-separated. |
| `save-header <new\|overwrite> <path>` | Save the selected song header. |
| `load-header <path>` | Overlay a header file on the current drive/image. Requires a selected source. |
| `recover <wamples>` | Recover a song using the given length in wamples. |

### Copy to PC settings and transfer

| Command | Description |
| --- | --- |
| `copy <new\|overwrite> <path>` | Set the Copy to PC destination and overwrite mode. |
| `copy-tracks <all\|none\|invert\|list>` | Set track selection. `list` is a comma-separated list such as `1,3,8`. |
| `copy-format <format>` | Set WAV/AIFF format. Values: `16`, `wav16`, `wav-16`, `wav-16-bit`; `24`, `wav24`, `wav-24`, `wav-24-bit`; `32`, `wav32`, `wav-32`, `wav-32-bit`; `stereo`, `wav24-stereo`, `wav-stereo`; `multi`, `wav24-multi`, `wav-multi`; `aif`, `aiff`, `aif24`, `aiff24`, `aif24-mono`, `aiff24-mono`; `aif-stereo`, `aiff-stereo`, `aif24-stereo`, `aiff24-stereo`; `aif-multi`, `aiff-multi`, `aif24-multi`, `aiff24-multi`. |
| `copy-rate <rate\|none>` | Force a destination rate or clear it with `none`. |
| `copy-range <start> <end>` | Copy a wample range. |
| `copy-range none` | Clear the copy range. |
| `copy-split <on\|off\|none\|bytes>` | Enable the default split size, disable splitting, or set a positive byte size. |
| `copy-mix <none\|off\|left\|right\|both\|on>` | Select the mixdown source. `on` maps to `both`. |

Canonical names follow `<format>_<bits>_<channels>`: `wav_16_mono`,
`wav_24_mono`, `wav_32_mono`, `wav_24_stereo`, `wav_24_multi`, `aiff_24_mono`,
`aiff_24_stereo` and `aiff_24_multi`. They are accepted by `copy-format`, and
`state` reports `copy_format=<canonical-name>`. Numeric aliases `16`, `24` and
`32` still select the matching WAV mono format.

### Scripted Copy to HD24 API

| Command | Description |
| --- | --- |
| `to-hd24-file <track> <path>` | Assign a source WAV or AIFF file to a one-based track. |
| `to-hd24-action <track> <action>` | Set a track action. Actions: `0`/`erase`, `1`/`smpte`, `2`/`mono`, numeric `0..26`, or `trN`/`trackN` where `N` is one-based. |
| `to-hd24-transfer` | Run the configured per-track import/erase actions. |
| `transfer-image <path> <volume> <project>` | Set the smart image path, volume name and project name. Quoted tokens are supported. |
| `transfer-song <name> <rate> <tracks>` | Set the song name, rate and track count. Rates: `44100`, `48000`, `88200`, `96000`. Quoted tokens are supported. |
| `transfer-copies <count>` | Set the number of song copies; must be positive. |
| `transfer-list <path>` | Load a newline-separated list of WAV or AIFF paths. |
| `transfer-overwrite <bool>` | Allow replacing an existing image during `transfer-run`. |
| `transfer-run` | Create the image and run the configured transfer; source warnings are auto-accepted and counted in the status message. |
| `transfer-cancel` | Cancel the active Copy to PC, Copy to HD24 or scripted transfer. |
| `transfer-clear` | Reset all scripted transfer settings. |

### Recorder and playback

| Command | Description |
| --- | --- |
| `play` | Start playback; a JACK session is reused only when JACK is available and was requested (default `auto` rechecks availability). Alias: `rec-play`. |
| `pause` | Pause playback. Alias: `rec-pause`. |
| `stop` | Stop playback; auto selection rechecks JACK and may keep or register an idle JACK session, while PortAudio stays active for idle input metering. If JACK cannot be activated, no JACK session is kept and the next `play` uses PortAudio. Alias: `rec-stop`. |
| `rec-seek <wample>` | Move the playhead. |
| `rec-loop <bool>` | Enable or disable looping. |
| `rec-rew` | Rewind five seconds of wamples, clamped to zero. |
| `rec-ffwd` | Fast-forward five seconds of wamples, clamped to the song end. |
| `rec-setloc <bool>` | Toggle SET LOC mode and locate-button highlighting. |
| `rec-locate <point>` | Set or seek `loopstart`, `loopend`, `punchin` or `punchout`. |
| `rec-arm <track> <bool>` | Set a one-based track's record-arm flag. |
| `rec-arm-toggle <track>` | Toggle a one-based track's record-arm flag. |
| `rec-arm-all <bool>` | Arm or clear every logical track in the selected song. |
| `rec-arm-range <start> <end> <bool>` | Arm or clear the inclusive one-based track range. |
| `rec-jog <delta>` | Seek by `300 * delta` wamples; negative values move left. |
| `rec-auto-input <bool>` | Enable automatic input monitoring while playing. |
| `rec-auto-rec <bool>` | Set the AUTO REC toggle for automatic punch between Punch In and Punch Out. |
| `rec-record <bool>` | Set the REC button state; the recorder interprets Record Ready and punch semantics. |
| `rec-rehearse <bool>` | Run punches without writing audio; REC and punch semantics still apply. |
| `rec-punch <bool>` | Enable the punch gate used with Auto Rec. |
| `rec-route <l-odd-r-even\|r-odd-l-even\|mix-to-mono\|left-only\|right-only>` | Choose stereo input routing. |
| `rec-all-input <bool>` | Enable input monitoring on every track. |
| `rec-peakmode` | Cycle peak hold: `no-hold`, `momentary`, `continuous`. |
| `rec-peakclear` | Clear held peaks. Preserves the C++ mode-counter quirk. |
| `rec-leds <bool>` | Show or hide all recorder LEDs. |
| `rec-preview <directory>` | Render a short stereo preview WAV into the directory. |

### Mixer

| Command | Description |
| --- | --- |
| `mix-select <track>` | Select a one-based mixer channel. |
| `mix-fader <track> <value>` | Set a channel fader. |
| `mix-pan <track> <value>` | Set a channel pan. |
| `mix-mute <track> <bool>` | Set channel mute. |
| `mix-solo <track> <bool>` | Set channel solo; enabling solo also selects that channel. |
| `mix-bypass <track> <bool>` | Set per-channel bypass; global bypass changes mirror to all channels. |
| `mix-load <path>` | Load C++-compatible `.mix` settings. |
| `mix-save <path>` | Save C++-compatible `.mix` settings. |

## State snapshot

`state` returns newline-separated `key=value` pairs:

```text
tab=recorder
tab_visible=true
drive_write_enabled=false
project=1
song=1
projects=1
songs=1
track_slips=0,0
transport=PLAY
position_wample=65024
loop_enabled=false
set_locate=false
auto_input=false
auto_rec=false
all_input=false
record_ready=false
recording=false
rehearse=false
punch_enabled=false
punch_in_wample=0
punch_out_wample=48000
input_routing=l-odd-r-even
armed_tracks=1,2
capture_rate=48000
rate_mismatch=false
drive_bytes_per_second=0
capture_bytes_per_second=288000
drive_speed_ok=false
peak_mode=no-hold
peak_track_mode=no-hold
selected_channel=1
mixer_bypass=true
master_fader=90
status_message=Playing through portaudio
audio_backend=portaudio
audio_running=true
transfer_image=none
transfer_volume=Drive Name
transfer_project=Proj Name
transfer_song=Song Name
transfer_rate=48000
transfer_tracks=24
transfer_copies=4
transfer_list=none
transfer_sources=0
transfer_overwrite=false
transfer_running=false
transfer_percent=0
transfer_cancelled=false
```

`drive_write_enabled` reflects the persisted Drive Safety radio setting. The
default is `false`; writable actions show the read-only warning until
`drive-safety on` or the Drive tab **Read/write** radio is selected. A failed
read/write open of a physical device falls back to read-only, so a `true` safety
setting does not guarantee write access. Forced and header-overlaid sources are
read-only recovery views; writable actions are refused while one is selected.
`selected_channel` is zero-based; `mix-select` track arguments are one-based.
`track_slips` is a comma-separated signed sample-offset list with one entry per
logical track in the selected song, in track order; it is empty when no song is
selected. `audio_backend` is `none` when no backend session is held. With `auto`, an idle
JACK session can remain visible as `jack` after Stop; otherwise it reports the
running backend's name (`null`, `portaudio` or `jack`). `audio_running` reports
the backend state. `transfer_running` and `transfer_percent` follow active
Copy to PC/Copy to HD24 transfers;
`transfer_cancelled` stays set until the next transfer or `transfer-clear`.
`record_ready` and `recording` distinguish armed REC from an active take;
`rehearse`, `punch_enabled`, `punch_in_wample` and `punch_out_wample` report the
punch configuration. `input_routing` is `l-odd-r-even`, `r-odd-l-even`,
`mix-to-mono`, `left-only` or `right-only`; `armed_tracks` is a comma-separated
one-based list, `capture_rate` is the
renderer's input rate and `rate_mismatch` reports a mismatch with the song rate.
`drive_bytes_per_second` is the conservative sustained throughput measured by the
mount probe (the slowest short-window slice of a flush-forced write test, with
25% headroom),
`capture_bytes_per_second` is the rate required by the current song settings, and
`drive_speed_ok` reports whether recording may use the mounted drive. REC and
`rec-record on` are refused with `drive too slow for capture rate` while
`drive_speed_ok=false`.

## Button and layout effects

Commands update the shared state and then refresh the generated widgets:

- `drive-safety` selects the generated Drive-tab radio button, persists the
  preference, and reopens the current image/device with the new open mode.
- `play`, `pause`, `stop`, `rec-seek`, `rec-rew`, `rec-ffwd` and `rec-loop` move
  the playhead and update transport/loop widget values, images and LCD outputs.
  Loading a song restores its loop points from locate metadata; with looping on,
  playback wraps from loop end to loop start rather than locate 0.
- `rec-setloc` only toggles SET LOC mode and the locate-button LEDs; `rec-locate`
  writes the current playhead into the selected song's locate point when SET LOC
  is active, then clears the mode. Without SET LOC it seeks to the stored point.
  The generated SET LOC, loop, punch and rewind/fast-forward buttons use the
  same commands. The REHEARSE and REC button callbacks are intentionally inert
  today. The planned realtime recording design wires both through the shared
  command enum so GUI clicks and socket commands take the same path; the REC
  toggle currently changes only its own value and artwork, and sync preserves it.
- `rec-arm`, `rec-arm-toggle`, `rec-arm-all` and `rec-arm-range` update arm
  buttons and record LEDs; arming does not change the REC button, matching C++. Only the
  logical tracks in the selected song can be armed. The arm dot arms all logical
  tracks or clears them; releasing an arm button before the two-second hold
  toggles one track. When the hold completes, it immediately arms or clears the
  inclusive range from the last clicked arm button to the held track, and the
  later release sends no second command. Arming a range is inferred when the
  held track is unarmed; clearing is inferred when it is armed. The last range
  endpoints use the non-pressed `button_small_range.gif` highlight; other arm
   buttons keep `button_small.gif`.
- `track-slip` applies the signed sample offset to the running playback renderer
  immediately, rebuilds the Project/Song dropdown labels and reloads the catalog
  when not playing. During playback the selected song metadata write is deferred
  until the transport stops, so playback and the song cursor are untouched. At
  88.2/96 kHz both physical slots for the logical track are updated. The value is
  clamped to the ADATFS +/-170 ms range, and playback reads each track from the
  song cursor shifted by its offset. The GUI `-` and `+` buttons use the same
  command with a quarter-millisecond step (effective rate / 4000 samples), repeat
   every fifth second while held, and clamp to the same limit; **Reset** sets the
   selected track to zero. Track-slip edits are refused during active recording.

- `rec-jog` mirrors dragging the jog wheel: each pixel of horizontal movement
  seeks 300 wamples, clamped to the song bounds.
- `rec-auto-input` and `rec-all-input` are independent monitoring flags. Input
  LEDs follow the C++ matrix: `rec-all-input` lights every track; armed tracks
  show input unless `rec-auto-input` is active during playback; unarmed tracks
  show input only when `rec-auto-input` is off. Both flags are copied to the live
   renderer on playback start and on every change, so they stay set during
   playback and `rec-all-input` drives JACK all-input monitoring. While stopped,
   armed tracks or `rec-all-input` keep the recorder meters following live input;
   outputs stay silent and the transport does not advance.

- `rec-auto-rec`, `rec-punch`, `rec-record`, `rec-rehearse` and `rec-route` drive
   the realtime recorder model, which adds punch gating, manual REC punch in/out,
   rehearsal and stereo routing.
- `rec-peakmode` applies the mode to all tracks and briefly replaces the LCD
  song info with the C++ "No", "Momentary" or "Continuous" peak-hold message;
  the song info returns after 30 recorder polls. Held peaks light only the top
  LED; the contiguous lower LEDs keep following the current signal. `rec-peakclear`
  clears the held LED without writing to the LCD. Like C++, it advances the mode
  counter without changing the per-track mode, so `peak_mode` and
  `peak_track_mode` can differ.
- `mix-solo` and `mix-mute` update shared mixer state and the button
  images/values on both Mixer and Recorder tabs; enabling solo and `mix-select`
  also update channel selection. While the mixer is bypassed both tabs keep the
  current solo/mute values and artwork; only the Mixer tab buttons are inactive,
  matching the C++ image-button draw path. Recorder tab solo/mute clicks use the
  same state, a deliberate deviation from current C++ handlers.
- `copy-*`, `project`, `song` and transfer commands update their visible
  widgets and the snapshot.
- Project/Song **Edit...** locate-point editing is a modal GUI dialog and has no
  control-socket command; `rec-locate` only captures/seeks the four recorder
  locate buttons.
- Active transfers show the generated **Cancel** button and disable the two
  transfer start buttons. `transfer-cancel` requests cancellation immediately in
  the socket server before queuing the UI command; the same path is used by the
  GUI button.

This mirrors the C++ behavior without requiring a direct widget callback from
the socket thread.

## Realtime recording API

The following commands are part of the `features/realtime_recording.md` design.

- `rec-record <on|off>` sets the REC button state in the model. The recorder, not
  the socket layer, interprets the state as record-ready, punch in or punch out.
  GUI clicks must enqueue the same command.
- `rec-auto-rec <on|off>` enables automatic punch between the stored Punch In and
  Punch Out locate points. Manual/rehearse punches may update those points; auto
  punches leave them unchanged.
- `rec-rehearse <on|off>` enables monitor-only punch behavior without writing
  audio.
- `rec-punch <on|off>` enables the punch gate used with Auto Rec.
- `rec-route <l-odd-r-even|r-odd-l-even|mix-to-mono|left-only|right-only>` selects
  which stereo input feeds each armed physical track.
- Snapshot fields: `record_ready`, `recording`, `rehearse`, `punch_enabled`,
  `punch_in_wample`, `punch_out_wample`, `input_routing`, `armed_tracks`,
  `capture_rate` and `rate_mismatch`.
- Track-slip edits are rejected while a take is active. REC events carry an exact
  buffer-relative sample offset, and STOP is the admin commit barrier.
- A capture write failure stops the take, clears Record Ready, retries pending
  writes during the error stop, and reports `Recording write error: ...` in
  `status_message`.
- STOP drains queued audio, commits song length/allocation/drive-usage mirrors,
  staged manual/rehearse punch locate points and backup metadata, releases unused
  cluster reservations, and reports the commit result in `status_message`.
  Auto punches do not change the stored punch locate points.
