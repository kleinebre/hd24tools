# Firmware FST reverse-engineering notes

Runtime address = `0x30070000 + file offset`.

These notes annotate only code paths where the mapping between the
ColdFire assembly and a C-like structure is clear. Unconfirmed guesses
are marked as such.

Status: `sub_300c7038` is not the FST parser. It is a file-system
status/error dispatcher. `sub_300a4e98` is a song-info accessor, not a
superblock parser. The main FST parser has not been located yet.


## 1. `sub_300c7038`: status/error dispatcher

Location: file `0x057038`, runtime `0x300c7038`, size 8370 bytes.

Evidence strings: `" Still Pending"`, `"    Complete"`,
`"Engine Error But"`, `" No Error Code"`.

The function takes an error/status code and a second argument, then
dispatches through two jump tables. The entry code is:

```
0x057044  movel %fp@(8),%d7       ; d7 = code
0x057048  cmpl #503,%d7
0x05704e  bnes 0x5706a           ; if (code == 503) { ... }
...
0x05706a  tstw %fp@(14)          ; if (arg14 == 0)
0x05706e  bnes 0x5707c
0x057070  pea %fp@(-40)          ;    init(&local_40)
0x057074  jsr 0x3007ee2c
0x05707c  clrl %sp@-             ; some_init(0, 0, 0)
0x05707e  clrl %sp@-
0x057080  clrl %sp@-
0x057082  jsr 0x3007e8a8
0x05708c  movel %d7,%d0          ; d0 = code
0x05708e  cmpl #315,%d0
0x057094  bgtw 0x57446           ; if (code > 315) goto 0x57446
0x057098  beqw 0x58170           ; if (code == 315) goto 0x58170
0x05709c  cmpl #7,%d0
0x0570a2  bgts 0x570d4           ; if (code > 7) use table 2
0x0570a4  beqw 0x577ea           ; if (code == 7) goto 0x577ea
0x0570a8  cmpl #6,%d0
0x0570ae  bhiw 0x59084           ; if (code > 6) goto 0x59084
0x0570b2  moveal %pc@(0x570b8,%d0:l:4),%a0
0x0570b6  jmp %a0@               ; goto *jt1[code]
```

C-like reconstruction:

```c
int32_t fs_status_dispatch(uint32_t code, uint16_t arg14)
{
    if (code == 503) {
        /* startup/special case at 0x57050 */
    }
    if (arg14 == 0)
        init_status(&local_40);
    some_init(0, 0, 0);

    if (code > 315)
        goto L_57446;
    if (code == 315)
        goto L_58170;

    if (code > 7) {
        code -= 100;
        if (code > 214)
            goto L_59084;
        goto *jt2[code];
    }

    if (code == 7)
        goto L_577ea;
    if (code > 6)
        goto L_59084;
    goto *jt1[code];
}
```

Jump table 1 at `0x570b8` (codes 0..6):

```
0x300c7670  code 0
0x300c769e  code 1
0x300c76cc  code 2
0x300c76fa  code 3
0x300c7728  code 4
0x300c7756  code 5
0x300c7784  code 6
```

Jump table 2 at `0x570ea` (code-100, 215 entries):

```
0x300c77e0  codes 100
0x300c780e  codes 101
0x300c783c  codes 102
0x300c904c  codes 103-199 and 240-299
0x300c786a  code 200
0x300c7898  codes 201-202
...
0x300c7e86  code 300
0x300c7eb4  code 301
...
0x300c810a  code 314
```

The code range 103..199 and 240..299 shares the handler at
`0x300c904c`. The remaining codes 200..239 and 300..314 have individual
handlers in the range `0x300c786a..0x300c810a`.

String table reference:

```
0x05770a  pea 0x300c9180       ; status string table base
```

Conclusion: this is a large error/status-code to message dispatcher.
It is not the ADAT FST parser. It has no direct callers in the linear
call graph; it may be a task entry or called indirectly.


## 2. `sub_300a4e98`: song-info accessor

