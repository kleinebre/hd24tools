# Alesis ADAT HD24 — Testable Specifications & Assertions

This document summarizes the testable assertions, state-machine rules, error messages, and hardware/UI checks extracted from the Alesis ADAT HD24 Reference Manual.

---

## 1. Explicit Error & Status Messages

| Subsystem | Trigger Condition | Expected Display Message / Output |
| :--- | :--- | :--- |
| **Recording** | `PLAY` + `RECORD` pressed while all track `[REC]` LEDs are off (no tracks armed) | `No Tracks Armed` |
| **Auto Record** | `AUTO RECORD` pressed when `Punch In` (`L21`) is greater than `Punch Out` (`L22`) | `Error: PunchIn > PunchOut` |
| **Looping** | `AUTO RETURN` pressed when `Loop Start` is greater than `Loop End` | `Error: LoopStart > LOOPEnd` |
| **Editing** | `CUT` or `COPY` confirmed when `Edit Start` (`L23`) is greater than `Edit End` (`L24`) | `Error: EditStart > EditEnd` |
| **Drive Mounting** | Power-up with empty bays, or after dismounting the only mounted drive | `No Disk Drive Selected` |
| **Drive Mounting** | Selecting/mounting a drive without a valid ADAT FST file system | `Invalid Format` / `Format Disk? Y/N` |
| **Song Management** | Pressing `SONG SEL` (or mounting a valid drive) when 0 songs exist on disk | `No Songs On Disk` / `(Press NEW SONG)` |
| **ADAT Sync (Slave)** | Master tape ADAT requests a locate address past the current song's boundaries | `Location Out of Range` |
| **ADAT Sync (Slave)** | Unit is in `No Drive Selected` or `No Songs on Disk` state while slaved | Reports `"No Tape"` status to the ADAT Sync chain |

---

## 2. Transport, Recording & Punching Behaviour

* **Pre-Record Arming Constraint:** Tracks cannot be dynamically armed or punched in via track buttons once `RECORD` is engaged. Tracks must be in `record-ready` (flashing `[REC]` LED) prior to pressing `PLAY` + `RECORD`.
* **Auto-Record Boundary Logic:**
  * **Transport started before `L21` (Punch In):** Enters Play mode (`RECORD` LED flashes), punches in automatically at `L21` (`RECORD` and track `[REC]` LEDs go solid), and punches out automatically at `L22` (returns to Play mode).
  * **Transport started between `L21` and `L22`:** Enters Record mode immediately upon pressing `PLAY` + `RECORD`.
  * **Transport started after `L22` (Punch Out):** Record command is ignored; unit remains in Play mode.
* **Rehearse Mode:** Simulates Auto-Record monitor switching (`AUTO INPUT` switches armed tracks from playback to input between `L21` and `L22`), but the `RECORD` LED continues flashing and no audio is written to disk.
* **Empty Song Transport Lock:** `FFWD` and `REW` keys have no effect until a song has recorded audio defining a non-zero length.
* **Song Isolation:** Each song acts as a discrete tape; playback stops at the end of the active song rather than advancing to the next song.
* **Track Slip Constraint:** Advances or delays whole tracks up to `170.0 ms` in `0.1 ms` increments. Active during playback only; must be turned `OFF` before recording.
* **Footswitch Polarity Auto-Sensing:** Momentary SPST footswitches (`LRC` and `PUNCH` jacks) are auto-sensed at power-up for normally-open vs. normally-closed operation; holding a footswitch down during boot inverts its logic.

---

## 3. Locate Points & Timing Rules

* **Locate Point Allocation (25 per song):**
  * **`L00` (Locate 0):** Song start / sample zero (`00:00:00:00` default, 30 fps frame resolution with subframes). Editing `L00` shifts the displayed timecode and MTC/ADAT Sync output offset, incrementing all other locate points in the song by the exact same offset while preserving their relative audio positions. No preroll/rewind exists prior to `L00`.
  * **`L01`–`L20`:** 20 general-purpose, nameable locate points (`L01` defaults to Loop Start; `L02` defaults to Loop End, though any of the 25 points can be reassigned as Loop Start/End).
  * **`L21`–`L24`:** Dedicated special points (`L21` = Punch In, `L22` = Punch Out, `L23` = Edit In, `L24` = Edit Out). Manual punch-ins and punch-outs automatically overwrite `L21` and `L22` when `AUTO RECORD` is off.
* **Sample-Rate Recalculation:** Changing a song's playback sample rate recalculates the displayed timecode of all locate points so they remain locked to the exact same audio samples.

---

## 4. Editing & Undo Buffer Checks

* **Crossfade Envelope:** Every `CUT`, `COPY`/`PASTE`, or punch-in automatically applies a `10 ms` crossfade before `Edit Start` and `10 ms` after `Edit End` (affecting `20 ms` beyond the nominal edit bounds).
* **Edit Buffer Capacity:** Pre-reserved disk space (separate from `HD Free Space`) holds `72 track-minutes` at 48 kHz (e.g., 3 minutes across 24 tracks) and supports up to `99` revolving levels of Undo for `CUT`, `COPY`, and `PASTE` only. Recordings and song deletions cannot be undone.
* **Buffer Invalidation:** Switching drives, powering off, or changing songs clears the Undo stack (except the most recent `CUT`/`COPY` buffer, which persists across song changes to allow cross-song pasting).
* **Cross-Song Paste Constraint:** Pasting into a different song requires the destination song to have the exact same sample rate; if pasted audio extends past the destination song's length, the song auto-extends if disk space permits.

