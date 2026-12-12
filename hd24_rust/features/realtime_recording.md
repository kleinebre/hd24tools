# Realtime Recording

## Status

Core implementation is in place: recorder state, punch/routing model, capture
renderer, stop commit barrier and socket commands. REC and REHEARSE GUI buttons
emit commands; the Recorder tab routing dropdown and `rec-route` share the same
five presets. JACK input ports and the default PortAudio stereo input supply
`CaptureFrames` through the renderer capture sink, which writes batched samples
into the selected song's HD24 audio blocks without metadata word swapping. Song
selection now refreshes punch points and write protection; manual and rehearsal
punch edges stage Locate 21/22 updates for the STOP commit while auto punches leave
the stored points unchanged. Track-slip edits are rejected during a take, and the
REC indicator follows recorder state. A capture write error now stops the take,
retries pending writes during the error stop, clears Record Ready, and surfaces
the error in the status message. A take reserves free clusters in-process,
writes audio through a provisional song view, and commits song-entry, allocation,
drive-usage mirrors and backup metadata at STOP. A bounded mount-time write probe
uses only the scratch undo area and refuses recording when sustained throughput
cannot cover the selected song rate and armed-track count. Backend round-trip
latency is read from PortAudio stream info or JACK port latency ranges and
subtracted from the capture write address so stored audio keeps its played
timecode. Remaining acceptance work is listed in the test plan below: simulated
crash/recovery, PortAudio device selection, high-rate/equal-power render
coverage, and extending the capture window past punch-out to drain latency.

## Goal

Add realtime recording to the HD24connect Recorder tab. Recording writes
incoming audio into HD24 song audio blocks on an FST drive/image while the
transport is playing. Inputs come from JACK or the default PortAudio input
device.

## Expected workflow

Mouse interaction is single-click only, so every action must be reachable as a
sequential button click/toggle. The workflow is intentionally close to ADAT
behavior.

ADAT reference: ADATs support **both manual and auto punch**. Manual punch is
done by record-enabling tracks and pressing Play+Record / footswitch during
playback; punch-out can leave transport playing. Auto punch uses punch points
(Locate 2/3 on classic ADATs), AUTO RECORD, then Play+Record before punch-in;
REHEARSE auditions monitor switching without writing.

For HD24connect (no simultaneous button chords), the primary manual action is:
**click `REC` during playback to punch in armed tracks; click `REC` again to
punch out while transport keeps playing**. Record Ready / Auto Rec / Rehearse
cover the remaining ADAT-style cases.

### 1. Select input source and routing

- **Input backend**: JACK or default PortAudio input. PortAudio uses the default
  stereo input device; JACK uses HD24connect JACK input ports (initial design:
  stereo L/R from `input1`/`input2`, externally patched in JACK).
- **Routing dropdown** (Recorder tab): maps the PC stereo input sides to logical
  HD24 input destinations. The dropdown labels are explicit:
  - `L->Odd, R->Even` (default): Left feeds tracks 1,3,5,...; Right feeds
    2,4,6,...
  - `L->Even, R->Odd`: reversed.
  - `Average of L+R->All`: every armed input track receives the average of Left
    and Right.
  - `L->All`: every armed input track receives Left only.
  - `R->All`: every armed input track receives Right only.
  - Future extension: per-track routing so a specific stereo side can be chosen
    for any armed track; the model already stores per-track overrides.

Routing only affects armed tracks being recorded/monitored through input; it
does not remap disk playback.

### 2. Arm destination tracks

- Click per-track `ARM` buttons for tracks that should receive audio. Existing
  arm gestures remain valid (single arm, range/long-press behavior, arm-all).
- Only armed tracks are eligible for input monitoring and recording.
- Arming a track does not immediately write audio; it selects destinations.

### 3. Set loop and punch points

Use existing locate mechanics, with `SET LOC` toggled by a single click:

- Click `SET LOC` to enter locate-set mode.
- Roll or jog transport to desired position.
- Click `LOOP START`, `LOOP END`, `PUNCH IN`, or `PUNCH OUT` to store the
  current playhead into that locate point.
- Click `SET LOC` again if needed to leave set mode.

When `SET LOC` is not active, locate buttons seek to their stored points
(current behavior). Punch/loop points are persisted in song locate metadata.

