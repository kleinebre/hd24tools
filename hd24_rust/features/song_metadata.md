# Song Metadata

## Status

Planning only. This document does not change the on-disk format yet.

Sources:

- `../doc/ADATFS.txt`, especially the song info layout, checksum rules, FST
  backup rules, and "HD24tools extensions to FST".
- `IDEAS.md:37-38`, which calls for storing data in zero-track songs.
- `features/track_slip.txt` and `features/realtime_recording.md` for spec style.
- Existing WAV, mixer, transfer and import code noted below.

## Goal

Keep small, non-audio metadata with an HD24 song and make it travel with the
song:

- A stable unique ID per song, independent of song name or song slot.
- Short track labels such as `kick`, `snare top`, `guitar 1`, `overhead L`.
  These should be usable as mixer strip labels.
- Free-form song notes.
- Mixer settings, stored as the existing TOML-like/INI-style `.mix` text.
- A user area for further free-form files such as sequencer projects, album
  art, session documents and delivery notes.
- Portability through WAV files and drive-to-drive transfers, so a studio can
  exchange a complete project in a single drive image.

The metadata song is a data container, not an audio song. It must contain no
audio data. Audio still lives only in ordinary song audio allocations.

## Background and constraints

ADATFS stores each song as a 2-sector metadata block followed by a 5-sector
file allocation table (`../doc/ADATFS.txt:312-322`). The metadata block holds

- short and long song names,
- sample rate, bit depth and song length,
- write-protect flags,
- 24 track-slip words at `0x58-0xb7`,
- locate points at `0xb8-0x1e3`,
- the 64-byte long song name at `0x3b8-0x3e7`.

All FST metadata is byte-swapped in 32-bit words on disk
(`../doc/ADATFS.txt:5-17`). A metadata block ends with a start-sector
signature and a 32-bit checksum whose word sum must be zero
(`../doc/ADATFS.txt:70-96`). The Rust equivalents are
`WordSwapSource` in `src/fst/swap.rs` and `finalize_metadata_block_at()` in
`src/fst/checksum.rs:15`.

FST metadata blocks are mirrored at the end of the drive. Updating only the
primary copy makes the drive inconsistent; the HD24 may later restore the
backup over our change (`../doc/ADATFS.txt:25-51`, `src/fst/commit.rs`).

The ADATFS extension proposal asks for a unique song identifier at
`0x3a0-0x3bf` and says the HD24 does not touch these bytes, even after
scandisk, and copies them with the song (`../doc/ADATFS.txt:561-568`). There is
a conflict: `0x3b8-0x3bf` overlaps the first eight bytes of the long song name
(`../doc/ADATFS.txt:466`). This design must not use that overlap.

The proposal also suggests using a zero-track song as a data area
(`../doc/ADATFS.txt:570-580`). A zero-track song cannot be armed or played as
audio, survives scandisk, and can be copied by the HD24. It still consumes a
song entry and data clusters.

Current Rust code cannot create zero-track songs:

- `build_empty_song()` rejects zero logical channels at
  `src/fst/song_entry.rs:155-157`.
- The interlace calculations divide by the physical channel count at
  `src/fst/song_entry.rs:164-200`.
- `wamples_per_block()` rejects zero physical channels at
  `src/fst/song_entry.rs:214-220`.
- The GUI new-song dialog only offers 1-24 tracks.

The existing "HD24tools-specific extensions" option is only UI and settings
state today:

- `src/bin/hd24connect/options_dialog.rs:7-14` describes three modes: pure
  Alesis FST, header stamping only, and data storage on HD24.
- `src/bin/hd24connect/settings.rs:21` stores `safety_fstmode`.
- No write path currently consumes it.

That safety setting must gate all work in this feature.

WAV support is currently audio-only:

- `parse_chunks()` accepts `fmt ` and `data` and skips every other chunk at
  `src/wav.rs:83-105`.
- `WavWriter::write_header()` writes a fixed 44-byte RIFF header at
  `src/wav.rs:318-335`; there are no `LIST`, `INFO` or custom chunks.
- Per-track export filenames are planned in `src/transfer.rs:405-425`.
- PC-to-drive import creates a new song at
  `src/import.rs:266-339` and does not currently read metadata.
- There is no Rust drive-to-drive song copy path yet. A new path must be added
  beside drive-to-PC and PC-to-drive transfer.

Mixer settings already have a text format:

- `MixerState::to_mix_text()` and `from_mix_text()` at
  `src/mixer.rs:440-518` use C++-compatible `[Track=N]` and `[Master]`
  key=value sections.
