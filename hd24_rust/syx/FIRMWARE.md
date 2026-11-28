# Alesis HD24 OS v1.21 - Firmware Image Notes

Status: reverse-engineering notes reconstructed from the decoded OS image.
All addresses are ASCII hex. The file is a decoded binary, not text.

## 0. Image identity

- File: `hd24_os_v121.bin`
- Size: `712736` bytes (`0x0AE020`)
- SHA-256: `7e1fb078aa7d57aa99e362532e6ebfb26624416de93966c3cfb64785e1e152d5`
- Header magic: `HD24CODE`
- Header length field: `0x0AE020`
- Runtime base for the loaded image: `0x30070000` (`runtime = file_offset + 0x30070000`)
- Header checksum (BE32 at `0x08`): `0x81A3D939`
- `sum32be(code[0x30:])`: `0xB89047FA`
- Check: `sum32be + header_checksum = 0x3A342133`

The checksum equation matches the SYX format check used by the Rust `syx` module.

## 1. Header fields

| Offset | Size | Meaning | Value |
|---:|---:|---|---|
| `0x00` | 8 | magic | `HD24CODE` |
| `0x08` | 4 | checksum BE32 | `0x81A3D939` |
| `0x0C` | 4 | version string | `1.21` |
| `0x14` | 8 | date string | `10/27/09` |
| `0x20` | 8 | time string | `12:19:37` |
| `0x2C` | 4 | image length BE32 | `0x0AE020` |
| `0x30` | - | start of ColdFire code | |

The date and time fields are fixed-width 8-byte ASCII strings. The length field equals the file size.

## 2. CPU and runtime memory map

- CPU family: ColdFire/68k, big-endian. Likely MCF5206e-class.
- Runtime OS: Nucleus RTOS (task names, `LINK A6` frames, task/error strings).
- Low RAM globals: `0x30000000..0x3006FFFF`.
- Exception vector base (VBR): `0x30000000`.
- Global/base pointer `A5`: `0x3000BA8C`.
- Initial stack pointer: `0x30070000` (grows down).
- Loaded image: `0x30070000..0x3011E020`.

The startup code sets `VBR=0x30000000` and copies `0x100` longs from
`0x300FBBA0` to `0x30000000`. The source address maps to file offset
`0x8BBA0`, while the obvious 256-entry pointer table starts at file
`0x8BBD8` (`0x38` later). This discrepancy is unresolved; both addresses
are recorded here rather than guessed away.

## 3. File layout

| File offset | Runtime address | Size | Contents |
|---:|---:|---:|---|
| `0x000000` | - | `0x30` | header |
| `0x000030` | `0x30070030` | `0x10B6C` | bootstrap + kernel code (`0x30..0x10B9C`) |
| `0x010B9C` | `0x30080B9C` | `0x1B834` | data/resource blob (`0x10B9C..0x2C3D0`) |
| `0x02C3D0` | `0x3009C3D0` | `0x5F808` | main application code (`0x2C3D0..0x8BBD8`) |
| `0x08BBD8` | `0x300FBBD8` | `0x1E9C` | pointer/command/message tables (`0x8BBD8..0x8DA74`) |
| `0x08DA74` | `0x300FDA74` | `0x25C4` | zero fill (`0x8DA74..0x90038`) |
| `0x090038` | `0x30100038` | `0x7` | small data/terminator |
| `0x09003F` | `0x3010003F` | `0x47` | `0xFF` padding |
| `0x090086` | `0x30100086` | `0x8984` | high-entropy data/resource |
| `0x098A0A` | `0x30108A0A` | `0x1062E` | zero/empty area |
| `0x0A9038` | `0x30119038` | `0x4FE8` | `__VME1.0` blob (not m68k code) |

The `0x8BBD8` table is a 256-entry pointer table. First entries:
`0x30042B2C`, `0x30070002`, `0x30070318`, ... . It is documented as a
pointer/dispatch table, not as the CPU exception vector table.

## 4. Bootstrap / startup

The bootstrap at file `0x30` has no `LINK A6` frame. It:

- sets `SP=0x30070000`, `A5=0x3000BA8C`, `SR=0x2700`;
- writes MBAR/peripheral registers at `0x10000003` and `0x10000014..1D`;
- sets `VBR=0x30000000`;
- copies `0x100` longs from `0x300FBBA0` to `0x30000000`;
- falls through to the first `LINK A6` function at file `0x78A`.