Ignore a `PUNCH OUT` set request when its position is before `PUNCH IN`;
the stored punch-out point is unchanged. Setting `PUNCH OUT` equal to
`PUNCH IN` is accepted and describes an empty window: Auto Rec then never
starts capture. Auto Rec requires `punch_out >= punch_in`.

HD24 updates `PUNCH IN` (Locate 21) on every manual punch in and `PUNCH OUT`
(Locate 22) on every manual or rehearsal punch out. Auto punches use the stored
points unchanged.

Recommended pre-roll: set `PUNCH IN` a little before the punch point and rehearse
playback before recording.

### 4. Choose monitor mode

- **AUTO INPUT**: armed tracks monitor disk outside the punch window and live
  input during an active punch or rehearsal window.
- **ALL INPUT**: all tracks monitor input; this overrides AUTO INPUT.
- **AUTO REC**: on/off toggle for automatic punch-in between Punch In and Punch
  Out when a valid window is stored.
- Normal playback: unarmed tracks monitor disk.
- Mute/solo are post-recorder mixer features: they affect monitoring only. An
  armed, muted, or unsoloed track is still recorded; input still reaches the
  recorder.

Recorder meters show the recorder's selected monitor source: disk or input
according to AUTO INPUT / ALL INPUT, including the switch during a punch. Each
meter reflects only that selected source; disk and live-input peaks are not
combined on one meter. They are
upstream of the mixer, so mixer mute/solo, pan, EQ, and faders do not change them;
the mixer has its own VU meters for what is actually heard. For example, recorder
meters can show clipping while the mixer master fader is fully down and nothing is
audible. This matches the regular HD24 workflow. While the transport is stopped,
armed tracks (or every track when ALL INPUT is enabled) still meter live input;
the backend remains active for monitoring, outputs stay silent, and playback does
not advance.

### 5. Arm recording / Record Ready

- **While stopped**: click `REC` to enter **Record Ready**. REC indicator is lit
  distinctly (e.g. flashing) from active recording. Click `REC` again to cancel.
- **Record Ready requires**: writable source, song not write-protected, valid
  input backend/config. At least one armed track is needed before capture writes,
  but Record Ready can be set before arming tracks.
- Record Ready does not start transport.

This matches ADAT behavior where record is armed before rolling transport.

### 6. Punch modes

ADATs support both manual and auto punch; HD24connect should too.

#### A. Manual punch (default)

- `AUTO REC` off.
- **Manual punch sequence**:
  1. Start playback with the REC button dimmed; armed tracks stay armed.
  2. Click `REC` to punch in; REC button lights and armed tracks capture.
  3. Click `REC` again (or `PLAY` on HD24) to punch out; REC button dims and
     regular playback resumes.
  4. Further punches use the same two-click sequence; tracks remain armed.
- **Stop**: click `STOP` to stop transport and finalize the take.
- **From stopped**: click `REC` for Record Ready, then `PLAY`; recording starts
  immediately from playhead (manual record) unless auto-punch is enabled.

Single-click-safe: no simultaneous PLAY+RECORD chord required.

#### B. Auto punch (ADAT-style Auto Record)

- Set `PUNCH IN` and `PUNCH OUT` locate points.
- Click `AUTO REC` to enable Auto Record mode (new UI toggle/button; fluid UI has
  `autorecled` indicator but no dedicated AUTO REC button yet).
- Click `REC` to enter Record Ready.
- Click `PLAY`. Transport rolls in play; at `PUNCH IN`, armed tracks switch to
  input and capture starts; at `PUNCH OUT`, capture stops and armed tracks return
  to disk. Transport may continue for post-roll.
- AUTO REC does not press REC by itself: RECORD+PLAY must have been pressed.
  AUTO REC then keeps recording disabled unless the playhead is inside the punch
  window. While auto capture is active the REC button stays in the up position
  and only its LED lights; manual punching still shows the button pressed down.
- ADAT LED sequence: while Auto Rec waits before `PUNCH IN`, the PLAY LED is lit,
  the RECORD LED flashes and armed track REC LEDs flash. At `PUNCH IN` the PLAY,
  RECORD and armed track REC LEDs stop flashing and stay lit solid. At
  `PUNCH OUT` the transport returns to play mode: the PLAY LED stays lit, the
  RECORD LED turns off, and armed track REC LEDs flash again.