- This is TOML-like/INI-style text, not a serde TOML dependency.
- The format stores solo, mute, fader, pan and four EQ bands per track, plus
  master EQ, mono and master fader.
- Unknown keys are ignored by the parser, so storing the raw text verbatim
  helps preserve forward compatibility.

## Scope

### First implementation

- Add an optional stable 16-byte ID to each ordinary song entry.
- Add a dedicated opt-in zero-track metadata song per project.
- Store one logical metadata record per song ID in that song's data area.
- Store up to 24 short logical track labels, 1-based, matching mixer strips.
  High sample rate songs still use logical tracks, not the two physical halves.
- Store free-form song notes.
- Store the raw `.mix` mixer settings text for the song.
- Store user files in a per-song user area with names, types and checksums.
- Embed metadata in exported WAV files and extract it on import.
- Rebuild metadata on a target drive during song or project transfer when the
  target supports it.
- Read and display labels in the Mixer tab and song catalog.
- Add explicit read/write tools through the library API and socket commands.
- Write tests for every parser, encoder, mutation, transfer and UI path.

### Later, not in the first cut

- Automatic application of stored mixer settings when merely selecting a
  song. Apply must remain an explicit user action.
- Per-track notes rather than one song note.
- FAT filesystem inside the data song.
- Very large DAW project bundles embedded inside WAV files.
- AIFF metadata embedding.
- Waveform or analysis caches.

The first data song should feel like a small floppy: one versioned container,
not a general-purpose filesystem. On the drive image, user files may be larger
than a real floppy, but the core record should stay small enough to duplicate
into WAV files.

## Topology decision: project-wide vs song-specific

### Option A: one metadata song per project

The project has one zero-track data song. Inside it, records are keyed by song
ID.

Pros:

- Uses one song slot per project instead of one per audio song.
- Easy to find: the project already owns a list of song entries.
- Project copy/move carries all metadata with the project.
- One place to put project notes and shared defaults.
- Fewer allocation tables, checksums and backup mirrors to maintain.
- Matches the ADATFS proposal's `projdata` and flat `songdata` idea.

Cons:

- Copying one audio song without copying the metadata song loses its metadata
  unless the target metadata song is updated too.
- Deleting the metadata song loses all metadata for the project.
- A project using all 99 song slots has no free slot for the data song.
- Concurrency needs a single writer because many song records share one blob.

### Option B: one metadata song per audio song

Each audio song has a paired zero-track metadata song.

Pros:

- Strong one-to-one association if both songs are copied together.
- A damaged metadata song affects only one audio song.
- Deleting an audio song can delete its paired metadata song.

Cons:

- Doubles song entries in the worst case and leaves only 49 audio songs per
  project if every song has a metadata song.
- Fills the HD24 song list with zero-track songs.
- Copying only the audio song still breaks the link unless our tool knows to
  copy the pair.
- Many small containers waste allocation-table entries and clusters.
- More FST mirrors and checksums to update for each edit.
- Metadata does not naturally travel with a song moved between projects.

### Recommendation

Use Option A: one metadata song per project, with per-song records keyed by the
stable song ID. Add a drive-wide ID lookup so a song moved to another project
can find its record in the source project's metadata song. When a song or its
WAVs are transferred to a target that supports metadata, rebuild the record in
the destination project's metadata song.

The storage topology does not define ownership. Ownership belongs to the song
ID. The metadata song is only the current container.

This keeps the user-visible cost to one song slot per project, makes project
copies self-contained, and still gives each audio song its own metadata.

The metadata song should be visually marked as data, hidden from normal audio
song lists by default, and selectable through an explicit "data songs" filter
or metadata dialog.

## Stable song ID

### On-disk field

Use bytes `0x3a0-0x3af` of the 2-sector song entry: 16 bytes for a UUID-like
identifier.

- `0x3a0-0x3af`: 16-byte ID, displayed in canonical hyphenated form.
- `0x3b0-0x3b7`: reserved for a future format/flags word; write zero for v1.
- `0x3b8-0x3bf`: never touched; this is part of the long song name.

This stays inside the ADATFS-tested untouched range while avoiding the long
name conflict.

### Rules

- All zero means "no ID assigned".
- Generate a random version-4-like ID when metadata is first enabled for a
  song, including when importing a WAV that has no metadata chunk.