The subroutine at file `0x306` is inside the bootstrap range and is listed
as part of the bootstrap disassembly, not as a separate exported function.

## 5. Code reconstruction

### 5.1 Method

The image was disassembled linearly as ColdFire (`m68k:cfv4e`) with file
offsets as addresses. Frame functions are found by `LINK A6` / `UNLK` /
`RTS` pairing. Leaf functions are seeded from call targets outside known
frames and from prologues (`lea sp@(-N),sp`, `movem` predecrement opcodes).
Printable ASCII runs of at least 8 bytes are rejected as string/data, and
call targets that are not instruction boundaries are rejected as unaligned
false positives.

Important detail: the disassembler prints `%sp@` for both predecrement and
postincrement. The opcode bytes must be used: `48D7`/`48E7` are movem
predecrement (prologue); `4CD7`/`4CEE` are movem postincrement (epilogue).
Also, `lea sp@(-N),sp` and the following `movem` can have instructions
between them (for example a `moveq`), so the prologue is merged.

### 5.2 Statistics

- `LINK A6` frame functions: **1466**
- Leaf functions after alignment filtering: **74**
- Total indexed functions: **1540**
- `UNLK` instructions: **1469**
- `RTS` instructions: **1705**
- Diagnostic-table labels: **16**

A6 frames account for the vast majority of executable code. The remaining
leaves are mostly small utility/math routines and a few call-target helpers.

### 5.3 Diagnostic test table (`0x8C000`)

16 entries, 24 bytes each: `{u32 flags=0, u32 target, char name[16]}`.
The target is a label inside the containing function, not the function
entry. The containing function start is shown for navigation.

| # | Entry | Target (runtime) | Label | Containing function |
|---:|---:|---:|---|---|
| 0 | `0x08C000` | `0x30071774` | LED Test | `0x300716CC` |
| 1 | `0x08C018` | `0x30071B2C` | Switch Test | `0x30071A6C` |
| 2 | `0x08C030` | `0x30071C34` | FPGA Mem. Test | `0x30071B64` |
| 3 | `0x08C048` | `0x30073AA0` | RAM Test | `0x3007389C` |
| 4 | `0x08C060` | `0x300737F8` | LRC Test | `0x30073788` |
| 5 | `0x08C078` | `0x30071FA4` | Foot Switch Test | `0x30071F80` |
| 6 | `0x08C090` | `0x300723C4` | ADAT Sync Test | `0x30072310` |
| 7 | `0x08C0A8` | `0x3007249C` | MIDI Test | `0x300723FC` |
| 8 | `0x08C0C0` | `0x30072904` | Word Clock Test | `0x300724D4` |
| 9 | `0x08C0D8` | `0x30072998` | Audio Out Test | `0x3007293C` |
| 10 | `0x08C0F0` | `0x30072AD4` | Opt. Thru Test | `0x300729D0` |
| 11 | `0x08C108` | `0x30073078` | Analog Thru Test | `0x30072E50` |
| 12 | `0x08C120` | `0x30072E18` | Opt. Loop Test | `0x30072B0C` |
| 13 | `0x08C138` | `0x30073528` | Analog Loop Test | `0x30073360` |
| 14 | `0x08C150` | `0x30073328` | Hard Drive Test | `0x300730B0` |
| 15 | `0x08C168` | `0x30073864` | Ethernet Test | `0x30073830` |

## 6. Data tables

### 6.1 Command/menu table (`0x8C180`)

72 entries, 28 bytes each: `{u32 0, u32 handler, u32 id, char name[16]}`.
Most `handler` fields are `1`; the `HD 1` entry uses `0x300736B0`.

