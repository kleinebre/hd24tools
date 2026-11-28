//! Interactive sector browser/editor support.
//!
//! The functions in this module implement the non-interactive core of
//! `hd24hexview`. The binary in `src/bin/hd24hexview.rs` only handles the
//! terminal loop and user prompts; all byte manipulation and source access is
//! kept here so it can be tested without a terminal.

use crate::error::SectorError;
use crate::fst::commit::commit_sectors;
use crate::fst::{BitTable, DriveUsageTable, Superblock, swap_words_in_place};
use crate::sector::{SECTOR_SIZE, SectorSource};
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write as _};

/// Default name used when dumping a sector range to a file.
pub const DEFAULT_DUMP_FILE: &str = "outfile.dmp";

/// What the caller should do after a command has been executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// The user asked to quit.
    pub quit: bool,
    /// Re-read the current sector from the source.
    pub read: bool,
    /// Display the current sector after this step.
    pub dump: bool,
}

impl Step {
    const fn idle() -> Self {
        Self {
            quit: false,
            read: false,
            dump: false,
        }
    }

    const fn redraw() -> Self {
        Self {
            quit: false,
            read: true,
            dump: true,
        }
    }

    const fn painted() -> Self {
        Self {
            quit: false,
            read: false,
            dump: true,
        }
    }

    const fn quit() -> Self {
        Self {
            quit: true,
            read: false,
            dump: false,
        }
    }
}

/// State machine for one interactive hex-view session.
pub struct HexSession {
    source: Box<dyn SectorSource>,
    expert: bool,
    sector: u64,
    buffer: [u8; SECTOR_SIZE],
    block_start: u64,
    block_end: u64,
    write_offset: u64,
    filename: String,
    last_search: Vec<u8>,
    graph_mode: bool,
    dirty_sectors: Vec<u32>,
}

impl HexSession {
    /// Create a session positioned on sector zero.
    pub fn new(source: Box<dyn SectorSource>, expert: bool) -> Self {
        Self {
            source,
            expert,
            sector: 0,
            buffer: [0; SECTOR_SIZE],
            block_start: 0,
            block_end: 0,
            write_offset: 0,
            filename: DEFAULT_DUMP_FILE.to_owned(),
            last_search: Vec::new(),
            graph_mode: false,
            dirty_sectors: Vec::new(),
        }
    }

    /// Current sector number.
    pub fn sector(&self) -> u64 {
        self.sector
    }

    /// Current in-memory sector contents.
    pub fn buffer(&self) -> &[u8; SECTOR_SIZE] {
        &self.buffer
    }

    /// Marked block, as a half-open sector range.
    pub fn block(&self) -> (u64, u64) {
        (self.block_start, self.block_end)
    }

    /// Name used by the `w` command.
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Sector offset used by the `w` command.
    pub fn write_offset(&self) -> u64 {
        self.write_offset
    }

    /// Whether writes to the source are enabled.
    pub fn expert(&self) -> bool {
        self.expert
    }

    /// Whether graph mode is currently enabled.
    ///
    /// The original tool only tracks this flag; it does not change the dump.
    pub fn graph_mode(&self) -> bool {
        self.graph_mode
    }

    /// Find the sector belonging to the first completely free allocation
    /// cluster according to the current file system metadata.
    pub fn next_free_sector(&mut self) -> Result<Option<u64>, SectorError> {
        let mut boot = [0u8; SECTOR_SIZE];
        self.source.read_sector(0, &mut boot)?;
        swap_words_in_place(&mut boot);
        let superblock = Superblock::parse(&boot)?;

        let start = superblock.drive_usage_start_sector as u64;
        let sectors = superblock.drive_usage_sectors as u64;
        let end = start
            .checked_add(sectors)
            .ok_or(SectorError::InvalidMetadata(
                "drive usage table range overflows",
            ))?;
        if sectors == 0 || end > self.source.sector_count() {
            return Err(SectorError::InvalidMetadata(
                "drive usage table lies outside the source",
            ));
        }
        let length = usize::try_from(sectors * SECTOR_SIZE as u64)
            .map_err(|_| SectorError::InvalidMetadata("drive usage table is too large"))?;
        let mut data = vec![0u8; length];
        self.source.read_sectors(start, &mut data)?;
        for sector in data.as_chunks_mut::<SECTOR_SIZE>().0 {
            swap_words_in_place(sector);
        }
        let usage = DriveUsageTable::from_bits(BitTable::from_bytes(data));
        Ok(superblock.next_free_sector(&usage, 0))
    }