- Never renumber on rename, move, WAV export, WAV import or project copy.
- Copy the ID with the song in every transfer path.
- A genuinely new song gets a new ID.
- If a WAV supplies an ID, use it for the imported song.
- Refuse to overwrite a non-zero ID unless the user explicitly requests an ID
  repair.
- Read-only tools may display the ID but must never generate or write one.
- Pure FST mode must not write the ID.
- Header-stamping mode allows only the ID write.
- Data-storage mode allows ID writes, metadata songs and user files.

The parser should expose the ID through `SongEntry`, and the catalog should
show a short form such as the first eight hex digits when "show IDs" is
enabled.

## Metadata song layout

### Song entry

Create the data song through a dedicated builder, not by relaxing
`build_empty_song()` for all callers. Factor out shared byte helpers so the two
builders do not duplicate logic.

For a zero-track data song:

- logical and physical channel count fields are zero;
- interlace and wample fields that divide by track count are zero;
- song length in wamples is zero;
- audio block count equals the sum of the allocation table's block counts;
- allocation entries point only to clusters in the audio data area;
- track slip and locate points are unused;
- the song name is clearly data-oriented, for example `HD24_META`;
- optional: set write-protect after a completed edit to reduce accidental
  HD24 writes, but allow our writer to clear/restore it during an update.

The builder must not call `SongAudio::new()` or any audio path. Playback,
record, export and transfer must reject a zero-track data song before they
attempt to derive audio geometry.

Compatibility with a real HD24 must be verified before trusting this format on
a production drive. The ADATFS document reports good results, but the Rust
code has no zero-track fixture yet.

### Data area

The metadata payload lives in the data area in whole clusters.

- Use the allocation table already attached to the metadata song.
- Set drive-usage bits for every allocated cluster.
- Recompute the superblock free-cluster count.
- Recalculate allocation table, song metadata, project and drive-usage
  checksums and signatures.
- Mirror all changed FST sectors through `commit_sectors()`.
- Do not pass payload bytes through `WordSwapSource`; FST metadata is
  word-swapped, arbitrary data is not.
- Never allocate below `DATA_AREA_SECTOR` or into the backup mirror area.
- Grow by allocating new whole clusters. Prefer copy-on-write: write a new
  container to free clusters, commit FST tables, then release old clusters.
  If a write fails, leave the old container allocated and report the error.

Existing private helpers such as `allocation_runs()`, `write_allocation_table()`
and `write_drive_usage()` in `src/mutation.rs` are close to reusable, but they
are currently tied to audio block/wample calculations. Refactor them into a
cluster-based API usable by both recording and metadata songs.

### Logical container format

Use a small versioned binary container in the first implementation. Avoid a
new JSON or TOML dependency; encode with length-prefixed big-endian fields.

Container header:

- magic: `HD24META1`
- format version: u16
- flags: u16
- header size: u32
- payload length: u32
- record count: u32
- generation counter: u64
- header checksum: u32

Index records:

- song ID: 16 bytes
- record offset: u32
- record length: u32
- record checksum: u32

Song record:

- song ID: 16 bytes
- schema version: u16
- flags: u16
- track count: u8, 0-24
- reserved: u8
- 24 length-prefixed UTF-8 track labels; missing labels are empty strings
- one length-prefixed UTF-8 song note
- one length-prefixed raw `.mix` text blob; empty means no stored mix
- length-prefixed sections for user files and future structured data

Section type IDs for v1:

- `MIXR`: raw `.mix` text kept verbatim.
- `USER`: user file manifest and bytes.
- `XTRA`: future structured extension fields.

A user file entry contains:

- file name as UTF-8, with only safe flat names or relative path components;
- media type such as `application/x-application`, `image/jpeg`,
  `audio/midi` or `application/octet-stream`;
- byte length: u64;
- checksum: u32;
- payload bytes.

Limits for v1:

- track label: 16 UTF-8 bytes, truncated on write with a warning in the tool
  API;
- song note: 4096 UTF-8 bytes;
- raw `.mix` text: 64 KiB;
- user file name: 255 UTF-8 bytes;
- user area on drive: warn above 16 MiB per song; allocation capacity is the
  hard limit;
- WAV-embedded user files: warn and skip above 1 MiB per file unless the user
  explicitly requests inclusion; export a sidecar manifest instead.

Use a simple word-sum-to-zero checksum per header and record, matching the FST
convention. Invalid lengths, unknown versions, duplicate IDs, unsafe user file
names, bad checksums and duplicate section IDs must produce a typed error,
never a panic.

## Transport