Location: file `0x034e98`, runtime `0x300a4e98`, size 378 bytes.

Arguments:

```
fp@(10)  int16_t  song_index
fp@(12)  void *   output
```

Global table: `0x30017e94`, record size `0x46` (70) bytes.
Output structure size: `0x74` (116) bytes.

C-like reconstruction:

```c
typedef struct {
    uint8_t  field0;
    char     name[...];
    ...
    uint32_t field44;
    uint32_t field48;
    ...
    uint16_t field64;
    uint32_t field68;
    uint32_t field6c;
    uint8_t  field70;
    uint8_t  field71;
} song_info;

void get_song_info(int16_t song_index, song_info *out)
{
    if (song_index < 0 ||
        song_index > 98 ||
        song_index > (int16_t)global_300034c0 - 1) {
        memset(out, 0, 0x74);
        return;
    }

    const uint8_t *rec =
        (const uint8_t *)0x30017e94 + (uint32_t)song_index * 0x46;

    out->field0 = rec[0];
    strcpy(&out->name, (const char *)rec + 4);

    if ((uint16_t)global_300199a8 != (uint16_t)song_index)
        return;

    out->field44 = global_300199b4;
    out->field48 = global_300199ac;

    /* sub_300b8870 + sub_3007b4e4 fill out+0x4c..out+0x60. */
    parse_song_fields(global_300199ac,
                      &out->field4c, &out->field50, &out->field54,
                      &out->field58, &out->field5c, &out->field60);

    out->field64 = *(uint16_t *)0x300199b0;
    out->field68 = global_300199bc;
    out->field6c = global_300199c0;

    if (out->field44 == 44100 || out->field44 == 88200) {
        if (out->field6c < -200 || out->field6c > 200)
            out->field6c = 0;
    } else if (out->field44 == 48000 || out->field44 == 96000) {
        if (out->field6c < -300 || out->field6c > 100)
            out->field6c = 0;
    }

    out->field70 = *(uint8_t *)0x300199c4;
    out->field71 = *(uint8_t *)0x300199c5;
}
```

Notes:
  - The validation compares against `global_300034c0 - 1`, which is
    consistent with a maximum of 99 songs/projects.
  - This function copies cached song metadata from globals into a caller
    structure. It does not read or interpret the FST superblock.


## 3. Formatter/template data at `0x13000..0x27000`

This region contains SCSI/ATA command templates and table data. Some
entries contain fragments that match the C++ internal superblock template.

Observed fragments:

```
file 0x1554c:  41 54 41 44  "ATAD"
file 0x15564:  53 54 20 46  "ST F"
file 0x15584:  cc 33 55 aa
file 0x155a0:  30 20 31 31  "011 " or "0 11"
```

The C++ `internal_boot` template starts with:

```
54 41 44 41 54 53 46 20  "TADATSF "
20 30 31 31 33 cc aa 55  " 0113..." (bytes)
```

Applying a 16-bit word swap to the firmware fragments:

```
41 54 41 44  -> 54 41 44 41  "TADA"
53 54 20 46  -> 54 53 46 20  "TSF "
```

Combined: `TADATSF `.

Important limit: the fragments are not a contiguous 136-byte template.
Bytes immediately after `ATAD` are table/command data, not superblock
fields. Treat this region as formatter-related data or an unused blob,
not as a usable superblock image.

No direct main-CPU pointers or immediate operands to
`0x30085500`, `0x30085400`, `0x5500`, `0x554c`, `0x16400`, or
`0x16458` were found. The blob may belong to a secondary controller,
or it may be unreferenced formatter data.

Unconfirmed: the exact owner and call path for this table are still
unknown.