- If playback/record is initiated after punch-in but before punch-out, capture
  starts immediately. If initiated after punch-out, record command is ignored
  (ADAT-compatible behavior). An empty window (`punch_in == punch_out`) never
  starts capture and capture stops as soon as it reaches punch-out.
- With loop playback enabled, each pass uses the effective window
  `[max(punch_in, loop_start), min(punch_out, loop_end))`; repeats use this gate
  only in Auto Rec and Rehearse modes. Manual punches remain a single in/out pair.

#### C. Rehearse

- `REHEARSE` uses the same punch timing/monitor switching as Auto Punch, but does
  **not** write audio.
- `REC` is not blocked by Rehearse: Record Ready, manual/auto punch in and out,
  and punch-point updates all work normally. The only difference is that captured
  audio is discarded instead of being written to the drive.
- With AUTO INPUT, armed tracks switch from disk to input at punch-in and back at
  punch-out; ALL INPUT keeps every track on input throughout.
- `button_rehearse`/`rehearseled` are wired to recorder state and monitor logic;
  the button toggles with the same lit artwork as AUTO LOOP.

### 7. UI controls needed

| Control | Current UI | Planned behavior |
|---------|------------|------------------|
| `REC` | `button_rec` exists, no command | Record Ready while stopped; light/dim per manual punch while playing |
| `AUTO REC` | `autorecled` exists, no button | Toggle Auto Record mode |
| `REHEARSE` | `button_rehearse` wired, toggles like AUTO LOOP | Toggle rehearse mode |
| `PUNCH IN/OUT` | buttons exist | Seek in normal mode; set locate point in SET LOC mode |
| Track slip controls | buttons/selector exist | Disabled while a take is active |
| Routing dropdown | `stereoinmap` wired | Five stereo input presets, default `L->Odd, R->Even` |

### 8. Record pass

- During active recording, only armed tracks are replaced in the punch/record
  window. Unarmed tracks are unaffected.
- Recording happens during playback; the playhead/capture position is the same
  timeline.
- Loop and punch interaction: a pass records only inside the intersection of the
  punch window and loop window. Manual punch is a single in/out pair; only Auto
  Rec and Rehearse repeat the gate on each loop pass.

### 9. Stop, review, adjust

- Click `STOP` to stop transport and finalize recording. Any buffered audio is
  flushed before the operation completes.
- Disable `REC` if no further take is needed.
- Disarm tracks or adjust routing/punch points for the next take.
- For another take, repeat from step 5 or 6.

## State model implications

`RecorderState` (audio-backend independent) needs additions:

- `record_ready: bool` - REC armed by user.
- `recording: bool` or derived active-capture state - true only when transport
  is playing, record ready, source writable, and punch window/manual record
  conditions allow capture.
- `punch_enabled: bool`.
- `punch_in_wample: u32`, `punch_out_wample: u32`.
- `input_routing: InputRoutingPreset` with five presets / per-track source map.

The active capture decision should be computed from transport + record-ready +
punch + position + armed tracks, so UI cannot get stuck in "recording" while
stopped.

### MVC split

- **Model**: `RecorderState` is the source of truth.
- **Controller**: the only writer; UI actions and socket commands call the same
  control path, which updates the Model and then refreshes the View.
- **View**: UI widgets reflect the Model; they do not hold independent recorder
  semantics.
- The renderer is a realtime consumer of Model snapshots at buffer boundaries;
  control timestamps REC events with a buffer-relative sample offset, and the
  renderer splices at that exact sample using the 10 ms pre-roll.

## Input routing model

```text
TrackInputSource = None | StereoLeft | StereoRight | StereoMix | JackPort(n)
```

Preset mapping:

| Preset | Dropdown label | Destination |
|--------|----------------|-------------|
| `LeftOddRightEven` (default) | `L->Odd, R->Even` | Left to odd tracks, Right to even tracks |
| `RightOddLeftEven` | `L->Even, R->Odd` | Left to even tracks, Right to odd tracks |
| `MixToMono` | `Average of L+R->All` | Average of Left and Right to every armed track |
| `LeftOnly` | `L->All` | Left to every armed track |
| `RightOnly` | `R->All` | Right to every armed track |

