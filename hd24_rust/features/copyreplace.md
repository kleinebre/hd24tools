# Copy / Replace (naive, file-based)

Add copy/replace (not cut/paste: no timeline shifting).

## Status
- **Copy** (selected tracks, 24-bit multichannel WAV, Ctrl-C, `Copy Region(s)` LCD progress) is implemented in `src/clipboard.rs` and the Edit menu.
- **Replace** (selected tracks, Ctrl-V, undoable as `Replace audio`) is implemented in `src/replace.rs` and the Edit menu.
- **Copy Mix** (selected tracks, stereo float WAV, Ctrl-Shift-C, `Copy Mix` LCD progress) is implemented in `src/clipboard.rs` and the Edit menu.

## Scope
- **Copy**: copies selected tracks (multichannel) in edit-in/out range.
- **Copy Mix**: copies stereo mixdown (Mixer Left/Right) in edit-in/out range, with non-selected tracks muted.
- **Replace**: overwrites selected tracks at current timecode (playback cursor), extending song as needed. Undoable.
- Naive implementation is acceptable (reliable across later edits/undo changes). In-place optimization can come later.

## Clarified (2026-xx)
- **Clipboard storage**: single multitrack WAV file in a temp directory (e.g. OS temp/`hd24tools_clipboard/clipboard.wav`). Normal Copy: 24-bit PCM WAV. Copy Mix: 32-bit float stereo WAV allowed (matches existing mixdown export); Replace/import path must accept float and normalize to 24-bit.
- **Implementation path**: Copy/Copy Mix use existing export primitives/transfer-engine paths (no auto-split). Replace uses WAV decode/import-normalization + direct track write APIs (not Copy-to-PC export path).
- **Size limit**: error on Copy if resulting clipboard WAV would exceed **1 GiB**. Check **before** copy/transfer starts. Estimate: `bytes_per_sample * frames_per_channel * output_channel_count + 44` bytes, where `frames_per_channel = wample_count * song.chanmult()`. Normal Copy: 24-bit PCM (`bytes_per_sample=3`), `output_channel_count = selected track count`. Copy Mix: float stereo (`bytes_per_sample=4`, `output_channel_count=2`). No autosplit.
- **Lifecycle**: clear clipboard on app startup and on normal exit. (Clipboard may persist across songs/projects/drives during a session.)
- **Copy source range**: edit in/out, same validation as "reverse track".
- **Copy Mix**: same source semantics as transferring "Mixer Left/Right" from HD24->PC tab, with non-selected tracks muted. Result is written as 32-bit float stereo WAV. Uses current mixer state/routing consistent with that export path without mutating the stored mixer state.
- **Replace target position**: current timecode == playback cursor (wample).
- **Replace length**: clipboard length in wamples. If cursor + length exceeds song length, extend song (silence any gap between old end and cursor; then overwrite replaced region).
- **Track mapping**: replace applies to selected target tracks; source channels map by modulo over clipboard channel order (`target_i -> clipboard_i % clipboard_channels`). Source channel order is selected-track ascending order at copy time.
- **Safety**: one undoable operation for replace (including any song extension). Reject when read-only/write-protected/no tracks selected/invalid range/no clipboard/rate mismatch.

## Errors (define in implementation)
- Copy/Copy Mix: `No tracks selected for Copy` / `No tracks selected for Copy Mix`, `No edit range set` / `Invalid edit range`, `Edit range exceeds song length`, `Copy of data is too long` (pre-check), read/export/write errors.
- Replace: `No clipboard`, `Clipboard is invalid`, `Clipboard sample rate does not match song`, `No tracks selected for Replace`, `Selected track count is not a multiple of clipboard channel count`, `Drive is read only` / `Song is write protected`, read/decode/write errors.
- All operations: show status/LCD message; no panic.

## Implementation notes (agreed)
- **UI**: Edit menu after current separator: `Copy` (Ctrl-C), `Copy Mix` (Ctrl-Shift-C), `Replace` (Ctrl-V), then separator. Disable `Replace` when no clipboard or target selected-track count is not an integer multiple of clipboard channel count (also disable when no selection / incompatible state as needed). Refresh this state whenever recorder track selection changes.
- **Clipboard state**: keep clipboard channel count in memory (set by Copy/Copy Mix, cleared on startup/exit/clear). Copy sets count = selected track count; Copy Mix sets count = 2. Replace enabled only when clipboard exists and `target_selected_count % clipboard_channel_count == 0` (and other required state is valid).
- **Copy**: validate selected tracks + edit in/out range (same as reverse). Pre-check size (`frames_per_channel = wamples * chanmult`); export selected tracks to temp clipboard WAV (24-bit PCM, multichannel, track order ascending). Atomic write.
- **Copy Mix**: same range validation; export stereo mixdown with non-selected tracks muted using current mixer semantics (HD24->PC Mixer Left/Right equivalent). Write 32-bit float stereo WAV clipboard (allowed). Pre-check size.
- **Replace**: decode clipboard WAV (PCM/float supported by import decoder, normalized to 24-bit). Validate clipboard/rate/selection/multiple rule. If `cursor + clip_wamples > song_wamples`, extend song first so gap old_end->cursor is silent; then write mapped channels (`target_i -> src_i % src_count`) to selected tracks at cursor. Entire replace = one undo layer (`Replace audio`) on undo stack.
- **Crossfade on paste**: follow existing crossfade setting/behavior (default on). Apply short crossfade at Replace boundaries only; no crossfading for transfers/Copy/Copy Mix exports. Future Edit-menu toggle is out of scope.
- **Progress**: report Track Paste progress during track writes, not only between tracks, so long pastes keep the LCD and UI responsive.
- **APIs/primitives**: export via existing audio/transfer export primitives; replace reuses `pcm_input` decode/normalization, `set_song_length_on_source`, `SongAudio` write primitives. Existing `import_wav_to_track*` is not a direct paste-at-offset API (writes from 0 / whole-import semantics) but confirms reusable building blocks.
- **Clipboard lifecycle**: temp dir file (e.g. `std::env::temp_dir()/hd24tools/clipboard.wav`), atomic temp+rename, remove stale clipboard on startup and normal exit.
- **Tests**: range validation, 1GiB pre-check, mapping/multiple rule, clipboard read/write roundtrip (PCM + float), replace extend+undo behavior.