## 4. Ruled out / false positives

  - `sub_300e4d50` (file `0x74d50`) is a display/string parser. The
    `0x3b8` offsets near it are not FST fields.
  - `sub_300e0578`..`sub_300e1128` are Nucleus RTOS task, semaphore,
    and mailbox wrappers. Magic values `0x48495352` and `0x5441534b`
    identify HISR/TASK objects. Offsets `0x40..0x84` in this cluster
    are TCB fields, not superblock fields.
  - `sub_300a1f04` is a UI song-selection helper. It uses `0x2649`
    (9801 song slots) and `99`, but it does not parse the superblock.
  - `sub_300a1ce8` is a UI disk-selection helper. It manipulates the
    selected-drive globals `0x300034ac`, `0x300034ae`, `0x300034b8`,
    and the per-drive table at `0x30017e88`. It is not an FST parser.
  - `sub_300a2c3c` is a UI time/status formatter. It computes
    hours/minutes/seconds and status bits; it is not a disk parser.
  - `sub_300c7038` is the status dispatcher described above.
  - Function 2 (`0x30070864`, symbol `task_error`) is an error-reporting
    routine, not the real task initializer. It contains 19 calls to
    `0x300dfa90`, but that address is the error-exit label of the
    task-create helper at `0x300dfa7c`, not the helper entry. The calls
    therefore take the `moveq #-15,%d0` / return path. The surrounding
    task-name strings (`Data`, `SYSMEM`, `HARDDISK`, etc.) and entry
    pointers are error-report arguments or dead test data. The real
    task-start path is elsewhere (RTOS scheduler at `0x300e034c`).


## 5. Next search targets for the real FST parser

Direct callers are often absent from task-entry functions. The next step
is to trace sector I/O and structures rather than UI text.

Candidate high-level entry points:

```
0x300a1ed0  sub_300a1ed0  small media/disk helper
0x300a1f04  sub_300a1f04  UI song selection
0x300a431c  sub_300a431c  "Formatting Disk"
0x300ab8dc  sub_300ab8dc  "Util%02d:HD Format"
0x300abe70  sub_300abe70  "Drive Scanned OK"
0x300a1ce8  sub_300a1ce8  called by format/scan paths
```

Likely next checks:

  1. Trace functions called by `sub_300a431c` and `sub_300abe70` that
     reach low-level ATA sector reads.
  2. Find the global object that is filled from sector 0. Look for a
     structure whose fields are accessed at offsets `0x10`, `0x14`,
     `0x38`, `0x3c`, `0x40`, `0x44`, `0x48`, `0x58`, `0x7c`, `0x80`,
     and `0x84`.
  3. Search for code that validates `0x55AA` or `0x33CC` after a byte
     swap, rather than the ASCII string `ADAT FST`.
  4. Search for code that converts cluster numbers to sectors using the
     `0x40` cluster-word formula.

Do not treat the `0x13000..0x27000` fragment as a confirmed superblock
template until a call path is found.


## 6. SCSI/disk layer mapping (latest pass)

The region `0x300c0000..0x300c2200` (file `0x50000..0x52200`) is
SCSI/disk command handling, not FST parsing:

  - `sub_300bef64` copies a 16-byte command descriptor block (CDB)
    into a caller buffer. It copies fields at offsets `0`, `2`, `4`,
    `6`, `8`, `10`, `12`, and `14`, then appends opcode bytes up to
    offset `0x40` if the descriptor length is below `64`.
  - `sub_300befe4` initializes a CDB to zero and sets byte `8` to
    `0x7e`.
  - `sub_300bf05c` fills a CDB with opcode, flags, length, and a
    1-byte vendor/command parameter. `sub_300bf124` consults the
    drive-state globals `0x30003858` and the byte table at
    `0x3001e870`.
  - Many callers use `0x300befd8` as a shared tail epilogue. That
    address is inside `sub_300bef64`; it is not a separate function.
    This is compiler tail merging and explains several apparent
    mid-function call targets.
  - `sub_300c0e24` and nearby functions build CDBs and issue
    commands through that epilogue; they do not parse sector 0.
  - `sub_300c21e8` is transport/timing logic (`25000` and `5000`
    tick comparisons), not an FST parser.
  - `sub_300c191c` is mid-function code in a different routine; it
    is not a callable read/write helper.