The model allows future per-track assignment without changing storage format.

### Sample format

Any input, regardless of backend sample format, is converted to 24-bit signed
integer samples: our FST storage format. The capture/write path carries 24-bit
integers; the monitor/mix path may remain floating point.

## Backend behavior

### PortAudio

- Current backend is output-only. Recording requires a duplex stream with the
  selected input device.
- Callback must provide input frames to the renderer/capture path in a
  backend-neutral way.
- Expose an input-device selector, defaulting to the system default. Validate
  rate/channel capability before arming; clear error if unavailable.

### JACK

- JACK backend already registers `input1..24` and provides per-port input
  buffers to `render_jack`.
- Capture reads routed JACK inputs and writes armed track data during playback.
- External JACK patching remains normal; HD24connect documents default
  `input1/input2` stereo mapping. The initial implementation uses that default
  pair; configurability is a follow-up.

### JACK rate mismatch

- JACK's server rate is authoritative; the recorder cannot set it. If it differs
  from the song's stored rate, recording proceeds at the JACK rate, like an
  external clock (e.g. a 44.1 kHz song clocked from a 48 kHz BRC).
- Surface the mismatch before the take. STOP does not re-stamp the song rate;
  re-stamping is out of scope here because it is already an implemented feature.

### High sample rates

- `SongEntry::sample_rate` is the raw converter/ADAT rate.
  `effective_sample_rate()` is the timeline/wample rate used by transport,
  locates, and the mixer.
- Capture input runs at the nominal raw song rate, or at the JACK rate when the
  mismatch rule above applies. At 88.2/96 kHz the renderer/mixer keeps working at
  the effective half rate, while capture writes full-rate audio.
- Each logical wample is written to two interleaved physical halves with
  `chanmult = 2`; both halves are written on every capture wample.
- Punch points and loop bounds remain in effective wamples; the capture path maps
  them onto the full-rate write stream. Edges snap to whole logical wamples: both
  halves of the first and last wample are written, even if the REC timestamp falls
  inside a wample.

## Audio/admin split and commit timing

HD24 audio data and FST/admin metadata are logically split. During recording:

- **Audio area**: write audio blocks into clusters that are not currently
  allocated. Only audio data is written to the data area while the transport is
  rolling.
- **Block mapping**: capture writes carry absolute song wamples. Group them by
  `wample / wamples_per_block` to choose the audio block and convert the
  in-block offset with `wample % wamples_per_block`. Never pass an absolute
  wample to the per-block writer; doing so rejected every write past block 0 and
  stopped the transport immediately after REC (`write_block_wamples`).
- **RAM admin mirrors**: allocation has to happen in realtime, so keep the current
  song's 2-sector song entry, 5-sector allocation table, and updated drive-usage
  bits in RAM for the whole take. These are the working copies; the on-disk copies
  stay unchanged until stop.
- **In-process reservations**: keep the in-flight clusters in a reservation map so
  no other allocation in this process can reuse them. Drive-usage bits are updated
  only in the RAM mirror during the take; the on-disk first-zero-word property
  needed by live recovery survives until stop.
- **After the fact (transport stop)**: flush remaining dirty audio blocks, then
  write the RAM admin mirrors and pending metadata in one controlled sequence.
  This mirrors the existing `pending_track_slips` / `playback_stop` pattern.

"After the fact" means once transport stops (normal stop, punch-out-to-stop
workflow, error stop, or user cancel). The stop path becomes a commit barrier.

### Admin updates deferred until stop

- Song length/wamples: starts from the existing song length; the playhead may
  move past the current end during the take, and STOP commits the extended
  length rounded by `actual_wamples`.
- Drive-usage bits for the newly used clusters.
- Allocation runs linking those clusters to the song.
- Manual/rehearse punch locate edits made during the take; auto punches leave the
  stored punch points unchanged.

### Song length rule

- Real-time recording may run past the current song end while free audio
  blocks remain, including recording into a zero-length song.
- STOP commits the final playhead position as the song length, rounded by
  `actual_wamples`, for both the first and later passes. A later pass whose
  final playhead is shorter than the existing length keeps the existing length.
