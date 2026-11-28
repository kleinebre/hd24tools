# CPU Bottlenecks (Realtime Audio Playback)

Focus: realtime playback path (`PortAudio` callback → `PlaybackRenderer` → mixer). Based on code inspection; no profiling data.

## Hot path

- `src/audio_backend.rs:8` - `AUDIO_FRAMES_PER_BUFFER = 512`.
- `src/audio_backend.rs:306-311` - PortAudio callback `try_lock`s `Arc<Mutex<dyn AudioSource>>`, renders while holding lock, fills silence on contention.
- `src/playback.rs:186-239` - `PlaybackRenderer::render()` renders up to 512 frames/callback, reads per track/wample, decodes, mixes.
- `src/mixer.rs:367-413` - `mix_frame()` applies mute/solo/EQ/fader/pan/master per frame.

At 48 kHz this is ~93.75 callbacks/s.

## Suspected bottlenecks

| Confidence | Bottleneck | Status | Notes |
|---|---|---|---|
| High | **24× full-block disk reads on the same block boundary** | Fixed | `SongWampleSource` keeps previous/current/next blocks centred on the playhead in a four-slot ring; entering a cached neighbour rotates the ring and reads only the new outer block from the spare slot, preserving about ±170 ms of cached audio. Each buffer has a modified flag reset on disk load, and samples past the end of the image decode as silence. `SongAudio::read_block_into()` reuses the slot allocation instead of zeroing a fresh 576 KiB buffer. |
| High | **Synchronous file I/O inside the audio callback/lock** | Open | Cache refills and neighbour prefetch still happen on the render thread while the source lock is held. A background prefetcher would remove the remaining stall and dropout risk. |
| High | **Heap allocation per sample in the callback** | Fixed | `WampleSource::read_sample()` returns a decoded `i32`; `SongWampleSource` reads a borrowed slice from the cached block. The renderer keeps a reusable `frame_samples` buffer instead of allocating one `Vec` per frame. |
| High | **Per-frame gain math with `powf`** | Open | `mix_frame()` still scans solo and recomputes fader/master gains each frame. Caching gains on mixer state change would remove ~1.15M `powf` calls/s at 48 kHz. |
| Medium | **Avoidable per-callback/per-frame work** | Partly fixed | Per-frame scratch allocations are gone. Meter and mixer peak clearing still runs every callback. |

## Notes

- No regex hot path found in crate dependencies/code.
- No DB/web layer in this crate; main RT risk is disk I/O and allocations inside the PortAudio callback.
- These are static code-reading findings; confirm with profiling (`perf`, flamegraph) before optimizing.