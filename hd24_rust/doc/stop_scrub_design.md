# Stop+REW / Stop+FFWD Scrub - Design

Status: implemented (STOP+REW/FFWD varispeed scrub, jog wheel still seek-only).

Manual references (ADAT HD24 Reference Manual):
- p.35: `REW`/`FFWD` jump five seconds; hold with `STOP` to scrub
  backwards/forwards; `STOP` pressed with `REW`/`FFWD` plays audio at slow
  speed ("scrub").
- p.41: pressing and holding `STOP` then `REW` lights `PLAY`+`REW` and plays
  audio at a very slow speed, increasing the longer it is held; the speed
  "starts at a very slow crawl, then advances to several times play speed".
  Releasing both buttons turns those LEDs off and lights `STOP`.
- p.57: only tracks currently in Track Edit mode are heard during scrub; if
  none are selected, all tracks scrub.

See also `scrub_audition_requirements.md` for the shared meter requirements
(scrubbing is a playback state).

## Decisions

- Activation: STOP is latched held by right-click; REW/FFWD scrub while
  physically held (hold to scrub), release stops.
- Releasing REW/FFWD resets the ramp, so the next press starts again at the
  slow crawl (`SCRUB_MIN_RATE`).
- Audio: varispeed resampling (pitch changes, tape-style).
- Speed ramp while held: from `SCRUB_MIN_RATE` up to `SCRUB_MAX_RATE` over
  `SCRUB_RAMP_HOLD_SECONDS`, then stays at `SCRUB_MAX_RATE`.
- Direction: REW = backward (negative), FFWD = forward (positive).

Named constants (single source of truth; not magic numbers):

- `SCRUB_MIN_RATE: f64 = 0.1` - starting slow-crawl speed (play-speed
  multiple).
- `SCRUB_MAX_RATE: f64 = 2.0` - top scrub speed.
- `SCRUB_RAMP_HOLD_SECONDS: f64 = 3.0` - hold time to ramp from min to max.

## Latch / UI behaviour

- Add `HeldButton::Stop` alongside the existing `SetLocate`, `Record`,
  `Play` variants.
- Right-click STOP: stop the transport, then latch `Stop`.
- Right-click another transport button replaces the latch; STOP is no longer
  held.
- Left-click STOP: if latched, release the latch (transport stays stopped);
  otherwise normal stop. This preserves the usual "held until something else
  is right-clicked or STOP is left-clicked" rule.
- REW/FFWD with STOP not held: unchanged one-shot five-second seek.
- REW/FFWD with STOP held: custom `handle()`.
  - Push: start scrubbing in that direction.
  - Released/Leave: stop scrubbing.
  - Pressing the opposite direction reverses the scrub.
- LEDs while scrubbing: `PLAY` + the active direction LED lit; on release
  both off and `STOP` on.

## Transport state

- Add `TransportState::Scrubbing` (a playback state, not a UI-only event).
- Render path treats `Playing` and `Scrubbing` as audible states; `Paused`
  and `Stopped` stay silent.
- On scrub start: ensure a stopped playback session exists (lazy ensure, so
  scrubbing works before the first PLAY), set `Scrubbing` plus the scrub run
  parameters.
- On scrub release: set `Stopped`, keep the audio backend alive so the next
  scrub starts without a restart delay.
- Audit all `TransportState` matches for the new variant.

## Scrub run parameters

Stored in `PlaybackRenderer` as an optional `ScrubRun`:

- `direction`: forward/backward.
- `frames_held`: output frames rendered since start (drives the ramp);
  reset to zero each time REW/FFWD is released so every press starts at
  `SCRUB_MIN_RATE`.
- `position`: fractional wample cursor seeded from the recorder position.
- Rate for the current frame:
  stays at min for `SCRUB_RAMP_DELAY_SECONDS`, then ramps linearly to max over `SCRUB_RAMP_HOLD_SECONDS`.
  `elapsed = frames_held / sample_rate`.
- Advance: `position += direction * rate` per output frame.

## Audio rendering

- Add a scrub branch to `render`, `render_with_input` and the `jack` path,
  before the normal Playing loop, mirroring the earlier audition approach.
- Read source samples directly (no prefetch ring) because the cursor is
  fractional and may move backwards.
- Fractional read: read the two neighbouring wamples
  (`floor(position)`, `floor(position)+1`) and linearly interpolate per track.
- At the boundaries: clamp to `0..song_wamples`; emit silence beyond the
  edge but keep the scrubbing state until release.
- Mix through the normal mixer (fader/pan/mute/solo/EQ/bypass/master) and
  update track + master meters from the mixed output, exactly like playback.
- Keep `recorder.position_wample` in sync with the rounded cursor so the LCD
  time and locate slider follow the scrub.

## Commands and plumbing

- Add `RecorderCommand::ScrubStart(ScrubDirection)` and
  `RecorderCommand::ScrubStop` (`ScrubDirection::{Forward, Backward}`).
- `apply_recorder_command` handles them: ensure session, update recorder
  state, drive the renderer.
- Optional socket surface, e.g. `rec-scrub forward|backward` and
  `rec-scrub stop`, using the existing command routing.
- Releasing the latch, pressing STOP, or starting playback stops any active
  scrub.

## Meters

Per `scrub_audition_requirements.md`:
- Track and master meters update from the post-mixer scrub audio via the
  audio callback (not only the ~30 ms UI timer).
- Same ballistics/peak-hold as playback; decay to zero on release.
- Meter values reflect the traversed audio, including direction reversals.

## Files to change

- `src/recorder.rs`: `TransportState::Scrubbing`; start/stop scrub helpers.
- `src/playback.rs`: `ScrubRun`, rate ramp, fractional interpolation, render
  integration, tests.
- `src/bin/hd24connect/recorder.rs`: `HeldButton::Stop`, scrub hold helpers.
- `src/bin/hd24connect/fluid_setup.rs`: STOP right-click latch, REW/FFWD
  custom handlers, LED updates.
- `src/bin/hd24connect.rs`: scrub commands, session ensure, dispatch.
- `src/bin/hd24connect/control.rs` (or command module): command enum/parse.
- Docs: this file, `HD24_gaps.md`, `STATUS.md`.

## Tests

- Unit: ramp values at 0 s, 1.5 s, 3 s, beyond; release resets the ramp to
  `SCRUB_MIN_RATE` on the next press; forward vs backward position
  advancement; clamping at start/end; interpolation of a ramp source;
  meters non-zero during scrub and zero after release.
- Bin/UI: right-click STOP latches and stops transport; STOP held + REW/FFWD
  starts/stops scrub; opposite direction reverses; left-click STOP releases
  the latch; REW/FFWD without STOP still jumps five seconds; latch replaced
  by another right-click.

## Out of scope

- Jog-wheel audio audition (separate, reverted).
- Scrubbing only edit-selected tracks (no recorder edit-track selection yet;
  scrub all tracks for now).
- Stop+REW/FFWD while recording.