    /// Read the current sector into the edit buffer.
    pub fn read_current(&mut self) -> Result<(), SectorError> {
        self.source.read_sector(self.sector, &mut self.buffer)
    }

    /// Render the current sector as a hex/ASCII dump.
    pub fn display(&self) -> String {
        format_hex_dump(self.sector, &self.buffer)
    }

    /// Execute one command line and report what the terminal loop should do.
    pub fn execute(
        &mut self,
        line: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Step, SectorError> {
        let command = line.trim_end_matches([' ', '\t', '\n', '\r']);
        if command.is_empty() {
            return Ok(Step::redraw());
        }

        if let Some(step) = self.simple(command, out)? {
            return Ok(step);
        }
        if let Some(step) = self.write_command(command, out)? {
            return Ok(step);
        }
        if let Some(step) = self.block_command(command, out)? {
            return Ok(step);
        }
        if let Some(step) = self.search_command(command, out)? {
            return Ok(step);
        }
        if let Some(step) = self.edit_command(command, out)? {
            return Ok(step);
        }
        if let Some(step) = self.navigation_command(command, out)? {
            return Ok(step);
        }

        match command {
            "freesec" => {
                let sector = self.next_free_sector()?.unwrap_or(0);
                writeln!(out, "Sector {sector:08X}")?;
                writeln!(out, "{sector}")?;
            }
            "commit" => {
                if !self.source.is_writable() {
                    writeln!(out, "This source is read-only.")?;
                    return Ok(Step::idle());
                }
                if self.dirty_sectors.is_empty() {
                    writeln!(out, "Nothing to commit.")?;
                    return Ok(Step::idle());
                }
                commit_sectors(&mut self.source, &self.dirty_sectors, false)?;
                self.dirty_sectors.clear();
                writeln!(out, "Committed metadata backup blocks.")?;
            }
            _ => {
                writeln!(out, "Unknown command: {command}")?;
                writeln!(out, "Type ? for help.")?;
            }
        }
        Ok(Step::idle())
    }

    fn simple(
        &mut self,
        command: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Option<Step>, SectorError> {
        match command {
            "q" | "quit" => return Ok(Some(Step::quit())),
            "?" | "help" => {
                print_help(out)?;
                return Ok(Some(Step::idle()));
            }
            "version" => {
                writeln!(out, "hd24hexview {}", env!("CARGO_PKG_VERSION"))?;
                return Ok(Some(Step::idle()));
            }
            "gon" => {
                if !self.graph_mode {
                    self.graph_mode = true;
                    writeln!(out, "Enabling graph mode.")?;
                }
                return Ok(Some(Step::idle()));
            }
            "goff" | "gof" => {
                if self.graph_mode {
                    self.graph_mode = false;
                    writeln!(out, "Disabling graph mode.")?;
                }
                return Ok(Some(Step::idle()));
            }
            "." => return Ok(Some(Step::painted())),
            "d" => return Ok(Some(Step::redraw())),
            "fix" => {
                swap_words_in_place(&mut self.buffer);
                writeln!(out, "Byte order of the in-memory sector was reversed.")?;
                return Ok(Some(Step::painted()));
            }
            _ => {}
        }
        Ok(None)
    }

    fn write_command(
        &mut self,
        command: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Option<Step>, SectorError> {
        if command == "wo" {
            self.write_offset = 0;
            writeln!(out, "Write offset cleared.")?;
            return Ok(Some(Step::idle()));
        }
        if let Some(rest) = command.strip_prefix("wo") {
            let Some(offset) = parse_hex_u64(rest) else {
                writeln!(out, "Invalid write offset: {rest}")?;
                return Ok(Some(Step::idle()));
            };
            self.write_offset = offset;
            writeln!(out, "Write offset set to {offset} sectors.")?;
            return Ok(Some(Step::idle()));
        }
        if command == "w" {
            return self.dump_to_file(out).map(Some);
        }
        if command == "ws" {
            return self.write_current(out).map(Some);
        }
        if let Some(rest) = command.strip_prefix('n') {
            return self.set_filename(rest, out).map(Some);
        }
        Ok(None)
    }

    fn dump_to_file(&mut self, out: &mut impl std::io::Write) -> Result<Step, SectorError> {
        if self.block_end <= self.block_start {
            writeln!(out, "Please set block start/end first.")?;
            return Ok(Step::idle());
        }
        if is_dangerous_output(&self.filename) && !self.expert {
            writeln!(out, "Writing to devices requires expert mode.")?;
            return Ok(Step::idle());
        }
        writeln!(
            out,
            "Writing {} sectors to {}",
            self.block_end - self.block_start,
            self.filename
        )?;
        let written = dump_range_to_file(
            self.source.as_mut(),
            self.block_start,
            self.block_end,
            self.write_offset,
            &self.filename,
        )?;
        writeln!(out, "Done ({written} bytes).")?;
        Ok(Step::idle())
    }

    fn write_current(&mut self, out: &mut impl std::io::Write) -> Result<Step, SectorError> {
        if !self.expert {
            writeln!(
                out,
                "Expert mode is not enabled. Writing sectors is disabled."
            )?;
            return Ok(Step::idle());
        }
        if !self.source.is_writable() {
            writeln!(out, "This source is read-only.")?;
            return Ok(Step::idle());
        }
        self.source.write_sector(self.sector, &self.buffer)?;
        if let Ok(sector) = u32::try_from(self.sector) {
            self.dirty_sectors.push(sector);
        }
        writeln!(out, "Sector {} written.", self.sector)?;
        Ok(Step::redraw())
    }

    fn set_filename(
        &mut self,
        rest: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Step, SectorError> {
        if rest.is_empty() {
            self.filename = DEFAULT_DUMP_FILE.to_owned();
        } else {
            if is_dangerous_output(rest) && !self.expert {
                writeln!(out, "Writing to devices requires expert mode.")?;
                return Ok(Step::idle());
            }
            self.filename = rest.to_owned();
        }
        writeln!(out, "Current output filename is {}", self.filename)?;
        Ok(Step::idle())
    }

    fn block_command(
        &mut self,
        command: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Option<Step>, SectorError> {
        if command.starts_with("bc") {
            self.block_start = 0;
            self.block_end = 0;
            writeln!(out, "Block selection cleared.")?;
            return Ok(Some(Step::idle()));
        }
        if command.starts_with("bb") {
            self.block_start = self.sector;
            writeln!(out, "Block start set.")?;
            return Ok(Some(Step::idle()));
        }
        if command.starts_with("be") {
            self.block_end = self.sector.saturating_add(1);
            writeln!(out, "Block end set.")?;
            return Ok(Some(Step::idle()));
        }
        if command.starts_with("scs") {
            return self.set_block_checksum(out).map(Some);
        }
        if command.starts_with("cs") {
            return self.show_block_checksum(out).map(Some);
        }
        if command.starts_with("diff") {
            return self.compare_block(out).map(Some);
        }
        if command.starts_with('p') {
            return self.paste_block_start(out).map(Some);
        }
        Ok(None)
    }

    fn show_block_checksum(&mut self, out: &mut impl std::io::Write) -> Result<Step, SectorError> {
        if self.block_end <= self.block_start {
            writeln!(out, "Please set block start/end first.")?;
            return Ok(Step::idle());
        }
        let checksum = block_checksum(self.source.as_mut(), self.block_start, self.block_end)?;
        writeln!(out, "Block checksum is {checksum}")?;
        Ok(Step::idle())
    }

    fn set_block_checksum(&mut self, out: &mut impl std::io::Write) -> Result<Step, SectorError> {
        if self.block_end != self.sector.saturating_add(1) {
            writeln!(out, "Current sector must be block end.")?;
            return Ok(Step::idle());
        }
        let checksum = block_checksum(self.source.as_mut(), self.block_start, self.block_end)?;
        set_zero_checksum(&mut self.buffer, checksum);
        writeln!(
            out,
            "Checksum adjusted in the buffer; use 'ws' to write it."
        )?;
        Ok(Step::painted())
    }

    fn compare_block(&mut self, out: &mut impl std::io::Write) -> Result<Step, SectorError> {
        if self.block_end <= self.block_start {
            writeln!(out, "Please set block start/end first.")?;
            return Ok(Step::idle());
        }
        compare_range(
            self.source.as_mut(),
            self.block_start,
            self.block_end,
            self.sector,
            out,
        )?;
        Ok(Step::idle())
    }

    fn paste_block_start(&mut self, out: &mut impl std::io::Write) -> Result<Step, SectorError> {
        if self.block_end <= self.block_start {
            writeln!(out, "Mark a block first.")?;
            return Ok(Step::idle());
        }
        self.source
            .read_sector(self.block_start, &mut self.buffer)?;
        writeln!(
            out,
            "Block start pasted into the buffer; use 'ws' to write it."
        )?;
        Ok(Step::painted())
    }

    fn search_command(
        &mut self,
        command: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Option<Step>, SectorError> {
        let Some(rest) = command.strip_prefix('s') else {
            return Ok(None);
        };
        if command.starts_with("scs") {
            return Ok(None);
        }
        if rest.is_empty() {
            if self.last_search.is_empty() {
                writeln!(out, "No previous search pattern.")?;
                return Ok(Some(Step::idle()));
            }
        } else {
            let Some(pattern) = parse_hex_bytes(rest) else {
                writeln!(out, "Error: not a valid hex or quoted string.")?;
                return Ok(Some(Step::idle()));
            };
            self.last_search = pattern;
        }
        let (first, end) = if self.block_end > self.block_start {
            (self.block_start, self.block_end)
        } else {
            (0, self.source.sector_count())
        };
        writeln!(
            out,
            "Scanning sectors {first}..{end} for {} byte(s).",
            self.last_search.len()
        )?;
        match search_source(self.source.as_mut(), &self.last_search, first, end)? {
            Some(offset) => {
                self.sector = offset / SECTOR_SIZE as u64;
                writeln!(
                    out,
                    "Found on offset 0x{offset:08X} (sector {}).",
                    self.sector
                )?;
                Ok(Some(Step::redraw()))
            }
            None => {
                writeln!(out, "Not found.")?;
                Ok(Some(Step::idle()))
            }
        }
    }

    fn edit_command(
        &mut self,
        command: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Option<Step>, SectorError> {
        if let Some(rest) = command.strip_prefix('e') {
            let Some((position, bytes)) = parse_edit_args(rest) else {
                writeln!(out, "Usage: e<pos> <hex bytes|'text'>")?;
                return Ok(Some(Step::idle()));
            };
            match edit_bytes(&mut self.buffer, position, &bytes) {
                Ok(()) => {
                    writeln!(
                        out,
                        "Edited {} byte(s) at offset {}.",
                        bytes.len(),
                        position
                    )?;
                }
                Err(reason) => writeln!(out, "Edit failed: {reason}")?,
            }
            return Ok(Some(Step::painted()));
        }
        if let Some(rest) = command.strip_prefix('m') {
            let Some((from, length, target)) = parse_move_args(rest) else {
                writeln!(out, "Usage: m<from>L<len> <target>")?;
                return Ok(Some(Step::idle()));
            };
            match move_bytes(&mut self.buffer, from, length, target) {
                Ok(()) => {
                    writeln!(
                        out,
                        "Moved {length} byte(s) from {from} to {target} in the buffer."
                    )?;
                }
                Err(reason) => writeln!(out, "Move failed: {reason}")?,
            }
            return Ok(Some(Step::painted()));
        }
        Ok(None)
    }

    fn navigation_command(
        &mut self,
        command: &str,
        out: &mut impl std::io::Write,
    ) -> Result<Option<Step>, SectorError> {
        if command == "+" {
            self.sector = self.next_sector();
            return Ok(Some(Step::redraw()));
        }
        if let Some(rest) = command.strip_prefix('+') {
            match parse_hex_u64(rest) {
                Some(count) => self.sector = self.sector.saturating_add(count),
                None => writeln!(out, "Invalid sector count: {rest}")?,
            }
            return Ok(Some(Step::redraw()));
        }
        if command == "-" {
            self.sector = self.sector.saturating_sub(1);
            return Ok(Some(Step::redraw()));
        }
        if let Some(rest) = command.strip_prefix('-') {
            match parse_hex_u64(rest) {
                Some(count) => self.sector = self.sector.saturating_sub(count),
                None => writeln!(out, "Invalid sector count: {rest}")?,
            }
            return Ok(Some(Step::redraw()));
        }
        if let Some(rest) = command.strip_prefix("d-") {
            let Some(count) = parse_hex_u64(rest) else {
                writeln!(out, "Invalid sector count: {rest}")?;
                return Ok(Some(Step::idle()));
            };
            let last = self.last_sector().saturating_add(1);
            self.sector = last.saturating_sub(count);
            return Ok(Some(Step::redraw()));
        }
        if let Some(rest) = command.strip_prefix('d') {
            let Some(sector) = parse_hex_u64(rest) else {
                writeln!(out, "Invalid sector number: {rest}")?;
                return Ok(Some(Step::idle()));
            };
            self.sector = sector;
            return Ok(Some(Step::redraw()));
        }
        if let Some(rest) = command.strip_prefix('o') {
            let Some(offset) = parse_hex_u64(rest) else {
                writeln!(out, "Invalid offset: {rest}")?;
                return Ok(Some(Step::idle()));
            };
            self.sector = offset / SECTOR_SIZE as u64;
            return Ok(Some(Step::redraw()));
        }
        Ok(None)
    }

    fn last_sector(&self) -> u64 {
        self.source.sector_count().saturating_sub(1)
    }

    fn next_sector(&self) -> u64 {
        if self.sector >= self.last_sector() {
            0
        } else {
            self.sector + 1
        }
    }
}

/// Parse a hexadecimal number, allowing an optional `0x` prefix.
pub fn parse_hex_u64(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u64::from_str_radix(digits, 16).ok()
}

/// Parse hex bytes (`41 42 43`) or a quoted string (`'ABC'`).
pub fn parse_hex_bytes(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'')?;
        return Some(inner.as_bytes().to_vec());
    }
    let mut bytes = Vec::new();
    for token in text.split_whitespace() {
        let token = token.strip_prefix("0x").unwrap_or(token);
        if token.is_empty() || token.len() > 2 {
            return None;
        }
        bytes.push(u8::from_str_radix(token, 16).ok()?);
    }
    Some(bytes)
}

fn parse_edit_args(text: &str) -> Option<(usize, Vec<u8>)> {
    let mut parts = text.splitn(2, char::is_whitespace);
    let position = parse_hex_u64(parts.next()?)? as usize;
    let bytes = parse_hex_bytes(parts.next().unwrap_or(""))?;
    Some((position, bytes))
}

fn parse_move_args(text: &str) -> Option<(usize, usize, usize)> {
    let (spec, target) = text.split_once(char::is_whitespace)?;
    let separator = spec.find(['L', 'l'])?;
    let from = parse_hex_u64(&spec[..separator])? as usize % SECTOR_SIZE;
    let length = parse_hex_u64(&spec[separator + 1..])? as usize % SECTOR_SIZE;
    let target = parse_hex_u64(target.trim())? as usize % SECTOR_SIZE;
    Some((from, length, target))
}

fn safe_display_byte(byte: u8) -> u8 {
    if (32..=126).contains(&byte) {
        byte
    } else {
        b'.'
    }
}

/// Render a sector as a hex/ASCII dump.
pub fn format_hex_dump(sector: u64, buffer: &[u8; SECTOR_SIZE]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Sector {sector:08X}");
    let base = sector.saturating_mul(SECTOR_SIZE as u64);
    for row in 0..SECTOR_SIZE / 16 {
        let start = row * 16;
        let _ = write!(out, "{:08X}  ", base.saturating_add(start as u64));
        for column in 0..16 {
            let _ = write!(out, "{:02X}", buffer[start + column]);
            let _ = if column == 7 {
                write!(out, "-")
            } else {
                write!(out, " ")
            };
        }
        let _ = write!(out, " ");
        for column in 0..16 {
            let byte = buffer[start + column];
            let _ = out.write_char(if (32..=126).contains(&byte) {
                char::from(byte)
            } else {
                '.'
            });
        }
        let _ = writeln!(out);
    }
    out
}

/// Sum all 32-bit little-endian words in the given sector range.
pub fn block_checksum(
    source: &mut dyn SectorSource,
    first: u64,
    end: u64,
) -> Result<u32, SectorError> {
    let mut sector = [0u8; SECTOR_SIZE];
    let mut checksum = 0u32;
    for current in first..end {
        source.read_sector(current, &mut sector)?;
        for word in sector.as_chunks::<4>().0 {
            checksum = checksum.wrapping_add(u32::from_le_bytes(*word));
        }
    }
    Ok(checksum)
}

/// Adjust the final 32-bit word so the block sums to zero.
pub fn set_zero_checksum(buffer: &mut [u8; SECTOR_SIZE], checksum: u32) {
    let old = u32::from_le_bytes([
        buffer[SECTOR_SIZE - 4],
        buffer[SECTOR_SIZE - 3],
        buffer[SECTOR_SIZE - 2],
        buffer[SECTOR_SIZE - 1],
    ]);
    let adjusted = old.wrapping_sub(checksum);
    buffer[SECTOR_SIZE - 4..].copy_from_slice(&adjusted.to_le_bytes());
}

/// Write `bytes` into a sector at `position`, rejecting overflows.
pub fn edit_bytes(
    buffer: &mut [u8; SECTOR_SIZE],
    position: usize,
    bytes: &[u8],
) -> Result<(), &'static str> {
    let end = position
        .checked_add(bytes.len())
        .ok_or("edit position overflows")?;
    if end > SECTOR_SIZE {
        return Err("edit exceeds the end of the sector");
    }
    buffer[position..end].copy_from_slice(bytes);
    Ok(())
}

/// Copy `length` bytes within a sector from `from` to `target`.
pub fn move_bytes(
    buffer: &mut [u8; SECTOR_SIZE],
    from: usize,
    length: usize,
    target: usize,
) -> Result<(), &'static str> {
    if from + length > SECTOR_SIZE || target + length > SECTOR_SIZE {
        return Err("move exceeds the end of the sector");
    }
    buffer.copy_within(from..from + length, target);
    Ok(())
}

/// Search a sector range for `pattern`, allowing matches across boundaries.
///
/// Only start offsets within the first sector of each two-sector window are
/// reported, so the returned offset is always the earliest match.
pub fn search_source(
    source: &mut dyn SectorSource,
    pattern: &[u8],
    first: u64,
    end: u64,
) -> Result<Option<u64>, SectorError> {
    if pattern.is_empty() || end <= first || pattern.len() > 2 * SECTOR_SIZE {
        return Ok(None);
    }
    let mut window = [0u8; 2 * SECTOR_SIZE];
    for sector in first..end {
        let sectors = if sector + 1 < end { 2 } else { 1 };
        let bytes = sectors * SECTOR_SIZE;
        source.read_sectors(sector, &mut window[..bytes])?;
        for start in 0..SECTOR_SIZE {
            let pattern_end = start + pattern.len();
            if pattern_end > bytes {
                break;
            }
            if window[start..pattern_end] == *pattern {
                return Ok(Some(sector * SECTOR_SIZE as u64 + start as u64));
            }
        }
    }
    Ok(None)
}

/// Print a byte-by-byte comparison of a block against a destination range.
pub fn compare_range(
    source: &mut dyn SectorSource,
    first: u64,
    end: u64,
    current: u64,
    out: &mut impl std::io::Write,
) -> Result<bool, SectorError> {
    writeln!(
        out,
        "Compare range from offset 0x{:08X} to offset 0x{:08X}",
        first.saturating_mul(SECTOR_SIZE as u64),
        end.saturating_mul(SECTOR_SIZE as u64).saturating_sub(1)
    )?;
    let mut original = [0u8; SECTOR_SIZE];
    let mut destination = [0u8; SECTOR_SIZE];
    let mut any_differences = false;
    for sector in first..end {
        source.read_sector(sector, &mut original)?;
        let destination_sector = current.saturating_add(sector - first);
        match source.read_sector(destination_sector, &mut destination) {
            Ok(()) => {}
            Err(SectorError::OutOfRange { .. }) => {
                writeln!(
                    out,
                    "Destination sector {destination_sector} is out of range."
                )?;
                return Ok(any_differences);
            }
            Err(error) => return Err(error),
        }
        for row in 0..SECTOR_SIZE / 16 {
            let start = row * 16;
            let differences: Vec<usize> = (0..16)
                .filter(|column| original[start + column] != destination[start + column])
                .collect();
            if differences.is_empty() {
                continue;
            }
            any_differences = true;
            write!(
                out,
                "{:08X}  ",
                sector
                    .saturating_mul(SECTOR_SIZE as u64)
                    .saturating_add(start as u64)
            )?;
            for column in 0..16 {
                if differences.contains(&column) {
                    write!(out, "{:02X}", original[start + column])?;
                } else {
                    write!(out, "  ")?;
                }
                out.write_all(if column == 7 { b"-" } else { b" " })?;
            }
            write!(out, " ")?;
            for column in 0..16 {
                out.write_all(&[safe_display_byte(original[start + column])])?;
            }
            writeln!(out)?;

            write!(
                out,
                "{:08X}  ",
                destination_sector
                    .saturating_mul(SECTOR_SIZE as u64)
                    .saturating_add(start as u64)
            )?;
            for column in 0..16 {
                write!(out, "{:02X}", destination[start + column])?;
                out.write_all(if column == 7 { b"-" } else { b" " })?;
            }
            write!(out, " ")?;
            for column in 0..16 {
                let byte = destination[start + column];
                out.write_all(&[if differences.contains(&column) {
                    safe_display_byte(byte)
                } else {
                    b' '
                }])?;
            }
            writeln!(out)?;
        }
    }
    if any_differences {
        writeln!(out)?;
    } else {
        writeln!(out, "Blocks are equal.")?;
    }
    Ok(any_differences)
}

/// Copy a sector range to a file at the given sector offset.
///
/// Returns the number of bytes written.
pub fn dump_range_to_file(
    source: &mut dyn SectorSource,
    first: u64,
    end: u64,
    write_offset: u64,
    filename: &str,
) -> Result<u64, SectorError> {
    if end <= first {
        return Err(SectorError::InvalidMetadata("empty sector range"));
    }
    if filename.is_empty() {
        return Err(SectorError::InvalidMetadata("empty output filename"));
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(filename)?;
    let start = write_offset
        .checked_mul(SECTOR_SIZE as u64)
        .ok_or(SectorError::InvalidMetadata("write offset too large"))?;
    file.seek(SeekFrom::Start(start))?;
    let mut sector = [0u8; SECTOR_SIZE];
    let mut written = 0u64;
    for current in first..end {
        source.read_sector(current, &mut sector)?;
        file.write_all(&sector)?;
        written += SECTOR_SIZE as u64;
    }
    file.flush()?;
    Ok(written)
}

fn is_dangerous_output(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("/dev/") || lower.starts_with("\\\\.\\") || lower.starts_with("//./")
}

fn print_help(out: &mut impl std::io::Write) -> Result<(), SectorError> {
    writeln!(out, "Help for hd24hexview {}", env!("CARGO_PKG_VERSION"))?;
    writeln!(out, "==============================")?;
    writeln!(out, "General:")?;
    writeln!(out, "   q       quit")?;
    writeln!(out, "   ?       shows this help")?;
    writeln!(out)?;
    writeln!(out, "Navigation:")?;
    writeln!(out, "   +        dump next sector")?;
    writeln!(out, "   +<n>     increment n sectors, then dump sector")?;
    writeln!(out, "   -        dump prev sector")?;
    writeln!(out, "   -<n>     decrement n sectors, then dump sector")?;
    writeln!(out, "   .        re-display current sector")?;
    writeln!(out, "   d<hex>   dump sector <hex>")?;
    writeln!(out, "   d-<hex>  dump sector totalnumberofsectors-<hex>")?;
    writeln!(out, "   d        re-read current sector from disk")?;
    writeln!(out, "   m<from>l<hexlen> <to>")?;
    writeln!(
        out,
        "            move <hexlen> bytes from offset <from> to <to>"
    )?;
    writeln!(out, "   o<hex>   dump sector that contains offset <hex>")?;
    writeln!(
        out,
        "   s x y..  scan marked block for byte sequence x y ..."
    )?;
    writeln!(out, "   s'...'   scan marked block for exact string")?;
    writeln!(out, "   e<p> xx  edit byte sequence at pos p to xxxx ")?;
    writeln!(out, "   e<p> 'x' edit pos p to string 'x'")?;
    writeln!(out)?;
    writeln!(out, "Block commands:")?;
    writeln!(out, "   bb       mark start of sector as block beginning")?;
    writeln!(out, "   be       mark end of sector as block end")?;
    writeln!(out, "   bc       block clear")?;
    writeln!(out, "   diff     compare marked block with current")?;
    writeln!(
        out,
        "   p        paste first sector of marked block to current sector"
    )?;
    writeln!(out)?;
    writeln!(out, "File commands:")?;
    writeln!(out, "   n<xx>    set filename to xx")?;
    writeln!(out, "   n        reset filename to {DEFAULT_DUMP_FILE}")?;
    writeln!(out, "   w        write marked block to named file/device")?;
    writeln!(
        out,
        "   wo       clear sector write offset for file/device write"
    )?;
    writeln!(out, "   wo<xx>   set write offset to xx sectors")?;
    writeln!(out, "   ws       write back current edited sector to disk")?;
    writeln!(out, "   commit   mirror changed metadata blocks to backup")?;
    writeln!(out, "HD24 specific features:")?;
    writeln!(out, "   fix      reverse byte ordering of 32 bit words")?;
    writeln!(out, "            for better human readability")?;
    writeln!(out, "   cs       Calc checksum of selected block")?;
    writeln!(out, "   scs      Set zero checksum of selected block")?;
    writeln!(out, "   freesec  show the next free allocation sector")?;
    writeln!(out, "   gon      enable graph mode")?;
    writeln!(out, "   goff     disable graph mode")?;
    Ok(())
}
