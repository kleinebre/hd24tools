use crate::fst::bytes::{name_to_string, read_u32_be};

/// Number of locate points stored in a song entry.
pub const LOCATE_POINT_COUNT: usize = 25;
/// Size of one locate point entry.
pub const LOCATE_POINT_BYTES: usize = 12;
/// Offset of the locate point block within a song entry.
pub const LOCATE_POINTS_OFFSET: usize = 0xb8;
/// Length of a locate point name.
pub const LOCATE_NAME_LEN: usize = 8;

/// Index of the song-start locate point (relative time offset).
pub const LOCATE_SONG_START: usize = 0;
/// Index of the loop-start locate point.
pub const LOCATE_LOOP_START: usize = 1;
/// Index of the loop-end locate point.
pub const LOCATE_LOOP_END: usize = 2;
/// Index of the punch-in locate point.
pub const LOCATE_PUNCH_IN: usize = 21;
/// Index of the punch-out locate point.
pub const LOCATE_PUNCH_OUT: usize = 22;
/// Index of the edit-in locate point.
pub const LOCATE_EDIT_IN: usize = 23;
/// Index of the edit-out locate point.
pub const LOCATE_EDIT_OUT: usize = 24;

/// One locate point: a timecode and an eight-byte name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocatePoint {
    /// Timecode in samples/wamples from the start of the song.
    pub timecode: u32,
    /// Locate point name, not necessarily null terminated.
    pub name: [u8; LOCATE_NAME_LEN],
}

impl LocatePoint {
    /// Locate point name as a lossy UTF-8 string.
    pub fn name(&self) -> String {
        name_to_string(&self.name)
    }
}

/// Parse the locate point block from an editable song metadata buffer.
pub(crate) fn parse_locate_points(buffer: &[u8]) -> [LocatePoint; LOCATE_POINT_COUNT] {
    let mut points = [LocatePoint {
        timecode: 0,
        name: [0u8; LOCATE_NAME_LEN],
    }; LOCATE_POINT_COUNT];

    for (index, point) in points.iter_mut().enumerate() {
        let offset = LOCATE_POINTS_OFFSET + index * LOCATE_POINT_BYTES;
        let mut name = [0u8; LOCATE_NAME_LEN];
        name.copy_from_slice(&buffer[offset + 4..offset + 4 + LOCATE_NAME_LEN]);
        *point = LocatePoint {
            timecode: read_u32_be(buffer, offset),
            name,
        };
    }

    points
}