The region `0x300c21b4..0x300c6020` contains SCSI state helpers and
transport/queue code. No function in it references the superblock
offsets or the FST magic.

Byte-order check: the following byte-swapped constants were searched
as immediates and as 16/32-bit values with no code hits:

```
0x8004      0x4926      0x760c      0x8b28      0x419
0x80040000  0x49260000  0x760c0100  0x00010c76  0x0000128b
```

This means the parser either copies the fields without comparing
constants, uses a different representation, or is not in the main CPU
image. It does not use the C++ template constants directly.

The song-info cache at `0x30017e94` is read and serialized by
`sub_300a4b10`; that routine calls the mailbox send helper
`sub_300a5e8c` and does not read disk sectors. The cache is therefore
populated elsewhere, likely by a disk read or DMA path.

Next checks:

  1. Trace the SCSI READ(10)/WRITE(10) path and find the function that
     receives a sector number plus buffer.
  2. Find the writer of the song-info cache at `0x30017e94`; that
     writer is the best candidate for the actual FST song-entry reader.
  3. Examine byte-reversed field loads that reconstruct 32-bit values
     from individual bytes, rather than immediate comparisons.

Follow-up results:

  - The song-info request in `sub_300a5d6c` sends command `0x30040000`
    to mailbox `0x30003b38` through `sub_300a5e8c`.
  - `sub_3009c550` decodes `0x30040000` at `0x3009c9fa`; the handler
    only writes status value `167` to `0x30003474`. It does not fill
    the song-info table.
  - All 19 code references to `0x30017e94` are reads. No direct CPU
    writer of the song-info cache was found. This supports the
    hypothesis that the cache is filled by DMA or by a secondary
    controller, not by an ordinary main-CPU parser loop.
  - The data blob at `0x10b9c..0x2c3d0` contains no m68k `link`/`rts`
    patterns, so it is not an unindexed m68k code region.

  - The main CPU writes only the per-song `used` byte at record offset
    `0` (`0x354e8`, `0x35570`, `0x35734`). Fields at offset `2` are
    read and sent to mailbox commands but are not written by the song
    UI code.
  - Nucleus task-name strings appear at file offset `0x12b6` (runtime
    `0x300812b6`): `ENGINE`, `SONG`, `FLASH`, `METER`, `TIMECODE`,
    `SWITCH`, `SYNC`, `MIDI`, `LRC`, `DIAGS`, `HOSTCTRL`, `TRANS`,
    `HARDDISK`, `UTILITY`, `TCPIPTMR`, `TCPIPRCV`, `FTPSEVR`,
    `CONFIG`, `HIGHMSG`. No direct main-CPU references to these string
    addresses were found.
  - No gzip/zlib headers exist in the `0x90086..0x98a0a` or
    `0xa9038..0xae020` blobs. The `0x10b9c..0x2c3d0` blob is mostly
    zero-filled with repeated table values.

7. Shared project/song list UI layer

  - `sub_3009d048_project_song_manager` is a large project/song manager
    event handler. It uses the current project index at `0x30016154` and
    per-project list state arrays based at `0x3001610c` and `0x300161a0`.
  - Those arrays use a 74-byte stride and hold list/display strings and
    selection state. `sub_3009ded4_set_list_item_name` copies a supplied
    string into an item name slot at base+0x50+74*index.
  - The only caller of `sub_3009ded4_set_list_item_name` found is the
    rename/name-set UI path around `0x300a261e`; it supplies a local
    string, not disk data.
  - `sub_3009df10_set_current_project_name` copies a supplied string into
    the current project's name slot at
    `0x3001610c+0x50+74*[0x30016154]`. All callers found are UI
    rename/name-set paths, not a disk parser.
  - So this is a shared project/song UI cache, not the FST disk parser.
    It remains a useful model for how project and song lists overlap,
    but it does not by itself locate the parser.
  - The C++ project offsets `0x1b8` (project name), `0x3b8` (song name),
    and `0x20` (song list) do not appear as direct m68k operands in the
    main firmware. Only one `0x1b8` immediate exists, and it is a size
    argument, not a project-name offset.

