# Dual Drive Support

HD24connect supports two independent drives: "Drive 1" and "Drive 2".
Only one drive is active at a time. The active drive determines which source
(drive image or physical device) all drive-based operations use.

## Drive selection

The top of the Drive tab contains two light buttons labelled "Drive 1" and
"Drive 2", side by side and right aligned. The active drive is shown as a
pressed button.

- Clicking an inactive button selects that drive.
- Clicking the active button deselects (unmounts) the drive.
- Selecting a drive restores its remembered source if one is available.
- A selected drive may have no image loaded; its drive fields then stay empty.

The last active drive is remembered across sessions.

### Dismount feedback

Clicking the active drive dismounts it. The status line shows `Dismount HD 1`
or `Dismount HD 2` for the drive being dropped, followed by the commit
percentage while pending undo changes are flushed to the base image. The
recorder LCD shows the same label with a bar and percentage in place of the
song info. Once the dismount completes, the status line shows `Ready` and the
LCD returns to its normal song or no-drive display.

## Startup

On startup HD24connect loads the remembered source for each drive and the
last active drive:

1. If the last active drive is available, it is selected.
2. If it is unavailable, the other drive is selected when its source opens.
3. If neither drive can be opened, no drive is selected.
4. If no drive has ever been selected, the existing auto-detection and
   last-used-image logic chooses the initial source.

An explicit `--dev` argument still overrides startup discovery and is
assigned to the last active drive (Drive 1 when no drive was active).

## Per-drive sources

The File menu item "Open drive image..." opens the chosen image in the
active drive. When no drive is active, Drive 1 is used. Physical devices
selected through "Select device" follow the same rule.

Each drive remembers its own source independently. Switching drives does not
change the other drive's source.

## Recorder display

When no drive is selected, the recorder LCD permanently shows:

```text
 No Disk Drive
   Selected
```

The message is not a timed hint and remains visible until the active drive has
an image or device mounted. This also applies when a drive button is selected
but that drive has no source yet.

## HD24 to HD24 copy tab

The "HD24→HD24" tab copies audio from the source HD24 drive to another
mounted drive. The source is the project and song currently selected on the
Project/Song tab. Selecting "-- All songs --" on the Project/Song tab copies
every song in the current project.

The tab contains:

- Read-only source fields for the current drive, project, and song. These
  follow the selection on the Project/Song tab.
- "Target drive": one of the mounted drives. The source drive is listed but
  cannot be used as the target.
- "Target project": an existing project on the target drive.
- "Target song": an existing song in the target project, or the special
  unnumbered "-- Create new song --" choice.
- "Transfer": validates the selection, checks free space, and copies the
  selected song or songs.

Existing target songs are numbered like the Project/Song tab song list.
Unnumbered entries such as "-- Create new song --" are special choices. Only
existing target projects are currently offered.

For a single source song, choosing an existing target song prompts for
confirmation before the target song is reset and overwritten. Choosing
"-- Create new song --" creates a new song on the target drive using the
source song's name, sample rate, and track count, then copies into it. For
"all songs", new target songs are always created in the target project; the
target song choice is ignored.

The source and target song geometry must match: the same number of logical
tracks, sample rate, and bit depth. When they do not match, that song is
reported as a failure and is not copied. Audio blocks are copied verbatim from
the source song to freshly allocated blocks in the target song, so the copy is
fast and does not resample or otherwise process audio. Locate points and other
song metadata are not copied; the target song keeps its own metadata.

Before any transfer starts, the target drive must have enough free space for
the selected source audio. When space is insufficient, the status line reports
the required and available byte counts. Transfers require write mode on both
drives and are rejected while recovery mode is active. Progress and a summary
of copied and failed songs are shown in the status line.