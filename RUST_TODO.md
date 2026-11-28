# Rust Port TODO

Last updated: 2026-11-28

This file lists only unfinished work for the C++ to Rust port. The former
`TODO.txt` gap list was merged here and completed items were removed. See
`STATUS.md` for a record of completed work.

- Original plan: `HD24.md`
- Rust crate: `hd24_rust/`
- C++ reference: `src/`
- Format references: `doc/ADATFS.txt`, `doc/smart_drive_images.txt`,
  `doc/SYXformat.txt`

JACK transport control, port persistence and server-shutdown handling are
complete; no JACK-specific TODO items remain. See `STATUS.md` sections
"JACK transport and port persistence fix" and "JACK server shutdown handling".

Linux/macOS/Windows automatic drive detection, Windows drive sizing and portable
audio-library loading are complete; see `STATUS.md` section "Windows DLL loading
and cross-platform checks (this session)".

The superblock cluster-word quick-format calculation is fixed in both the Rust
formatter and the C++ reference copies; see `STATUS.md` section "Superblock
cluster-word formatter fix".

The control socket now carries the full `CopyFormat` value and reports canonical
`<format>_<bits>_<channels>` names. The full GUI suite exposed a stale-snapshot
bug that a name-filtered `copy` test run missed; `Command::CopyFormat` now
refreshes the snapshot via the directly named `copy_format_command_updates_snapshot`
test. `src/main.rs` is now the `describe_image` example, and the manually created
C++ Windows installer is out of scope. Generated build, test, and firmware
artifacts are ignored through the root `.gitignore`.

## Goals

- Port HD24tools from C++ to Rust in small, testable steps.
- Keep model, business logic and I/O separate so a future CLI or GUI can reuse
  the same library.
- Support raw drive devices, raw drive images and smart drive images through
  one `SectorSource` abstraction.
- Preserve the original safety rules while adding tests and clear errors.
- Reach CLI compatibility for the existing command-line tools where practical.
- Port the GUI incrementally with an MVC split so actionable logic stays in
  the library and can later be reused by an HTML frontend.

## Non-negotiable constraints