Metadata must be treated as part of the song, not as local drive state.

### WAV export

When exporting song audio to WAV:

- embed a RIFF chunk with four-character ID `HD24` in every track WAV;
- the chunk payload is the serialized song metadata record for that song;
- include the song ID, song name, source project name, track number, track
  label, song notes, raw `.mix` text and a manifest of user files;
- include small user files directly; for large files, include only the
  manifest entry and report that the file remains in the drive image;
- add `LIST`/`INFO` chunks with `INAM`, `ICMT` and `ISFT` as human-readable
  fallbacks for tools that ignore custom chunks;
- pad chunk data to an even byte count;
- update RIFF and chunk sizes in `finish()`;
- leave the canonical 44-byte output unchanged when no metadata is requested.

This requires extending `WavWriter` beyond its fixed header at
`src/wav.rs:318-335`. Add an optional metadata argument through
`AudioWriter`/`AudioSpec` or a new metadata-aware writer constructor; do not
put song-specific logic inside the low-level PCM writer.

### WAV import

When importing one or more WAV files:

- read and validate the `HD24` chunk before creating the song;
- preserve the song ID and apply track labels from the chunk;
- store the `.mix` text if the target can write metadata;
- reconstruct the user area from embedded files;
- if the chunk is absent, generate a new ID and proceed with audio only;
- if the chunk is invalid or from an unknown version, warn and proceed with
  audio only unless strict mode is enabled;
- group multiple track WAVs by song ID, but allow an explicit "new song"
  override when reimporting separate takes.

`parse_chunks()` at `src/wav.rs:83-105` must retain unknown chunks instead of
discarding them. Keep `PcmInput` audio-only and add a separate
`read_wav_metadata()` API so existing PCM consumers are unaffected.

### Drive-to-drive transfer

A new Rust transfer path should copy a song between drive images without a PC
WAV round trip:

1. Read the source song entry, allocation table and metadata record.
2. Plan the target song before writing audio: project, free song slot, sample
   rate, track count, clusters and allocation capacity.
3. Check target metadata capability: writable source, safety mode, free or
   existing metadata song, free clusters and supported container version.
4. Copy audio wamples into the target song allocations.
5. Write the same song ID and metadata record into the target metadata song.
6. Rebuild the user area on the target, including user files.
7. Commit FST admin mirrors after audio and metadata writes complete.

If the target cannot store metadata, still allow the audio copy, but report a
clear warning and offer to export the metadata as a WAV chunk or sidecar
container. Never silently drop metadata during a song transfer.

For project transfers, copy the metadata song as an ordinary song entry and
carry all records and user files with it.

### Single drive image exchange

The main use case is a studio sending one drive image containing:

- all audio songs,
- locate points and track slip already in each song entry,
- the project metadata song,
- per-song labels, notes, `.mix` text and user files.

This is why the user area must be stored on the drive image even when WAV
embedding is limited. The drive image is the complete exchange unit; WAV files
are a partial exchange unit for individual song audio.

## Library model

Add a side-effect-free domain model, roughly:

- `SongId`
- `TrackLabels`
- `SongNotes`
- `MixText`
- `UserFile`
- `SongMetadata`
- `MetadataContainer`
- `MetadataLookup`
- `AudioMetadata`
- `MetadataCapability`
- `MetadataTransferReport`

Suggested module split:

- `src/song_id.rs`: ID parsing, formatting and generation.
- `src/song_metadata.rs`: container and record encode/decode/validation.
- `src/wav_metadata.rs`: WAV chunk encode/decode.
- `src/fst/song_entry.rs`: parse/write the ID field and zero-track support.
- `src/mutation.rs`: opt-in writes, cluster changes and commit ordering.
- `src/transfer.rs`: embed metadata during export and transfer reports.
- `src/import.rs`: extract metadata during import.
- `src/catalog.rs`: read-only lookup for frontends.
- `src/bin/hd24connect/mixer.rs`: label display and explicit `.mix` apply.

Keep logic, data and I/O separate. UI code must not decide on-disk layout.

## Other useful studio exchange data

These are candidates for future structured fields. They are listed here so the
schema can reserve space without implementing all of them now:

- SMPTE/timecode start offset and session timebase.
- Tempo and meter map, if later added to the tool.
- Named locate/cue markers and punch points in human-readable form.
- Track roles and groups: drums, bass, vocals, guitars, overdubs.
- Track colors for mixer and file browser display.
- Mic, preamp, DI and input routing notes per track.
- Take/version name, parent song ID and alternate-take relationships.
- Audio delivery settings: target sample rate, bit depth, dither and
  loudness/normalization target.
