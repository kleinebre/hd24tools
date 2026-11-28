# CPU Bottlenecks (Realtime Audio Playback)

Focus: realtime playback path (`PortAudio` callback → `PlaybackRenderer` → mixer). Based on code inspection; no profiling data.

## Hot path

- `src/audio_backend.rs:8` - `AUDIO_FRAMES_PER_BUFFER = 512`.
- `src/audio_backend.rs:306-311` - PortAudio callback `try_lock`s `Arc<Mutex<dyn AudioSource>>`, renders while holding lock, fills silence on contention.
- `src/playback.rs:186-239` - `PlaybackRenderer::render()` renders up to 512 frames/callback, reads per track/wample, decodes, mixes.
- `src/mixer.rs:367-413` - `mix_frame()` applies mute/solo/EQ/fader/pan/master per frame.

At 48 kHz this is ~93.75 callbacks/s.

## Suspected bottlenecks

| Confidence | Bottleneck | Evidence | Impact | Quick win |
|---|---|---|---|---|
| High | **24× full-block disk reads on same block boundary** | `render()` reads same `position` for all tracks (`playback.rs:203-223`). Each track has its own `TrackBlockCache` (`playback.rs:61-65,153-162`); miss reloads `read_track_block()` (`playback.rs:98-107`). `read_block()` allocates `vec![0u8; self.block_bytes]` and does synchronous `source.read_sectors(...)` (`audio.rs:402-415`). `read_track_block()` extracts/copies into another `Vec` (`audio.rs:417-443`). Audio block is `AUDIO_BLOCK_SECTORS = 0x480` = 589,824 bytes (`format.rs:18`). | On a boundary, all 24 tracks miss in the same callback: 24 blocking reads + 24×576KB alloc/fill + 24 output `Vec`s. ~8192 wamples/block @48kHz => ~141 boundary events/s, ~80 MB/s read/alloc churn and underrun risk. | Read/decode one physical block once per boundary, deinterleave all tracks into a shared cache; reuse buffers. |
| High | **Synchronous file I/O inside audio callback/lock** | Callback holds source lock for whole render (`audio_backend.rs:307-311`). Cache miss performs blocking disk read inside render (`playback.rs:99-107`, `audio.rs:412-414`). `try_lock` contention returns silence (`audio_backend.rs:310`). | Any disk stall can exceed 10.7 ms buffer budget; lock contention causes audible dropouts. | Prefetch next block(s) on a background thread/ring buffer; never do disk I/O in callback; separate control/peak state from RT render lock. |
| High | **Heap allocation per sample in callback** | `WampleSource::read_wample()` returns `Vec<u8>` and does `bytes.to_vec()` on every call (`playback.rs:86,126`). Called per track/frame (`playback.rs:207-209`). Render also allocates `samples = Vec::with_capacity(tracks)` per frame (`playback.rs:205`). | 512×24 = 12,288 small allocations/callback for sample bytes, plus 512 frame vectors/callback; ~1.15M+ allocs/s at 48 kHz. | Change `read_wample` to fill caller scratch / return cached slice or decoded `i32`; use fixed-size per-frame sample buffer on renderer. |
| High | **Per-frame gain math with `powf`** | `mix_frame()` scans solo each frame (`mixer.rs:368`), computes `fader_to_gain(channel.fader)` per active channel (`mixer.rs:394`) and master (`mixer.rs:408`). `fader_to_gain()` uses `10.0_f64.powf(...)` (`mixer.rs:608-612`). | 48 kHz × 24 channels ≈ 1.15M `powf` calls/s, plus master; unnecessary transcendental work in RT path. | Cache linear channel/master gains and pan coefficients on state change; cache `any_solo`; recompute only when mixer changes. |
| Medium | **Avoidable per-callback/per-frame work** | `meter_peaks.fill(0.0)` and `mixer.clear_peaks()` every callback (`playback.rs:191-192`). Per-frame `Vec` for mixed samples (`playback.rs:205`). Decode/peak logic runs per track/sample in tight loop (`playback.rs:210-221`). | Constant RT overhead; less severe than I/O/alloc/gain issues. | Use fixed scratch arrays/fields on renderer; avoid per-frame allocations; consider peak-hold/atomic polling strategy instead of clearing every callback. |

## Notes

- No regex hot path found in crate dependencies/code.
- No DB/web layer in this crate; main RT risk is disk I/O and allocations inside the PortAudio callback.
- These are static code-reading findings; confirm with profiling (`perf`, flamegraph) before optimizing.