- Production code must not use `unwrap()` or `expect()`; tests may use them.
- Tests must live in `test.rs` or `tests.rs` files.
- Code must remain ASCII except for human-readable strings/comments when needed.
- Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test`
  on the local platform before declaring a task done. For platform-specific code
  that cannot run locally, provide platform-gated tests and a passing
  cross-compile check; native test execution is deferred to that platform.
- Do not duplicate parsers, source opening logic or byte helpers. Extend the
  existing module instead. If a duplicate is unavoidable, use an `_oc_old`
  suffix and list it at the end of the task.
- Drive Safety controls writes: Read only is the default, Read/write permits
  device writes, and a failed read/write device open retries read-only.
- Every FST metadata change must recalculate the affected sector/block
  checksums and create/update the corresponding FST/header backup; the HD24
  recorder rejects updated drives without a consistent FST backup.
- `hd24hexview` writes require `--expert`.
- Header-file mode may write only the header file, never the drive data area.
- Force-opened sources are read-only recovery sources. They do not enable drive
  writes even when Drive Safety is set to Read/write.
- Audio data must never be word-swapped. Word swapping applies to FST metadata
  only.

## Known non-goals

- The C++ `--test` built-in self-test is intentionally dropped; the Rust test
  suite is deemed sufficient. `hd24connect --maint` is also dropped as a
  debug-only diagnostic, and `--wavefix` is dropped because it only sets an
  unused flag in this C++ snapshot.
- C++ REC and Rehearse callbacks are inert, and its Save/Load mixer menu items
  are inactive. Inert Rust buttons match that behavior.
- C++ batch-transfer widgets are hidden and deactivated.
- Resampling is out of scope; C++ ignores source-rate metadata as a conversion
  factor and Rust should not add it.
- The FST undo area is reserved and undocumented; handle it only after its
  on-disk behavior is documented and tested.
- Hex dump (`dddd:dddd` versus `{:08X}`) and `freesec` output differences are
  accepted. Raw `hd24towav` defaults to 48 kHz and adds image-mode extraction,
  32-bit output and safer output naming.
- The GUI control socket is a Rust-only testing aid with no C++ equivalent.
- The GUI uses the bundled FLTK build; system FLTK 1.3.8 cannot work with the
  fltk-rs 1.5 API used here.
- `hd24bin2syx` is a Rust addition; C++ only has `hd24syx2bin`.
- MTP-only devices are not automatically detected; only USB mass-storage block
  devices are exposed through the OS block-device namespace.
- The manually created C++ Windows installer in `src/installer/setup.cpp` is out
  of scope for the Rust port; modern Windows packaging tools are a better fit.

## Functionality gaps

These are the remaining differences from the original C++ tools. The tasks
below hold the actionable steps.

1. `hd24wavefix` is missing (deprioritised). C++ has a simple mono WAV/AIFF
   `*_fixed` repair from Recovery > Wavefix..., plus a standalone CLI with
   mask/pass options. Evidence: `src/lib/hd24utils.cpp:1154`,
   `src/frontend/ui_hd24connect.fl:1998-2040`,
   `src/hd24wavefix.cpp:190-264`, `hd24_rust/src/bin/hd24connect.rs:2548`.
2. PC-to-HD24 input handling is partial. C++ converts samples to signed 24-bit
   integers and writes them to the selected logical channel; the song format
   controls consecutive versus two-physical-channel high-rate layout. Preferred
   input is 24-bit audio at the song rate, but source rate and bit depth should
   only trigger a warning. Rust still returns
   `ImportError::SampleRateMismatch` and reads WAV only, versus C++ libsndfile
   formats. Evidence: `src/lib/hd24transferengine.cpp:2350-2449`,
   `hd24_rust/src/wav.rs:179-189`, `hd24_rust/src/import.rs:486-490`,
   `hd24_rust/README.md:263-272`.
3. Documentation needs reconciliation against the current code in
   `hd24_rust/README.md`, `STATUS.md`, `HD24.md` and this file. Evidence:
   `hd24_rust/README.md:289-290`, `STATUS.md:853-855`.
4. Final help/argument review remains.

## Definition of done

A task is done only when:

- New behaviour has unit and/or integration coverage.
- Inline documentation exists for public library APIs.
- Relevant format notes or user documentation are updated.
- Tests pass on the local platform. For non-native platforms, implementation
  and platform-gated tests must be present and the cross-compile check must
  pass; native tests are deferred to that platform.
- The crate builds with zero errors and zero warnings on the local platform and
  on each non-native target that is checked.
- The no-`unwrap`/`expect` rule still holds for production code.

Completed tasks are removed from this file once the checklist item is done.

## Commands

```sh
cd hd24_rust
make all
make check
make test
rustup target add x86_64-apple-darwin x86_64-pc-windows-gnu
cargo check --target x86_64-apple-darwin --no-default-features --lib --tests
cargo check --target x86_64-pc-windows-gnu --no-default-features --lib --tests
cargo run -- --dev=../images/longliverec.h24
cargo run -- --dev=../images/longliverec.h24 --audio-backend=jack
cargo run --bin hd24info -- ../images/longliverec.h24
cargo run --example describe_image -- ../images/longliverec.h24
cargo run --bin hd24create -- --size=40G --output=drive40g.h24
printf 'freesec\nq\n' | cargo run --bin hd24hexview -- ../images/longliverec.h24
cargo run --bin hd24syx2bin -- hd24_os_v121.syx hd24_os_v121.bin
cargo run --bin hd24bin2syx -- hd24_os_v121.bin hd24_os_v121_mod.syx
```

Windows and macOS platform-specific tests are deferred to native hosts.

## Useful reference files

- `src/lib/hd24fs.cpp` - FST open/read/write, drive detection, header files.
- `src/lib/hd24song.cpp` - song metadata, allocation, audio block access.
- `src/lib/hd24project.cpp` - project metadata.
- `src/lib/hd24transferengine.cpp` - transfer and audio preparation.
- `src/lib/hd24sndfile.cpp` - raw/WAV output plumbing.
- `src/lib/hd24utils.cpp` - header saving, image creation and utility routines.
- `src/lib/hd24driveimage.cpp` - smart drive image container.
- `src/lib/convertlib.cpp` - byte order and hex helpers.
- `src/hd24hexview.cpp` - interactive hex viewer reference.
- `src/hd24info.cpp` - info tool reference.
- `src/hd24towav.cpp` - WAV conversion reference.
- `src/hd24syx2bin.cpp` - SysEx conversion reference.
- `src/hd24wavefix.cpp` - waveform repair reference.
- `doc/ADATFS.txt` - main FST layout reference.
- `doc/ADATFS_corrected.txt` - confirmed superblock layout and offset `0x40` formula.
- `doc/smart_drive_images.txt` - smart image format.
- `doc/SYXformat.txt` - SysEx format.

## Remaining work

### P0: PC-to-HD24 input handling

- [ ] Warn and continue on a source-rate mismatch instead of returning
      `ImportError::SampleRateMismatch`; never resample.
- [ ] Warn when source bit depth is not 24 bits; preferred input is 24-bit
      audio at the song's sample rate.
- [ ] Add AIFF/libsndfile-equivalent input support and the C++ source-rate
      policy; reuse the existing reader and PCM conversion paths.
- [ ] Add compatibility fixtures and warning assertions for rate mismatch,
      non-24-bit input, channel count and bit-depth conversion.

### P0: Validation and documentation

- [ ] Validate a mutated image with FST backup mirrors on a real HD24 recorder.
- [ ] Reconcile `hd24_rust/README.md`, `STATUS.md` and `HD24.md` with the
      current code after each remaining item is resolved.
- [ ] Keep this file current after each completed milestone.

### P1: Control socket and CLI review

- [ ] Recheck all C++ help text and argument compatibility.

### P1: GUI writes

- [ ] Port recorded-audio writes after the mutable FST context exists.

### P2: FST mutation context

- [ ] Add a mutable FST context that owns the source and caches metadata.
- [ ] Handle the undo area only after its on-disk behavior is documented and
      tested; commit currently protects the reserved undo and audio areas.

### P2: Platform support

- [ ] Run the Windows-only and macOS-only tests on native hosts; implementation
      and cross-compile checks are already complete.

### Deprioritised: hd24wavefix

- [ ] Port the simple Recovery > Wavefix... GUI repair and wire its status item.
- [ ] Port mask handling and bit-permutation logic.
- [ ] Port sample/delta filtering and multi-pass repair.
- [ ] Port compatibility flags: `--simple`, `--passes`, `--mask`, `--invert`,
      `--noinvert`, `--print`, `--test`.
- [ ] Add focused tests for mask permutations and sample reconstruction.
- [ ] Keep large repair runs out of normal unit tests.