- Per-file SHA-256 or similar checksums for transfer verification.
- Artist, album, work title, composer and ISRC or other rights identifiers.
- Studio/engineer/contact information and session date.
- Original drive image identifier and HD24 firmware/tool versions.
- Plugin chains, console snapshots and outboard notes, probably as user files
  rather than structured v1 fields.

Avoid adding all of these to v1. Reserve section IDs and keep unknown sections
skippable.

## Workflows

### First enable

1. User selects a song and chooses "Enable metadata".
2. Tool checks writable source, safety mode and write protection.
3. If the song has no ID, generate one.
4. Find the project metadata song; create it if absent and confirmed.
5. Write the ID and the empty metadata record in one controlled update.
6. Refresh the catalog and mixer labels.

### Edit labels, notes or mix

1. Load the record by song ID.
2. Validate and truncate input according to v1 limits.
3. Store `.mix` text verbatim; do not rewrite it through the parser.
4. Write a new container to free clusters if growth is needed.
5. Commit FST admin changes and mirrors.
6. Release old clusters only after commit succeeds.
7. Surface failures with an explicit status message.

### Add or replace user files

1. Validate the file name, size, type and checksum.
2. Store bytes verbatim in the metadata container.
3. Grow the data song allocation as needed.
4. Update the user file manifest and record checksum.
5. Report any file that cannot be embedded in future WAV exports.

### Export WAV files

1. Load the song metadata record, if present.
2. Pass a per-track `AudioMetadata` snapshot to the WAV writer.
3. Embed the `HD24` chunk and fallback `LIST`/`INFO` chunks.
4. Update RIFF sizes when the file is finished.
5. Report skipped large user files in the transfer log.

### Import WAV files

1. Read audio and metadata chunks independently.
2. Create one song for files sharing the same metadata song ID.
3. Write the ID to the new song entry when allowed.
4. Rebuild labels, notes, `.mix` text and user files on the target.
5. If the target cannot write metadata, keep a pending metadata record in the
   import report and offer sidecar output.
6. Never renumber an ID supplied by a valid chunk.

### Copy or move a song

- Library-assisted copy carries both the song ID and its metadata record.
- Rename never changes the ID.
- Move to another project copies the metadata record into the destination
  project's data song.
- Drive-to-drive copy rebuilds the record and user area on the target.
- HD24-only copy of an audio song leaves the record in the source project;
  a later metadata write finds it by ID and copies it forward.
- Duplicate IDs on a drive are an error state. Show both songs and require an
  explicit merge, keep-one or regenerate choice.

### Delete

Do not delete a metadata record immediately when an audio song is deleted;
keep it as a tombstone so undo and accidental deletion recovery remain
possible. Provide an explicit "purge orphan metadata" action.

## UI and tools

### Mixer

- Show the selected song's logical track labels on the mixer strips.
- Missing labels fall back to `Track 01`, `Track 02`, and so on.
- Labels are read from the catalog model; the mixer does not read raw sectors.
- Add an explicit "Apply stored mix" action using `from_mix_text()`.
- Preserve the raw `.mix` text when saving metadata; do not normalize it.
- Long or malformed labels must be clipped by the widget, not allowed to break
  layout.
- If an HTML frontend is added later, use `apply_template_raw()` for templates
  and `html_escape()` only for user-facing label text; verify no double
  escaping.

### Catalog/song tab

- Add a metadata status column or indicator when IDs are shown.
- Show zero-track data songs only when a data-song filter is enabled.
- Add an editor for track labels, song notes and raw `.mix` text.
- Add a user file list with add, remove and extract actions.
- Save explicitly; do not write from a playback/realtime callback.
- Disable editing for read-only images, write-protected songs, pure FST mode,
  and during an active recording take.

### Transfer/import dialogs

- Show whether metadata will be embedded, rebuilt or omitted.
- Warn when a target drive cannot store metadata.
- Warn when large user files are skipped for WAV embedding.
- Include metadata outcomes in transfer reports.

### Socket API

Add commands once the library API is stable:

