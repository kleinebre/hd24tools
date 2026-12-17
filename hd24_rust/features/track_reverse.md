# Track Reverse

## Status

Implemented. The on-disk format is unchanged: only audio samples inside the
selected edit range are rewritten.

Sources:

- `IDEAS.md:11`, which calls for "Reverse selection".
- `../doc/ADATFS.txt`, especially the song-info layout, FST backup rules,
  locate-point layout and audio-block allocation.
- `features/track_slip.txt` and `features/song_metadata.md` for plan style.
- `src/fst/locate_points.rs` for edit-start/edit-end locate-point indexes.
- `src/audio.rs` for raw wample reads and writes.
- `src/mutation.rs` and `src/import.rs` for existing safe audio edits.
- `src/bin/hd24connect.rs` for selected tracks, menus and edit-point UI.

## Goal

Reverse the audio between the edit-start and edit-end locate points on every
selected logical track, in place. The rest of each track, all unselected
tracks, all locate points, mixer settings, track slips and song metadata must
remain unchanged.

The operation is destructive at the logical level but writes only to an undo
overlay. It requires a selected song, one or more selected tracks, write mode,
stopped recording and stopped playback. It no longer asks for confirmation;
Edit > Undo reverts it through the layered undo stack.

## Semantics

- `LOCATE_EDIT_IN` (index 23) is the start of the reversed range.
- `LOCATE_EDIT_OUT` (index 24) is the end of the reversed range.
- Positions are wample offsets from the start of the song, as stored in the
  locate-point table.
- The range is half-open: `[edit_in, edit_out)`. `edit_out` is the first wample
  after the selection, as in the C++ copy/transfer code, which uses
  `endoffset - startoffset` as the transfer length.
- If `edit_in >= edit_out`, do nothing and report that the edit range is empty
  or invalid. Do not silently swap the points.
- Clamp both points to the song length. Reject the operation if the resulting
  range exceeds `song.wamples`.
- Reversal is sample-accurate. Wamples are moved as units, and at 88.2/96 kHz
  the two samples inside each wample are also swapped. Thus `[A1,A2,B1,B2]`
  becomes `[B2,B1,A2,A1]`.
- At all rates, reverse only samples inside the selected track's region of
  each audio block. Do not re-order tracks or touch other channels.

## Background and constraints

ADATFS audio is stored in fixed-size blocks listed in the song's file
allocation table. `SongAudio` maps a song to its block sectors and exposes:

- `read_track_wamples(source, track, start, count)` for raw wample bytes.
- `write_track_wamples(source, track, start, &samples)` for the same raw
  wample byte layout.

`write_track_wamples()` checks wample alignment, range and track number, and
re-writes each affected audio block. It does not change metadata. It expects
the same layout produced by `read_track_wamples()`, including the
even/odd half interleave used at high sample rates. Reversing sample-sized
units in that buffer reverses wample order and, at high rates, swaps the two
samples in each wample.

`WordSwapSource` must wrap the `SectorSource` for FST metadata, but audio data
is never word-swapped. `src/import.rs` already uses that split: it wraps the
source for metadata operations and calls `SongAudio` methods with
`source.inner_mut()`.

All audio writes must be safe:

- Open through `open_sector_source(path, OpenMode::ReadWrite)`.
- Refuse read-only sources and write-protected songs.
- Keep write mode and recording-state checks in the UI.
- Do not change allocation or song length.
- Do not write metadata sectors; no FST checksum or backup update is needed.

The GUI selection is `recorder::state().track_selected`, and
`selected_track_indices()` already converts it to zero-based logical track
indices. The edit menu already has "Set Edit Start" and "Set Edit End" entries
which write `LOCATE_EDIT_IN` and `LOCATE_EDIT_OUT` from the cursor.

## Scope

### First implementation

- Add a core operation that reverses one track over an explicit wample range.
- Add a higher-level operation that reads edit-in/edit-out from a song,
  validates them, and reverses the selected tracks.