| # | Entry | Handler | ID | Name |
|---:|---:|---:|---:|---|
| 0 | `0x08C180` | `0x300736B0` | `0x81` | HD 1 |
| 1 | `0x08C19C` | `1` | `0x80` | SOFT POWER |
| 2 | `0x08C1B8` | `1` | `0x82` | CHAN SELECT 01 |
| 3 | `0x08C1D4` | `1` | `0x83` | CHAN SELECT 02 |
| 4 | `0x08C1F0` | `1` | `0x84` | CHAN SELECT 03 |
| 5 | `0x08C20C` | `1` | `0x85` | CHAN SELECT 04 |
| 6 | `0x08C228` | `1` | `0x86` | CHAN SELECT 05 |
| 7 | `0x08C244` | `1` | `0x87` | CHAN SELECT 06 |
| 8 | `0x08C260` | `1` | `0x91` | CHAN SELECT 07 |
| 9 | `0x08C27C` | `1` | `0x92` | CHAN SELECT 08 |
| 10 | `0x08C298` | `1` | `0x93` | CHAN SELECT 09 |
| 11 | `0x08C2B4` | `1` | `0x94` | CHAN SELECT 10 |
| 12 | `0x08C2D0` | `1` | `0x95` | CHAN SELECT 11 |
| 13 | `0x08C2EC` | `1` | `0x96` | CHAN SELECT 12 |
| 14 | `0x08C308` | `1` | `0x97` | CHAN SELECT 13 |
| 15 | `0x08C324` | `1` | `0xA1` | CHAN SELECT 14 |
| 16 | `0x08C340` | `1` | `0xA2` | CHAN SELECT 15 |
| 17 | `0x08C35C` | `1` | `0xA3` | CHAN SELECT 16 |
| 18 | `0x08C378` | `1` | `0xA4` | CHAN SELECT 17 |
| 19 | `0x08C394` | `1` | `0xA5` | CHAN SELECT 18 |
| 20 | `0x08C3B0` | `1` | `0xA6` | CHAN SELECT 19 |
| 21 | `0x08C3CC` | `1` | `0xA7` | CHAN SELECT 20 |
| 22 | `0x08C3E8` | `1` | `0xB1` | CHAN SELECT 21 |
| 23 | `0x08C404` | `1` | `0xB2` | CHAN SELECT 22 |
| 24 | `0x08C420` | `1` | `0xB3` | CHAN SELECT 23 |
| 25 | `0x08C43C` | `1` | `0xB4` | CHAN SELECT 24 |
| 26 | `0x08C458` | `1` | `0xB5` | TRACK EDIT |
| 27 | `0x08C474` | `1` | `0xB6` | HD 2 |
| 28 | `0x08C490` | `1` | `0x17` | PEAK MODE |
| 29 | `0x08C4AC` | `1` | `0x16` | PEAK CLEAR |
| 30 | `0x08C4C8` | `1` | `0x15` | AUTO INPUT |
| 31 | `0x08C4E4` | `1` | `0x14` | ALL INPUT |
| 32 | `0x08C500` | `1` | `0x13` | EDIT START |
| 33 | `0x08C51C` | `1` | `0x25` | EDIT END |
| 34 | `0x08C538` | `1` | `0x26` | INPUT SELECT |
| 35 | `0x08C554` | `1` | `0x35` | CLOCK SOURCE |
| 36 | `0x08C570` | `1` | `0x45` | SAMPLE RATE |
| 37 | `0x08C58C` | `1` | `0x55` | LOCATE SELECT |
| 38 | `0x08C5A8` | `1` | `0x65` | PITCH |
| 39 | `0x08C5C4` | `1` | `0x73` | UTILITY |
| 40 | `0x08C5E0` | `1` | `0x74` | NAME |
| 41 | `0x08C5FC` | `1` | `0x75` | DELETE SONG |
| 42 | `0x08C618` | `1` | `0x76` | NEW SONG |
| 43 | `0x08C634` | `1` | `0x77` | SELECT SONG |
| 44 | `0x08C650` | `1` | `0x12` | CUT |
| 45 | `0x08C66C` | `1` | `0x24` | COPY |
| 46 | `0x08C688` | `1` | `0x11` | PASTE |
| 47 | `0x08C6A4` | `1` | `0x23` | UNDO |
| 48 | `0x08C6C0` | `1` | `0x21` | LOCATE 0 |
| 49 | `0x08C6DC` | `1` | `0x22` | SET LOCATE |
| 50 | `0x08C6F8` | `1` | `0x44` | UP |
| 51 | `0x08C714` | `1` | `0x43` | DOWN |
| 52 | `0x08C730` | `1` | `0x34` | LEFT |
| 53 | `0x08C74C` | `1` | `0x54` | RIGHT |
| 54 | `0x08C768` | `1` | `0x33` | QUICK LOCATE 1 |
| 55 | `0x08C784` | `1` | `0x41` | QUICK LOCATE 2 |
| 56 | `0x08C7A0` | `1` | `0x42` | QUICK LOCATE 3 |
| 57 | `0x08C7BC` | `1` | `0x51` | QUICK LOCATE 4 |
| 58 | `0x08C7D8` | `1` | `0x52` | QUICK LOCATE 5 |
| 59 | `0x08C7F4` | `1` | `0x53` | QUICK LOCATE 6 |
| 60 | `0x08C810` | `1` | `0x64` | TRACK SLIP |
| 61 | `0x08C82C` | `1` | `0x72` | MIDI |
| 62 | `0x08C848` | `1` | `0x63` | AUTO RETURN |
| 63 | `0x08C864` | `1` | `0x71` | AUTO RECORD |
| 64 | `0x08C880` | `1` | `0x62` | AUTO PLAY |
| 65 | `0x08C89C` | `1` | `0x61` | REHEARSE |
| 66 | `0x08C8B8` | `1` | `0x20` | LOCATE |
| 67 | `0x08C8D4` | `1` | `0x30` | REWIND |
| 68 | `0x08C8F0` | `1` | `0x40` | FAST FWD |
| 69 | `0x08C90C` | `1` | `0x70` | RECORD |
| 70 | `0x08C928` | `1` | `0x60` | PLAY |
| 71 | `0x08C944` | `1` | `0x50` | STOP |

