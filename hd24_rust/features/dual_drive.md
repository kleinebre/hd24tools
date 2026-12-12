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