- Add a Read-only source and write-protected song guard to both operations.
- Add a GUI menu action "Reverse audio" under `&Tools`.
- Register the edit as a named "Reverse audio" layer on the GUI undo stack
  instead of asking for confirmation.
- Report success/failure per track in the status LCD/output, like Generate.
- Unit tests at the library level and GUI tests for menu wiring and selection.

### Explicitly out of scope

- Reverse playback or scrub direction.
- Non-destructive/preview reverse.
- Reversing the loop, punch, song-start or user locate ranges.
- Changing edit points after the reverse.
- Drag/drop or waveform UI changes.
- Undo of individual tracks independently; undo applies to the whole reverse layer.

## Design

### Core API

Put the audio edit in a new small module, `src/reverse.rs`, because it edits
audio rather than metadata and is not an import path. Re-export it from
`src/lib.rs`.

```rust
pub enum ReverseError {
    Sector(SectorError),
    Audio(AudioError),
    ReadOnly,
    WriteProtected,
    InvalidRange(&'static str),
}

pub fn reverse_track_wamples(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    track: u32,
    start_wample: u32,
    end_wample: u32,
) -> Result<(), ReverseError>;

pub fn reverse_edit_range(
    path: impl AsRef<Path>,
    project_index: usize,
    song_index: usize,
    tracks: &[u32],
) -> Result<usize, ReverseError>;
```

`reverse_edit_range()` reads the two locate points from the song metadata and
calls `reverse_track_wamples()` for each track. It returns the number of
tracks changed.

Both functions validate before writing. Keep the validation in pure helpers
so it can be unit tested without a drive image:

```rust
pub fn validated_range(
    edit_in: u32,
    edit_out: u32,
    song_wamples: u32,
) -> Result<(u32, u32), ReverseError>;

pub fn reverse_samples(samples: &mut [i32]);
```

`reverse_samples()` reverses decoded `i32` samples in place. `SongAudio`
returns raw big-endian sample bytes but accepts decoded `i32` values when
writing, so the implementation decodes each chunk with `decode_be_sample()`,
reverses the `Vec<i32>`, and lets `write_track_wamples()` re-encode it. This
reverses wample order and, at high rates where each wample holds two samples,
also swaps the two samples inside each wample.

### Reversal algorithm

Let `X = audio.wamples_per_block()`, `left = edit_in`, `right = edit_out` and
`remaining = right - left`. `X` is positive for all supported songs. For one
track:

1. Locate the song with the metadata helper and build `SongAudio`.
2. Validate `project_index`/`song_index`, track number, writable source,
   write-protect flag and `[start, end)` range.
3. While `remaining >= 2 * X`, work on two block-sized chunks:
   - Read `X` wamples from `left` into `head`.
   - Read `X` wamples from `right - X` into `tail`.
   - Reverse sample units in `head` and `tail`.
   - Write `tail` at `left` and `head` at `right - X`.
   - Discard any cached audio block so the next read fetches fresh sectors.
   - Set `left += X`, `right -= X`, `remaining -= 2 * X`.
4. If `remaining > 0`, read the central span of at most `2 * X - 1` wamples,
   reverse its sample units, and write it back at `left`.
5. Refresh playback/waveform caches after the last write.

Because both chunks are read before either write, and because `remaining >=
2 * X` keeps the two destinations disjoint, this is a safe in-place reversal.
A single forward pass would be wrong: after a block is written reversed, a
later pass treating that location as the other end could read and reverse it
again, restoring the original order. The two-ended walk always advances past
finished data, so each wample is read once and written once. Memory is bounded
by two blocks, or one central span of less than two blocks, instead of the
whole song. Use `AudioBlockCache` only within one read call; do not carry it
across writes.

### GUI

- Add `&Tools/&Reverse audio` with the other Tools actions in `build_window()`.
- Add `MenuAction::ReverseEditRange` to the enum, `menu_action()` mapping and
  `apply_menu_action()` dispatch.