- `meta-id <project> <song>`: show or generate an ID, subject to safety mode.
- `meta-track-name <project> <song> <track> <name>`: set one label.
- `meta-notes <project> <song> <text>`: set song notes.
- `meta-mix <project> <song> <path>`: import raw `.mix` text into metadata.
- `meta-mix-apply <project> <song>`: explicitly apply the stored mix.
- `meta-user-add <project> <song> <path> <name>`: add a user file.
- `meta-user-list <project> <song>`: list user files and checksums.
- `meta-user-extract <project> <song> <name> <path>`: extract a user file.
- `meta-show <project> <song>`: dump the current metadata record.
- `meta-create-data-song <project>`: opt-in container creation.

All commands must return clear errors for read-only mode, missing ID, missing
container, duplicate ID, invalid payload, unsafe file name and unsupported
target.

## Documentation

When implemented, update:

- `README.md` with the metadata workflow, safety-mode behavior and WAV
  embedding rules.
- `socket_api.md` with the new commands.
- `HD24.md` and user-facing transfer documentation with single-drive-image
  exchange instructions.
- This feature file with status and any format decisions changed during
  implementation.
- Inline rustdoc for all new public types and functions.

## Test plan

Follow the repository TDD convention: tests live in `test.rs` or `tests.rs`
beside the module.

Unit tests:

- ID field parses all-zero as unset and preserves a non-zero UUID.
- Writing an ID leaves `0x3b8-0x3bf` and the long name unchanged.
- Metadata checksum and sector signature are valid after an ID write.
- Backup mirrors are updated for changed FST sectors.
- Zero-track builder produces channel/interlace fields that do not trigger
  audio geometry errors.
- Playback, recording and export reject a zero-track data song.
- Container encode/decode round-trips empty labels, 24 labels and Unicode
  labels.
- Truncation is by UTF-8 byte length and never splits a code point.
- Raw `.mix` text round-trips byte-for-byte, including unknown keys.
- User files round-trip with exact bytes, name, type and checksum.
- Unsafe user file names, path traversal and duplicate names are rejected.
- Invalid magic, version, lengths, record offsets, checksums and duplicate IDs
  return errors.
- Cluster allocation grows the container, preserves the old record until the
  new commit succeeds, and releases old clusters afterward.
- Allocation invariants hold: cluster alignment, data-area start, usage bits,
  free-cluster count and allocation block totals.
- Copy/move logic preserves IDs and creates or updates target records.
- Duplicate ID detection reports both conflicting song entries.
- WAV metadata chunk round-trips with labels, notes, `.mix` text and small user
  files.
- WAV parser still ignores unrelated chunks and keeps audio decode unchanged.
- WAV writer keeps the canonical 44-byte header when metadata is absent.
- Odd-length metadata chunks are padded and RIFF sizes stay correct.
- WAV import preserves the supplied song ID and applies labels and mix text.
- Invalid WAV metadata is reported and does not corrupt audio import.
- Drive-to-drive planner reports missing target capability before any write.
- Target rebuild writes the same ID, record and user files when supported.
- Unsupported target reports metadata omission and can emit a sidecar.

Integration tests:

- Create a metadata song in a synthetic drive image, reopen it through the
  catalog, and read the record back by ID.
- Export a song to WAV, import it into a second synthetic image, and verify
  the ID, labels, notes, `.mix` text and user files survive.
- Copy a song between two synthetic drive images and verify target metadata
  reconstruction.
- Copy a song to a read-only, pure-FST or full target image and verify the
  audio result and metadata warning.
- Render a full page/UI snapshot with track labels and notes; verify user text
  is escaped in HTML, template tags are not escaped, and no double escaping
  occurs.
- Verify data songs are hidden by default and visible with the filter.
- Verify pure FST mode leaves the image byte-identical after a metadata edit
  attempt.
- Verify header-stamping mode writes only the ID.
- Verify data-storage mode writes the ID and container but no audio samples.
- Verify a write failure leaves the previous container readable.
- Verify a copied song with the same ID finds its metadata in another project.

Quality checks:

- `cargo test`
- `make quality`
- `cargo build` with 0 warnings and 0 errors.
- No `unwrap()` or `expect()` in production code.
- All new public items have rustdoc.

## Open decisions

- Final container checksum: reuse the FST word-sum convention or add a CRC-32.
- Exact WAV chunk payload layout: full `HD24META1` container or a reduced
  per-song record.
- Whether to mark the data song write-protected after each completed edit.
- Exact behavior for HD24-only copies when duplicate IDs appear on one drive.
- Whether mixer text should have a single snapshot slot or a small history.
- Default limit for embedded user files in WAV exports.
- Whether one drive-wide data song should be supported in addition to the
  per-project song.
- Real-HD24 validation of zero-track creation, scandisk and project copy.