## 8. UI create/format/transport strings and label status

The firmware contains a clear UI prompt layer for project/song management
and transport control. Representative string clusters:

- `0x3171b..0x31845`: `Create New Song?`, `(Press NEW SONG)`,
  `# of Tracks?  %02d`, `Delete Song %02d?`, `Project %02d`,
  `Create New`, `Project?    Y/N`, `Delete Proj %02d?`,
  `Deleting Project`.
- `0x348ec..0x34ad1`: `Format HD %01d? Y/N`, `COMPLETELY ERASE`,
  `Formatting Disk`, `Copying Song %02d`, `Abort Format?Y/N`,
  `Format Aborting`.
- `0x3eb5a..0x3f28d`: `Project Manager`, `Song%02d>HD%01d?  Y/N`,
  `AllSongs>HD%01d?Y/N`, `Copy Song %02d`, `Copy All Songs`,
  `Copy Project`, `Move Song %02d`, `New Song`, `HD Format`,
  `Long Format? Y/N`, `Quick Format?Y/N`, `Songs on Drive`,
  `Lengthening Song`, `Util%02d:Record`.
- `0x45747..0x459e5`: track copy/cut/paste, undo, track slip, and
  `Lengthening Song`.
- `0x59345..0x59e85`: FTP/status and transport strings including
  `Project List`, `Project Found`, `Open Project`, `Song Found`,
  `Open Song`, `Song List`, `End Of Song`, `While Recording`,
  `Auto Record`, `Disable Track`, `Slip To Record`, `No Tracks`,
  `Armed`, `Of Songs Used`, `No Project on HD`, `Of Projects Used`,
  `Too Many Songs`, `Empty Project`, `File Format`, `Multi-Ch Format`.

Interpretation:

- These strings confirm that the UI can create/delete projects and songs,
  choose track counts, format/erase drives, copy/move songs, and arm
  tracks for record.
- They are prompts/status text, not proof that the main CPU writes the
  FST. The shared project/song list code in section 7 is still UI cache.
- The play/record/arm buttons do have a UI component, but the actual
  transport and disk-write path still needs to be traced from those
  handlers into the SCSI/mailbox/DMA layer.

ADATFS spec confirmation from the current evidence:

- Confirmed by sample images and host parsers: superblock magic/version,
  drive usage table, project-info area, song-info area, project/song
  short/long names, and the corrected audio-block cluster formula.
- Not confirmed in main-CPU firmware: direct project offsets `0x1b8`,
  `0x3b8`, `0x20`, and the literal strings `TADATSF ` / `ADAT FST`.
  The fragments at `0x1554c`/`0x16458` are data/table bytes, not live
  format strings, and have no direct main-CPU xrefs.

String/runtime helper labels (documented with C comments in
`FIRMWARE_ASM.md`):

- `0x300da178_strcpy`: `strcpy(dst, src)` by call-site behaviour.
- `0x300da1e8_strlen`: `strlen(s)` by call-site behaviour.
- `0x300da130`: `strcat(dst, src)`.
- `0x300da14c`: `strcmp(a, b)`.
- `0x300da220`: simple `strlen(s)`.
- `0x300da07c_clear_or_copy_bytes`: used as `memset(dst, 0, len)` at
  call sites; exact optimized entry/ABI still needs confirmation.
- `0x3009ded4_set_list_item_name` and
  `0x3009df0c_set_current_project_name`: UI name setters, not parsers.
- `0x300a4b10_send_current_song_config` and
  `0x300a4e98_get_song_info`: song-cache consumers, not FST readers.

Global/data labels are collected in `FIRMWARE_GLOBALS.md`. Confirmed
labels include `project_list_base`, `current_project_index`,
`song_list_base`, `song_cache_base`, `current_song_index`, `sample_rate`,
`track_slip`, and the channel/drive state arrays. Candidate labels are
marked explicitly and should not be treated as final C type definitions.