---

## 5. Drive, Clock, High-Sample-Rate & Network Constraints

* **Drive Hardware Specs:** Standard 3.5" IDE drives, minimum `5,400 RPM` spindle speed, maximum theoretical capacity `2,000 GB` (2 TB), jumpered to `MASTER` or `SINGLE` mode (never Slave, even when two drives are installed).
* **Drive State & Hot-Swap Interlocks:**
  * Only one drive bay is active (`selected`) at a time; simultaneous recording/playback across two drives is unsupported.
  * On boot with two drives, only the previously selected drive powers up and mounts; inserting a second drive while one is active leaves the second unpowered until its `DRIVE` button is pressed.
  * Pressing `DRIVE` to switch bays is blocked during `RECORD` mode and forces `STOP` if pressed during `PLAY`.
  * Dismounting spins the drive down and parks heads over `7–10 seconds` (solid red LED) before turning the LED off to permit physical removal.
* **Sample Rate & Track Width Limits:**
  * **`44.1 / 48 kHz`:** Up to 24 tracks (`2, 6, 8, 16, 24` track modes).
  * **`88.2 / 96 kHz`:** Halves max track count to 12 tracks (`2, 6, 8, 12` track modes) and halves recording time per GB; ADAT Optical multiplexes each track across two channels (4 tracks per lightpipe). Without the optional 96 kHz Analog I/O board, `ANALOG` input selection is locked out at `88.2 / 96 kHz` (forced to `DIGITAL`).
* **Clock & Varispeed (Pitch) Rules:**
  * `PITCH` control is active only when `CLOCK SOURCE` is `INT` (Internal). Range: `-300` to `+100` cents at `48 / 96 kHz` (`-16%` to `+6%` at 48 kHz); `-200` to `+200` cents at `44.1 / 88.2 kHz`.
  * Selecting `Optical` or `Word` clock without a valid incoming clock causes the `Clock Source` icon to flash and falls back to `INTERNAL`.
* **Synchronization & Network Modes:**
  * **ADAT Sync Slave:** Requires the active HD24 song to be at least `10 seconds` long; ignores tape search commands until locate completes; does not support Optical Digital Thru loops.
  * **FTP Server Mode (`10Base-T`):** Disables all audio recording and playback while active (`FTP Server Ready`); queues concurrent client requests FIFO; timestamps all files as `Jan 1, 2001 12:00 AM` (no RTC).

---

## 6. LED, Icon & Display State-Machine Transitions

| Indicator / Element | Initial / Prior State | Trigger / Event | Observed State / Transition |
| :--- | :--- | :--- | :--- |
| **Track `INPUT` LED** | Off | Track monitors input (`AUTO INPUT` / `ALL INPUT` / arm state) | Lit |
| **Track `INPUT` LED** | Any state | Hold `INPUT SELECT` | Displays active Input Normalling mode (`2, 4, 8, 12, 24`) |
| **Drive Bay LED (`DRIVE 1/2`)** | Off (empty or unmounted) | Insert caddy and mount (power-up, insert in bay 1, or press `DRIVE`) | Solid green (mounted, unsafe to pull) |
| **Drive Bay LED (`DRIVE 1/2`)** | Solid green | Press `DRIVE` + `YES` to dismount | Solid red for approx. `7–10 s`, then off (safe to pull) |
| **Drive Bay LED (`DRIVE 1/2`)** | Solid green | Disk read or write access | Temporarily flashing / lit red during I/O |
| **`PLAY` & `REW`/`FFWD` LEDs** | Idle / stopped | Hold `STOP` + `REW` or `STOP` + `FFWD` (scrub) | `PLAY` + direction LED lit; release turns them off and lights `STOP` |
| **`STOP` LED** | Off | Rear power switch on | Lit (power present); if unlit, check power or fuse |
| **Ethernet Port LEDs** | Off | Connected and powered up / data transfer active | Green LED lit when linked; yellow LED flashes during transfer |
| **Auto / Rehearse Icons** | Off | Engage `AUTO RECORD`, `AUTO PLAY`, `AUTO RETURN`, or `REHEARSE` | Corresponding icon lit |
| **`Clock Source` Icon** | Steady (`INT`, `WORD`, or `OPTICAL`) | Select external/digital clock with no valid signal | Flashing; unit falls back to `INTERNAL` clock |
| **`Sample Rate` Indicator** | Steady | `88.2 / 96 kHz` over ADAT Optical with user-bit mismatch | Flashing |
| **`HD Free Space` Indicator** | Shows active drive & time | Select another drive (`1` or `2`) or change sample rate / track width | Updates drive indicator (`1` or `2`) and free time (`H`/`M`/`S`) |
| **Write-Protect Icon** | Unlocked or locked padlock | Song write-protect state in applicable displays; clicking the icon while idle toggles the song lock | Displays locked or unlocked padlock icon and stays synchronised with the write-protect checkbox |