- Implement `reverse_edit_range_ui()` beside `generate_ui()` in
  `src/bin/hd24connect.rs`.
- Use `selected_song("reverse audio")`, `selected_track_indices()`,
  `require_write_mode()` and `recording_is_active()` checks.
- Read `LOCATE_EDIT_IN`/`LOCATE_EDIT_OUT` through
  `reverse_edit_range_on_source()`.
- Open a typed `UndoStackSource`, name the active layer "Reverse audio" and
  route all writes through it. No confirmation prompt is shown.
- Call `reverse_edit_range_on_source()` once per selected track, collect
  errors as `track {n}: {error}`, sync the undo layer and print one status
  message.
- Call `refresh_catalog(&catalog.path)` and `update_snapshot()` at the end.
- Do not refresh while playback is active; the operation is an offline edit.
  If playing, report that playback must stop first, matching track-slip and
  generate behavior.

### Menu and test impact

The menu-label test in `src/bin/hd24connect/tests.rs` asserts the full label
list and filters out edit-menu labels by name. It includes the new label in
the expected list and filters `&Undo`/`&Redo` as edit-menu labels.

## Tests

All tests go in files named `test.rs` or `tests.rs`.

### Library tests

In `src/reverse/tests.rs`:

- `validated_range_accepts_a_selection_and_rejects_bad_ones`: equal, inverted
  and out-of-song positions are rejected.
- `reverse_samples_reverses_sample_units`: `[A1,A2,B1,B2]` becomes
  `[B2,B1,A2,A1]`; bytes inside each sample are not byte-swapped.
- Using a small synthetic image with known wamples at both rates:
  - range length `2 * X`: head and tail blocks are swapped and reversed;
  - range length `2 * X + 1`: head/tail blocks are swapped and the middle
    wample is reversed, including its high-rate sample pair;
  - range length `< 2 * X`: only the central span is reversed;
  - unselected neighboring track is bit-identical;
  - audio before and after the range is bit-identical;
  - 96 kHz pairs become `[B2,B1,A2,A1]`;
  - double reverse restores the original bytes.
- Read-only source and write-protected song are rejected without writes.
- Invalid track and out-of-range track are rejected without writes.
- `reverse_edit_range()` uses `LOCATE_EDIT_IN`/`LOCATE_EDIT_OUT`, not loop or
  punch points.

Use the existing test image helpers in `src/tests/support.rs` where possible.
If no helper can create a short known song with arbitrary wamples, add one
there rather than duplicating image setup.

### GUI tests

In `src/bin/hd24connect/tests.rs`:

- Menu contains the exact `&Tools/&Reverse audio` label and maps to
  `MenuAction::ReverseEditRange`.
- No selected tracks: LCD shows the no-track-selected message and no write
  attempt occurs.
- Edit range empty: a status message is shown and no write attempt occurs.
- Read-only mode: status message is shown and no write attempt occurs.
- Recording active: status message is shown and no write attempt occurs.
- No confirmation prompt is used.
- Successful two-track selection: both tracks are reversed on the undo layer,
  status reports two tracks, and Edit > Undo is enabled.

## Documentation

Update `README.md` with one sentence about the new Edit menu action. Add a
short "Track reverse" subsection to the user documentation in `HD24.md`
covering edit-in/edit-out behavior, the half-open range, the swap of the two
samples inside high-rate wamples, and the destructive overwrite warning.

## Delivery order

1. Add `src/reverse.rs` with pure range validation and byte reversal helpers,
   plus tests.
2. Add `reverse_track_wamples()` and `reverse_edit_range()` with synthetic
   image tests.
3. Re-export the API from `src/lib.rs`.
4. Add the GUI action and dispatch, with tests.
5. Run `cargo test --features gui`, `cargo clippy --all-targets --features gui -- -D warnings`
   and `cargo fmt --check`.
6. Update README and `HD24.md`.