## 9. FTP server path (major)

The FTP server is a concrete disk-read path and is more useful than the
dead `TADATSF`/`ADAT FST` fragments.

### 9.1 Command table

The FTP command table is at file `0x76ac4` / runtime `0x300e6ac4`.
Entries are 12 bytes:

- `name[4]` - e.g. `USER`, `RETR`, `STOR`, `LIST`
- `handler` - absolute address
- `flags` - 4-byte command flags

### 9.2 Critical `+0x38` overlay relocation

Absolute addresses in the FTP/FAT overlay code and tables are stored
`0x38` lower than the actual image target. PC-relative `bsr`/`bra`
branches are already correct.

Confirmed examples:

| Stored/disassembled | Actual target |
|---|---|
| table base `0x300e6a8c` | `0x300e6ac4` |
| `USER` handler `0x300e5f4c` | `0x300e5f84` |
| `RETR` handler `0x300e6620` | `0x300e6658` |
| `jsr 0x300cb5c0` | `sub_300cb5f8` |
| `jsr 0x300c7000` | `sub_300c7038` |
| `jsr 0x300d1aa8` | `sub_300d1ae0` |

This also applies to absolute string pointers in this code: `0x300e6df0`
plus `0x38` is the `530 Not logged in.` string.

### 9.3 Actual FTP handlers

| Command | Actual handler | Notes |
|---|---|---|
| `USER` | `sub_300e5f84` | user/login validation; returns `331`/`230` responses |
| `PASS` | `sub_300e5fe8` | login/path state path |
| `CWD`/`XCWD` | `sub_300e6060` | directory change |
| `RETR` | `sub_300e6658` | download file |
| `STOR` | `sub_300e667c` | upload file |
| `LIST` | `sub_300e69f0` | directory listing, mode 1 |
| `NLST` | `sub_300e6a18` | directory listing, mode 0 |

### 9.4 File-transfer chain

- `RETR`/`STOR` call `sub_300e54b0(session, path, mode)`;
  mode `0` is read/download and mode `1` is write/upload.
- `sub_300e54b0` calls the FTP file-open layer at `sub_300cb5f8`.
- `LIST`/`NLST` call `sub_300e5530`, which calls directory open at
  `sub_300d1ae0`.
- `sub_300e55a4` is the transfer loop; it uses socket send calls.
- `sub_300cb5f8` calls `sub_300c7038` for status/error text, plus drive
  mount `sub_300a1ce8`, song/project manager `sub_3009cc50`, timestamp
  formatting `sub_3007eb44`, drive LEDs `sub_30079844`/`sub_300798d8`,
  file metadata/directory helpers `sub_300d6948`/`sub_300d69d4`, and
  related routines.

Correction: `sub_300c7038` is **not** the filesystem API. It is a
status/error message display routine. Its table is at actual
`0x300c917c` (link-time `0x300c9144`, 20-byte records). The table is
still useful because it names the firmware's FST/drive diagnostics:
`File System`, `Super Block`, `Project List`, `Song Bitmap`,
`Audio Bitmap`, `Audio Length`, `Audio Block`, `End Of Song`,
`Run Structures`, `Hard Disk`, `Song Is Too Fragmented`,
`Primary Song Set`, `Data Integrity`, `Enough HD Space`,
`Read Failed`, `Write Failed`, `HD Is Too Slow`, and similar.

Actual FTP file operations go through the song/project layer:
`sub_300a1cb0`/`sub_300a1ce8` mount/open the drive, `sub_3009cc18` and
`sub_3009cc50` open and manage song/project files, and
`sub_300a5570`/`sub_300a55b8`/`sub_300a5420` operate on song metadata.
`sub_300d6948` uses 56-byte records; `sub_300d69d4` builds directory
entries with 7-byte name chunks. These are the next targets for locating
the actual FST parser and block-read calls.

This proves a complete FTP-to-drive read path and confirms FST-related
diagnostics in the firmware. The exact FST parser is still not pinned to
a single function.