### 6.2 Small descriptor table (`0x8C960`)

4 records, 12 bytes each: `{u32 id, u32 flags, u32 value/pointer}`.

| Entry | ID | Flags | Value |
|---:|---:|---:|---:|
| `0x08C960` | `0x00000000` | `0x00000001` | `0x30071864` |
| `0x08C96C` | `0x00000001` | `0x00000002` | `0x300718F4` |
| `0x08C978` | `0x00000002` | `0x00000000` | `0x30071A34` |
| `0x08C984` | `0x00000000` | `0x00000001` | `0x0000000D` |

### 6.3 Display/status records (`0x8C990`)

11 records, 24 bytes each: `{char text[16], u32 0, u32 id}`.

| Entry | Text | ID | Zero |
|---:|---|---:|---:|
| `0x08C990` | Drive 1   Green | `0x0C` | `0x00000000` |
| `0x08C9A8` | Drive 1   Red | `0x0A` | `0x00000000` |
| `0x08C9C0` | Drive 2   Green | `0x0B` | `0x00000000` |
| `0x08C9D8` | Drive 2   Red | `0x00` | `0x00000000` |
| `0x08C9F0` | Locate    Green | `0x05` | `0x00000000` |
| `0x08CA08` | Rewind    Green | `0x04` | `0x00000000` |
| `0x08CA20` | Fast Fwd. Green | `0x03` | `0x00000000` |
| `0x08CA38` | Stop      Green | `0x02` | `0x00000000` |
| `0x08CA50` | Play      Green | `0x01` | `0x00000000` |
| `0x08CA68` | Record    Red | `0xE4` | `0x00000000` |
| `0x08CA80` | AUTO LOOP | `0x01` | `0x00000000` |

### 6.4 Later command records (`0x8CA98`)

12 records, 28 bytes each: `{u32 id, char text[16], u32 0, u32 1}`.
The region after these records becomes other data/strings.

| Entry | ID | Text | Zero | One |
|---:|---:|---|---:|---:|
| `0x08CA98` | `0x21` | LOCATE 0 | `0x00000000` | `0x00000001` |
| `0x08CAB4` | `0xE0` | LOOP START | `0x00000000` | `0x00000001` |
| `0x08CAD0` | `0xE1` | LOOP END | `0x00000000` | `0x00000001` |
| `0x08CAEC` | `0x61` | REHEARSE | `0x00000000` | `0x00000001` |
| `0x08CB08` | `0x22` | SET LOCATE | `0x00000000` | `0x00000001` |
| `0x08CB24` | `0xE2` | PUNCH IN | `0x00000000` | `0x00000001` |
| `0x08CB40` | `0xE3` | PUNCH OUT | `0x00000000` | `0x00000001` |
| `0x08CB5C` | `0x30` | REWIND | `0x00000000` | `0x00000001` |
| `0x08CB78` | `0x40` | FAST FWD | `0x00000000` | `0x00000001` |
| `0x08CB94` | `0x70` | RECORD | `0x00000000` | `0x00000001` |
| `0x08CBB0` | `0x60` | PLAY | `0x00000000` | `0x00000001` |
| `0x08CBCC` | `0x50` | STOP | `0x00000000` | `0x00000001` |