- When the drive runs full the capture sink reports `HD_IS_FULL`, stops
  accepting writes, and the STOP commit still writes the RAM admin mirrors for
  the audio that fitted in the reserved free clusters.
- Tail cleanup follows the maximum recorded song length: at STOP, reserved
  clusters beyond the furthest recorded playhead are released; no silence is
  committed past that point.

### Crash/recovery implication

The HD24 leaves the system area untouched during a take, so power loss can leave
audio on disk with song length 0 and no allocation information. Recovery is
deliberately after the fact:

- Simplified live recovery uses the approximate song length, sample rate, and
  track count, and guesses the start from the first zero 32-bit word in the drive
  usage table.
- General recovery loads a `longliverec.h24` header and sets start/end locate
  points by audition.

Our writer should preserve this model: no system-area writes during a take. The
existing `recover_song_from_power_failure` / header-overlay tooling is the
recovery path. `recover_orphan_clusters` handles a different case: clusters
already marked used but not linked to a song.

### Stop commit order

1. Stop capture and drain queued audio writes.
2. Write the RAM song-entry, allocation-table, and drive-usage mirrors, including
   final wamples on the first pass. Staged punch locate edits are written in the
   same song metadata block before its checksum is finalized.
3. Clear pending admin state, Record Ready, and in-process reservations.

## Crossfades, synchronization, and glitch avoidance

These are required before the feature can be considered production-ready.

### Crossfades

- **Punch in**: crossfade from disk playback to live input on armed tracks.
- **Punch out**: crossfade from live input back to disk playback.
- **Manual REC toggle during play**: same crossfade treatment as punch edges.
- **Stop/end of capture**: fade/crossfade as needed to avoid clicks.

Use a fixed **10 ms** crossfade in song time at both edges of an edit, matching
the HD24 manual (p.64) and original ADAT behavior. The manual specifies the
duration and the -10 ms / +10 ms placement, but not the curve shape. The fade
starts 10 ms before the punch point and ends 10 ms after it, so input capture
needs a 10 ms pre-roll buffer. Crossfade must be sample-accurate in the render
path and applied per armed track, not globally to unarmed tracks. Precalculate
gain tables outside the audio callback whenever the effective rate or selected
curve changes; the callback indexes them by sample offset. Make the curve
configurable, defaulting to linear, with equal-power available for comparison.

### Synchronization

- Capture position is the playback playhead. There is no separate record clock.
- JACK: use callback `frames`, `transport_frame`, and input/output buffers from
  the same process callback.
- PortAudio: use duplex callback frames/time info; do not mix separate input and
  output callbacks in first implementation.
- Routing, punch decision, and write address all use the same wample position.
- A REC event arriving mid-buffer carries its buffer-relative sample offset; the
  renderer starts the edge at that sample rather than at the next buffer boundary.

#### Latency compensation

Loopback and overdub material arrives at the capture callback after the
round-trip backend latency, so writing it at the current playhead stores it late.
The renderer keeps a `capture_latency_wamples` offset and subtracts it from the
write address, so a sample played at timecode X is stored at X:

- PortAudio: `Pa_GetStreamInfo` supplies input and output latency after the
  stream starts; their sum is converted to frames at the stream rate and pushed
  to the renderer through `AudioSource::set_capture_latency_wamples`.
- JACK: `jack_port_get_latency_range` (when the symbol is available) reports the
  capture latency of the input ports and the playback latency of the output
  ports; their maxima are summed per callback.
- Writes whose compensated address falls before the punch-in point are skipped,
  so pre-roll input cannot overwrite audio before the take.
- Monitoring and meters are untouched; only the stored wample address shifts.
- The tail after a punch-out is still gated at the raw playhead, so the final
  latency-sized slice of a take is not captured yet. Extending the capture window
  past punch-out by the latency is a follow-up.

### Glitch avoidance

- Realtime callback: no disk I/O, no metadata commit, no UI, no blocking locks,
  no unbounded allocation.
- Audio writes go to small in-memory ring buffers; each full audio block is handed
  to the background writer immediately at the block boundary, and the final
  partial block is flushed at stop/error. Do not accumulate audio in RAM.
- Use lock-free/SPSC queues or try-lock + bounded pending-write queues between
  callback and writer.