## 10. FTP virtual path header and lookup helpers

`sub_300cb5f8` is the virtual-file open for FTP RETR/STOR, not the FST
parser. Its arguments are a file context (PathHeader at offset 0,
template header at offset 56), the path, a mode (`0` read, `1` write,
`2` invalid), an unused word, and a type/flags word. It first calls
`sub_300d27c0` to split and classify the path, then dispatches on the
resulting `PathHeader`.

Confirmed 12-byte `PathHeader` layout (big-endian words):

| Offset | Field | Values |
|---|---|---|
| +0 | kind | 0=root name, 1=drive, 2=project, 3=song, 4=track |
| +2 | type | 0=AIFF, 1=WAV, 2=readme.html, 3=readme.txt, 4=hd24_boot.syx, 5=hd24_os.syx/audio |
| +4 | drive | 0xffff unset/auto, 0=drive1, 1=drive2 |
| +6 | project | 0xffff unset |
| +8 | song | 0xffff unset |
| +10 | track | 0xffff unset |

Path helper roles:

| Function | Role |
|---|---|
| `sub_300d27c0` | split path, uppercase leaf, classify root file names |
| `sub_300d2d50` | resolve a name at the current level (`aiff`, `wav`, `drive1`, `drive2`, `Project%02d - %s`, `Song%02d - %s`) |
| `sub_300d29f4` | advance to the next component/entry at the current level |
| `sub_300d2c7c` | move to the parent level (`CWD ..`) |
| `sub_300d7364` | ensure drive/project selected, format length-prefixed project name |
| `sub_300d7494` | ensure drive/project/song selected, format length-prefixed song name |
| `sub_300d740c` | project count |
| `sub_300d75a4` | song count |
| `sub_300d7684` | build track/file metadata entry |

`sub_300d2d50` compares literal names after uppercasing the input. Its
absolute string pointers need the overlay `+0x38` correction:
`0x300d8b28` is `"aiff"`, `0x300d8b30` is `"wav"`, `0x300d8b34` is
`"drive1"`, and `0x300d8b3c` is `"drive2"`.

At the root level `sub_300cb5f8` maps type `2`/`3`/`4`/`5` to
readme.html, readme.txt, hd24_boot.syx, and hd24_os.syx and sets
`g_ftp_busy` (`0x30003930`) to `1`, `1`, `6`, and `8` respectively.
Track/audio files use the kind `4` branch at `0x5c1ba`, which builds the
file metadata from `sub_300d764c` and the project/song caches.

## 11. Status of the FST parser in the main CPU image

The current evidence indicates that `hd24_os_v121.bin` does **not**
contain the FST parser:

- No exact `FST`, `ADATFS`, or `TADATSF ` signature exists in the image.
- No occurrence of the FST constants `0x14a46b`, `1352811`, `0x480`, or
  `1152` was found in the disassembly or raw image.
- The only FST-related strings (`File System`, `Super Block`,
  `Project List`, `Song Bitmap`, `Audio Bitmap`, `Audio Length`,
  `Audio Block`, `End Of Song`, `Run Structures`) are entries in the
  status/error table used by `sub_300c7038`.
- Disk/file access from the main CPU is abstracted through the drive
  mailbox/event handler `sub_300a431c` and the song/project cache layer.
  `sub_300a431c` handles drive events such as `Auto Sensing`, `Ejecting`,
  `Media`, and `Formatting Disk`; it does not parse filesystem blocks.
- The project/song metadata used by FTP comes from the drive-side cache
  (`project_list_base` `0x3001610c`, `song_cache_base` `0x30017e94`) and
  is consumed through `sub_3009cc50`, `sub_3009dec4`,
  `sub_300d740c`, `sub_300d75a4`, and `sub_300d7684`.

Conclusion: the FST parser is most likely in the separate drive-controller
firmware, not in the main `hd24_os` image. Continuing the FST search
requires a dump of that drive-controller firmware or a bus/mailbox trace.
