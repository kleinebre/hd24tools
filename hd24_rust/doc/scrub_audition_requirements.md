# Scrub Audition & Meter Requirements (future work)

Captures desired behaviour for the jog/scrub wheel before implementation.
Source intent: C++ `button_scrub_call()` in
`src/frontend/ui_recorder.fl` (orig tree), which seeks `300 * delta` frames
and auditions the traversed snippet.

Status: not implemented. Stop+REW / stop+FFWD scrubbing is explicitly out of
scope for the first implementation and is future work.

## State model

- Scrubbing is a **playback state**, not a transient UI-only event.
- While the jog/scrub wheel is dragged, the deck is treated as being in a
  scrub playback state even though the transport is `Stopped`.
- That state must drive the same audio and metering paths as normal playback;
  it must not be a separate side channel that bypasses the mixer or meters.

## Audio requirements

- On each drag delta, seek `300 * delta` wamples, clamped to
  `0 .. song_wamples` (matching the C++ wheel).
- Audition the wample span between the pre-seek and post-seek positions:
  read the traversed snippet, time-stretch it to the output buffer size, and
  play it while dragging.
- Route the audition through the normal mixer (per-channel fader, pan, mute,
  solo, EQ, global bypass, master gain) so it sounds like playback.
- Do not audition while normal playback is active; the moved span is already
  audible there.

## Meter-level requirements

- Track VU meters must update from the auditioned, post-mixer samples using
  the same peak semantics as playback.
- Master L/R meters must update from the mixed master output using the same
  peak semantics as playback.
- Meter readings must reflect the audio actually traversed, not the resting
  position after the seek.
- Ballistics, peak-hold and decay must be identical to normal playback; do
  not invent scrub-specific smoothing.
- On drag direction reversal, meters must follow the new direction with no
  stale hold beyond the normal release behaviour.
- After the wheel is released and no audition is queued, meters must decay to
  zero exactly as they do on transport stop.
- Meter updates must be serviced by the audio render callback that produces
  the audition frames, not only by the ~30 ms UI timer, so short drags still
  register.

## Acceptance checks (for the future implementation)

- Rendering scrub frames while the transport is `Stopped` yields non-zero
  track and master peak values.
- Peak values track the traversed span (forward and reverse difference).
- After the burst completes, peaks return to zero like a normal stop.
- Audition obeys mixer settings (mute/solo/fader/pan/master).