- Preallocate cache blocks, render buffers, and crossfade state before starting.
- If the writer cannot keep up with completed blocks, stop the transport with an
  error rather than corrupting audio silently.
- Keep previous/current/next cache valid around playhead to avoid read stalls.
- Meter/UI updates are decoupled from callback (atomic/lock-free snapshot).

## Control/socket commands

- `rec-record <on|off>` - set the REC button state. The socket only drives the UI;
  the recorder interprets the state change as Record Ready or manual punch in/out
  according to transport state.
- `rec-auto-rec <on|off>` - Auto Record button state (existing socket command).
- `rec-rehearse <on|off>` - Rehearse button state (no audio writes).
- `rec-punch <on|off>` - punch gate button state, if kept separate from Auto Rec.
- `rec-route <l-odd-r-even|r-odd-l-even|mix-to-mono|left-only|right-only>` - routing preset.
- Existing locate/set-locate/arm commands reused.

Snapshot includes record-ready, recording-active, auto-rec, rehearse, punch
enabled, punch in/out, routing, armed tracks, capture rate and rate mismatch.

## Safety and errors

- No `unwrap()`/`expect()` in production code.
- Refuse recording on read-only source, write-protected song, missing input
  backend, or invalid format/rate.
- **Write failure mid-take** (disk full, writer overflow, or other I/O): the
  renderer retains the first error, stops capture and transport, keeps failed
  audio pending for the error stop's drain, clears Record Ready, and surfaces
  `Recording write error: ...` in the status message. Never drop input silently.
- **Stop commit**: audio is drained first, then the RAM mirrors update the song
  entry, allocation table, drive usage and backup metadata; tail reservations are
  released and a failed commit is reported as `Recording commit failed: ...`.
- **Track slip**: disable the track-slip buttons and UI while a take is active,
  and reject socket edits too; no pending track-slip state is needed for recording.
  Playback-only edits still use the existing flush-at-stop behavior.
- **Invalid punch window**: Auto Rec refuses to enable when punch-in is after
  punch-out and the LCD reports `Error: PunchIn > PunchOut`; capture never runs
  with an empty or inverted window.
- **Invalid loop bounds**: Auto Loop refuses to enable when loop start is after
  loop end and the LCD reports `Error: LoopStart > LoopEnd`.
- **Stale punch guard**: punch in/out points are persistent locate points; they
  must never cause capture by themselves. Capture requires explicit active modes
  (`REC` Ready / active recording, and `AUTO REC`/punch gate when used). After any
  punch-out, manual or auto, the REC button dims and Record Ready clears; tracks
  remain armed and further manual punches are allowed. `AUTO REC` remains an
  explicit visible mode until toggled off. Rehearse uses the same timing but never
  writes audio.
- Realtime callback: no blocking UI, no unbounded allocation, minimal locking.

### Mount-time speed test

- Drive mounting includes a bounded sustained-write probe that writes only to the
  FST undo area, sized from `undo_buffer_audio_blocks` and the audio block sector
  count. This region is scratch and is cleared at power-off.
- The probe runs after a normal read/write mount and when Drive Safety is enabled.
  Forced and header-overlaid recovery views are skipped because they are read-only.
- The probe runs for a bounded window (currently 10 seconds, matching the HD24's
  own drive-selection time) and periodically forces cached writes out to the
  medium. This drains operating-system and drive write caches so the result
  reflects sustained media throughput, including full-disk encryption and flush
  stalls, rather than a short cache-absorbed burst.
- The recorder LCD shows `Selecting Image`/`Selecting Device` with a 10-cell
  progress bar and percentage during the scan. The probe runs on a worker thread
  while the UI thread drives the percentage from elapsed wall-clock time, so the
  bar advances smoothly even while a write or flush call blocks. FLTK events are
  pumped while the probe runs, and the progress display takes priority over
  normal LCD updates until the scan finishes.
- The result keeps the whole-window average, the slowest 250 ms slice and the
  longest single write/sync stall. The conservative rate is the lower of the
  average and the worst slice. A fast burst followed by a flush cannot pass.
- The longest single write/sync stall is recorded in the recorder state and
  reported by the control API as `drive_max_stall_ms`, so callers can compare a
  drive's worst stall against the capture ring's buffering budget.
