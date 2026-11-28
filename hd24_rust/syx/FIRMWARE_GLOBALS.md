# Firmware global/data labels

Runtime address = `0x30070000 + file offset`.

These labels come from call-site behaviour and nearby string/command use.
`confirmed` means multiple independent call sites agree. `candidate`
means the label fits the current evidence but the exact C type or role is
still open. Keep this file with `FIRMWARE_GLOBALS.md` referenced from the
assembly annotations.

| Address | Label | Type | Confidence | Evidence |
|---|---|---|---|---|
| `0x30003474` | `mailbox_status_word` | u16 | confirmed | `0x30040000` handler writes `167`; mailbox/status paths read it. |
| `0x300034c0` | `song_count` | u16 | confirmed | Used as `song_count - 1` for max song index; cleared when no song. |
| `0x300034c2` | `last_or_alternate_song_index` | u16 | candidate | Used when requested song index is `-1`; cleared/set in song-list update. |
| `0x30003488` | `meter_table_index` | u16 | candidate | Indexes word tables at `0x300160a4` / `0x300160b0`. |
| `0x30003494` | `meter_table_selector` | u16 | candidate | Selects which meter/level table is used. |
| `0x30003b38` | `main_ui_mailbox` | mailbox | confirmed | Main UI send/receive wrappers use this channel. |
| `0x300160a4` | `meter_table_a` | u16[] | candidate | Word table indexed by `meter_table_index`. |
| `0x300160b0` | `meter_table_b` | u16[] | candidate | Alternate word table indexed by `meter_table_index`. |
| `0x3001610c` | `project_list_base` | struct[] | confirmed | Project/song manager; 74-byte stride, name at `+0x50`. |
| `0x3001614d` | `ui_refresh_flag` | u8 | candidate | Set/cleared around project/format refresh paths. |
| `0x30016150` | `project_count` | u16 | candidate | Cleared on project reset and used by project-list code. |
| `0x30016154` | `current_project_index` | u16 | confirmed | Indexes project list and project state. |
| `0x300161a0` | `song_list_base` | struct[] | confirmed | Song-list state; 74-byte stride, names/selection. |
| `0x30017df8` | `current_song_name` | char[] | candidate | Compared/copied as the active song name. |
| `0x30017e88` | `song_cache_header` | unknown | candidate | Sits immediately before the song cache. |
| `0x30017e94` | `song_cache_base` | struct[99] | confirmed | 70-byte records; `used` at `+0`, name at `+4`. |
| `0x300199a8` | `current_song_index` | i16 | confirmed | `-1` means no song; indexes `song_cache_base`. |
| `0x300199aa` | `song_config_pending` | u8 | candidate | Tested/cleared around song-config mailbox sends. |
| `0x300199ac` | `song_length_or_wamples` | u32 | candidate | Used in song-info output and time/length calculations. |
| `0x300199b0` | `track_or_drive_count` | u16 | candidate | High byte gates drive/channel loops in song config. |
| `0x300199b4` | `sample_rate` | u32 | confirmed | Compared with `44100`, `48000`, `88200`, `96000`. |
| `0x300199b8` | `sample_rate_low_byte` | u8 | candidate | Combined with `sample_rate` into the song-config word. |
| `0x300199bc` | `audio_blocks_or_length` | u32 | candidate | Sent in song config and copied to song-info output. |
| `0x300199c0` | `track_slip` | i32 | confirmed | Clamped to `-200..200` or `-300..100` by sample rate. |
| `0x300199c4` | `song_flag_byte_0` | u8 | candidate | Copied to song-info output byte 112. |
| `0x300199c5` | `song_flag_byte_1` | u8 | candidate | Copied to song-info output byte 113. |
| `0x300199c8` | `channel_used_flags` | u8[25] | confirmed | 8-byte stride; loop `0..24`; drives `0x50050000` sends. |
| `0x300199cc` | `channel_values` | u32[25] | confirmed | Parallel 8-byte-stride values for channel sends. |
| `0x30019a88` | `drive_used_flags` | u8[26] | confirmed | 20-byte stride; loop `0..25`; drives `0x30080000` sends. |
| `0x30019a8c` | `drive_values` | u32[26] | confirmed | Parallel 20-byte-stride values for drive sends. |
| `0x300812b6` | `nucleus_task_name_table` | char*[] | confirmed | `ENGINE`, `SONG`, `FLASH`, `METER`, ... task names. |

## Notes

- `project_list_base` and `song_list_base` are UI/list caches, not the
  on-disk project/song records. See `FIRMWARE_FST_NOTES.md` section 7.
- `song_cache_base` is consumed by `sub_300a4b10_send_current_song_config`
  and `sub_300a4e98_get_song_info`; neither routine reads the FST.
- Candidate labels should be promoted only after a caller/callee proves
  the property type and meaning.