## 7. Strings and task names

Strings are NUL-terminated. The display layer sometimes prefixes text with
control selectors `qNq`, `qN` or `q`; these prefixes were stripped when
interpreting literals.

Task-name strings:

| File offset | Runtime | Text |
|---:|---:|---|
| `0x0012F8` | `0x300712F8` | `SYSMEM` |
| `0x001328` | `0x30071328` | `ENGINE` |
| `0x001338` | `0x30071338` | `FLASH` |
| `0x001340` | `0x30071340` | `METER` |
| `0x001348` | `0x30071348` | `TIMECODE` |
| `0x001354` | `0x30071354` | `SWITCH` |
| `0x001364` | `0x30071364` | `MIDI` |
| `0x001378` | `0x30071378` | `HOSTCTRL` |
| `0x001384` | `0x30071384` | `TRANS` |
| `0x00138C` | `0x3007138C` | `HARDDISK` |
| `0x001398` | `0x30071398` | `UTILITY` |
| `0x0013AC` | `0x300713AC` | `TCPIPRCV` |
| `0x0013B8` | `0x300713B8` | `FTPSEVR` |
| `0x0013C0` | `0x300713C0` | `CONFIG` |
| `0x0013C8` | `0x300713C8` | `HIGHMSG` |

Other useful literals:

| File offset | Runtime | Text |
|---:|---:|---|
| `0x0012D0` | `0x300712D0` | `No Room For Task` |
| `0x0012E4` | `0x300712E4` | `No Room For Data` |
| `0x00509C` | `0x3007509C` | `Diagnostic Mode` |
| `0x0050B0` | `0x300750B0` | `POWER OFF SYSTEM` |
| `0x005128` | `0x30075128` | `Invalid Result` |
| `0x081BF0` | `0x300F1BF0` | `No output device initialized` |
| `0x0012BE` | `0x300712BE` | `FATAL ERROR` |
| `0x02C396` | `0x3009C396` | `FATAL ERROR` |
| `0x04DCA2` | `0x300BDCA2` | `FATAL ERROR` |
| `0x05A2FA` | `0x300CA2FA` | `FATAL ERROR` |
| `0x068622` | `0x300D8622` | `FATAL ERROR` |
| `0x069956` | `0x300D9956` | `FATAL ERROR` |

Function `0x30070864` (file `0x864`, name `task_error`) references the task
names, `No Room For Task`, `No Room For Data` and `FATAL ERROR`; it is the
best-supported high-level identification in the image.

## 8. Unresolved / caveats

- The VBR copy source `0x300FBBA0` is `0x38` before the 256-entry pointer
  table at `0x300FBBD8`. The actual role of the table at `0x8BBD8` and the
  copy source is not resolved.
- The data/resource blob `0x10B9C..0x2C3D0`, the high-entropy region
  `0x90086..0x98A0A`, and the `__VME1.0` blob `0xA9038..0xAE020` are not
  decoded.
- Leaf-function detection is heuristic. 34 call targets were rejected as
  unaligned; some may be real labels inside frames, and some tiny leaves may
  still be missing.
- Diagnostic-table targets are labels inside functions, not function
  entries. Do not treat the table target as a function start.
- Strings referenced through registers or tables are not all resolved; the
  symbol evidence is direct-address evidence only.

## 9. Generated artifacts

- `FIRMWARE_SYMBOLS.md`: human-readable function index (1540 entries).
- `FIRMWARE_SYMBOLS.csv`: machine-readable function index.
- `FIRMWARE_ASM.md`: per-function assembly listing (raw linear disassembly)
  including the bootstrap. Runtime address = file offset + `0x30070000`.

These files are generated from `hd24_os_v121.bin` and the linear disassembly;
they are intentionally conservative and keep evidence separate from names.