- The gated rate adds 25% headroom above the raw capture rate for metadata,
  fragmentation and background system load.
- The measured throughput is compared with the required capture rate for the
  effective rate, logical-track count and high-rate channel multiplier. Recording
  is refused before a take when the mounted drive cannot sustain that rate.
- While the probe runs, the recorder character display shows `Selecting Image`
  (or `Selecting Device`) on the first line and a 10-cell progress bar plus
  percentage on the second line, matching the HD24.
- The probe samples one bounded window. It cannot predict every later background
  load, thermal throttle or fragmentation pattern, so a successful probe is a
  strong preflight rather than a guarantee.
- Raw external drives have no overlay to discard, so this preflight plus the
  stop-and-commit error path is their protection.

### Future consideration: layered smart drive images (out of scope)

- A smart image could be read as a base image with recording writes going to an
  overlay. On success the overlay could be merged; on failure the overlay could
  be discarded to undo the take. This applies only to smart images, not raw
  external drives, and is not part of this feature.

## Test plan

- `RecorderState` unit tests: record-ready, punch gate, manual/auto punch
  transitions, routing presets, monitor behavior.
- Manual punch repeat: after punch-out REC dims, tracks stay armed, and another
  REC click punches in again.
- Punch validation: setting `punch_out < punch_in` leaves the stored punch-out
  unchanged; setting them equal creates an empty window and Auto Rec does not
  capture.
- Track slip: buttons/UI are disabled and socket edits rejected during active
  recording; playback-only edits still flush at stop.
- Renderer/capture tests with synthetic stereo input: all five routing presets,
  armed/unarmed, punch window, stop/flush.
- Mute/solo: armed tracks are still written when muted or unsoloed; only
  monitoring is affected.
- Metering: recorder meters follow disk/input monitor selection and ignore mixer
  mute/solo/fader; mixer VUs show the audible output. Stopped armed/ALL INPUT
  tracks meter live input without advancing the transport or opening outputs.
- JACK rate mismatch: recording uses the JACK rate, the mismatch is surfaced
  before the take, and STOP leaves the stored song rate unchanged.
- Tail cleanup: reservations beyond the maximum recorded length are released at
  STOP, with no silence written past the final playhead.
- High-rate capture: 88.2/96 kHz writes both halves with `chanmult = 2`, snaps
  edges to whole wamples, and keeps the mixer at the effective rate.
- Input conversion: JACK float and PortAudio input produce 24-bit signed integer
  samples on the write path.
- REC timing: a mid-buffer REC event stamps the exact sample offset; the crossfade
  and first written sample occur there using the pre-roll buffer.
- Latency compensation: with a backend latency of L wamples, input that arrives
  when the playhead is at X+L is stored at X; input whose compensated address is
  before the punch-in is skipped. PortAudio `Pa_GetStreamInfo` and JACK port
  latency ranges are converted to frames with invalid values ignored.
- Crossfade tests: linear default and equal-power both use precomputed tables;
  punch-in/out edges produce ramped transitions with no click-sized discontinuity
  on armed tracks.
- PortAudio: input-device selector, default selection, invalid device/rate error,
  and callback plumbing.
- JACK: `render_jack` captures from `request.inputs` using default `input1/input2`.
- Cache/writer: full blocks flush immediately at block end; partial block flush
  at stop; no long-term audio accumulation in RAM.
- Stop barrier: song-entry, allocation, and drive-usage mirrors unchanged on disk
  during active recording, committed after stop in the documented order.
- Write failures (disk full, overflow, other I/O): transport stops, queued writes
  drain, normal admin commit runs, the error is surfaced, and no input is dropped
  silently.
- Mount speed test: writes only to the undo area, forces cache flushes, uses the
  worst short-window slice plus 25% headroom; a drive below the required capture
  rate is refused before recording; progress is shown on the recorder display.
- Length/recovery: first pass extends song length to the final playhead; later
  passes do not; simulated crash leaves the system area unchanged and audio
  recoverable by the live-recovery workflow.
- Reservation: in-flight clusters are excluded from other allocations in the
  same process; on-disk usage bits are not changed during the take.
- Integration: full page/control snapshot includes new recorder fields.

## Open decisions

- None blocking implementation.

