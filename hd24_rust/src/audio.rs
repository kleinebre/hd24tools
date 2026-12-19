use std::fmt;
use std::io::{self, Seek, Write};
use std::path::Path;

use crate::audio_writer::{AudioContainer, AudioSpec, AudioWriter};
use crate::error::SectorError;
use crate::fst::{
    DriveInfo, FileAllocationTable, ProjectInfo, SongEntry, Superblock, WordSwapSource,
};
use crate::mixer::MixerState;
use crate::pcm::{
    PcmError, convert_be_to_be_into, convert_be_to_le_into, decode_be_sample, encode_be_sample,
    sample_bytes,
};
use crate::progress::{TransferController, TransferProgress};
use crate::sector::{SECTOR_SIZE, SectorSource};
use crate::{OpenMode, open_sector_source};

#[derive(Debug)]
pub enum AudioError {
    Sector(SectorError),
    Io(io::Error),
    Pcm(PcmError),
    InvalidGeometry(&'static str),
    UnsupportedBitDepth(u8),
    TrackOutOfRange { track: u32, tracks: u32 },
    BlockOutOfRange { block: u32, blocks: u32 },
    RangeOutOfRange { start: u32, count: u32, total: u32 },
    IncompleteSong { required: u32, available: u32 },
    ProjectOutOfRange { project: usize, projects: u32 },
    SongOutOfRange { song: usize, songs: u32 },
    Cancelled,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sector(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Pcm(error) => write!(f, "{error}"),
            Self::InvalidGeometry(reason) => write!(f, "invalid song geometry: {reason}"),
            Self::UnsupportedBitDepth(bits) => {
                write!(f, "unsupported song bit depth: {bits} bits")
            }
            Self::TrackOutOfRange { track, tracks } => {
                write!(f, "track {track} is outside the song's {tracks} tracks")
            }
            Self::BlockOutOfRange { block, blocks } => {
                write!(f, "block {block} is outside the song's {blocks} blocks")
            }
            Self::RangeOutOfRange {
                start,
                count,
                total,
            } => write!(
                f,
                "sample range start {start} count {count} exceeds song length {total}"
            ),
            Self::IncompleteSong {
                required,
                available,
            } => write!(
                f,
                "song requires {required} audio blocks but only {available} are allocated"
            ),
            Self::ProjectOutOfRange { project, projects } => {
                write!(
                    f,
                    "project {project} is outside the drive's {projects} projects"
                )
            }
            Self::SongOutOfRange { song, songs } => {
                write!(f, "song {song} is outside the project's {songs} songs")
            }
            Self::Cancelled => write!(f, "transfer cancelled"),
        }
    }
}

impl std::error::Error for AudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sector(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Pcm(error) => Some(error),
            _ => None,
        }
    }
}

impl From<SectorError> for AudioError {
    fn from(value: SectorError) -> Self {
        Self::Sector(value)
    }
}

impl From<io::Error> for AudioError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<PcmError> for AudioError {
    fn from(value: PcmError) -> Self {
        Self::Pcm(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioRange {
    pub start_wample: u32,
    pub count: u32,
    pub output_bits: u16,
    pub sample_rate: u32,
}

pub type WavRange = AudioRange;

#[derive(Clone, Copy)]
pub struct TransferMonitor<'a> {
    progress: Option<&'a dyn Fn(&TransferProgress)>,
    controller: Option<&'a TransferController>,
    completed_bytes: u64,
    total_bytes: u64,
}

impl<'a> TransferMonitor<'a> {
    pub fn none() -> Self {
        Self {
            progress: None,
            controller: None,
            completed_bytes: 0,
            total_bytes: 0,
        }
    }

    pub fn new(
        completed_bytes: u64,
        total_bytes: u64,
        progress: Option<&'a dyn Fn(&TransferProgress)>,
        controller: Option<&'a TransferController>,
    ) -> Self {
        Self {
            progress,
            controller,
            completed_bytes,
            total_bytes,
        }
    }

    pub fn completed(&self) -> u64 {
        self.completed_bytes
    }

    pub fn check(&self) -> Result<(), AudioError> {
        if self
            .controller
            .is_some_and(|controller| controller.is_cancelled())
        {
            return Err(AudioError::Cancelled);
        }
        Ok(())
    }

    pub fn advance(&mut self, bytes: u64) -> Result<(), AudioError> {
        self.check()?;
        self.completed_bytes = self.completed_bytes.saturating_add(bytes);
        self.report();
        Ok(())
    }

    pub fn finish(&mut self) {
        self.completed_bytes = self.total_bytes;
        self.report();
    }

    pub fn report(&self) {
        if let Some(progress) = self.progress {
            progress(&TransferProgress {
                completed_bytes: self.completed_bytes,
                total_bytes: self.total_bytes,
            });
        }
    }
}

#[derive(Debug, Clone)]
pub struct SongAudio {
    superblock: Superblock,
    song: SongEntry,
    allocation: FileAllocationTable,
    block_sectors: Vec<u64>,
    required_blocks: u32,
    physical_channels: u32,
    logical_channels: u32,
    chanmult: u32,
    bits_per_sample: u16,
    bytes_per_sample: usize,
    block_bytes: usize,
    wamples_per_block: u32,
    logical_samples_per_block: u32,
}

/// Wamples to write into one logical track inside a single audio block.
#[derive(Debug, Clone, Copy)]
pub struct TrackWampleWrite<'a> {
    pub track: u32,
    pub start_wample: u32,
    pub samples: &'a [i32],
}

/// Reusable storage for one raw audio block while extracting several tracks.
pub struct AudioBlockCache {
    index: Option<u32>,
    data: Vec<u8>,
}

impl AudioBlockCache {
    pub fn new(audio: &SongAudio) -> Self {
        Self {
            index: None,
            data: vec![0u8; audio.block_bytes],
        }
    }

    fn ensure(
        &mut self,
        audio: &SongAudio,
        source: &mut impl SectorSource,
        index: u32,
    ) -> Result<(), AudioError> {
        if self.index == Some(index) {
            return Ok(());
        }
        self.index = None;
        audio.read_block_into(source, index, &mut self.data)?;
        self.index = Some(index);
        Ok(())
    }
}

impl SongAudio {
    pub fn new(
        superblock: Superblock,
        song: SongEntry,
        allocation: FileAllocationTable,
    ) -> Result<Self, AudioError> {
        let physical_channels = u32::from(song.physical_channels);
        if physical_channels == 0 || physical_channels > 24 {
            return Err(AudioError::InvalidGeometry(
                "physical channel count must be between 1 and 24",
            ));
        }
        if song.sample_rate == 0 {
            return Err(AudioError::InvalidGeometry("sample rate is zero"));
        }

        let logical_channels = song.logical_channels();
        if logical_channels == 0 {
            return Err(AudioError::InvalidGeometry("logical channel count is zero"));
        }
        if !physical_channels.is_multiple_of(logical_channels) {
            return Err(AudioError::InvalidGeometry(
                "physical channel count is not a multiple of logical channels",
            ));
        }
        let chanmult = physical_channels / logical_channels;
        if !matches!(chanmult, 1 | 2) {
            return Err(AudioError::InvalidGeometry(
                "channel multiplier must be one or two",
            ));
        }

        let bits_per_sample = song.bit_depth_value();
        let bits_per_sample = u16::try_from(bits_per_sample)
            .map_err(|_| AudioError::UnsupportedBitDepth(song.bit_depth))?;
        let bytes_per_sample = match bits_per_sample {
            16 => 2,
            24 => 3,
            32 => 4,
            _ => return Err(AudioError::UnsupportedBitDepth(song.bit_depth)),
        };

        let block_bytes = (superblock.audio_block_sectors as usize)
            .checked_mul(SECTOR_SIZE)
            .ok_or(AudioError::InvalidGeometry("audio block size overflows"))?;
        if block_bytes == 0 {
            return Err(AudioError::InvalidGeometry("audio block size is zero"));
        }
        let wamples_per_block = song
            .wamples_per_block(superblock.audio_block_sectors)
            .map_err(|_| AudioError::InvalidGeometry("audio block geometry is invalid"))?;
        let logical_samples_per_block =
            wamples_per_block
                .checked_mul(chanmult)
                .ok_or(AudioError::InvalidGeometry(
                    "audio block sample count overflows",
                ))?;
        let required_blocks = song
            .required_audio_blocks(song.wamples, superblock.audio_block_sectors)
            .map_err(|_| AudioError::InvalidGeometry("song length is invalid"))?;

        let block_sectors = build_block_sectors(&superblock, &allocation, required_blocks);

        Ok(Self {
            superblock,
            song,
            allocation,
            block_sectors,
            required_blocks,
            physical_channels,
            logical_channels,
            chanmult,
            bits_per_sample,
            bytes_per_sample,
            block_bytes,
            wamples_per_block,
            logical_samples_per_block,
        })
    }

    pub fn open(
        image: &Path,
        project: usize,
        song: usize,
    ) -> Result<(Self, WordSwapSource<Box<dyn SectorSource>>), AudioError> {
        Self::open_with_mode(image, project, song, OpenMode::ReadOnly)
    }

    pub fn open_for_write(
        image: &Path,
        project: usize,
        song: usize,
    ) -> Result<(Self, WordSwapSource<Box<dyn SectorSource>>), AudioError> {
        Self::open_with_mode(image, project, song, OpenMode::ReadWrite)
    }

    /// Open a song from an existing sector source, such as a forked undo stack.
    pub fn open_with_source<S: SectorSource>(
        source: S,
        project: usize,
        song: usize,
    ) -> Result<(Self, WordSwapSource<S>), AudioError> {
        let mut fst = WordSwapSource::new(source);
        let superblock = Superblock::read(&mut fst)?;
        let drive = DriveInfo::read(&mut fst)?;
        let project_count = drive.project_count.min(superblock.max_projects);
        if project == 0 || project as u32 > project_count {
            return Err(AudioError::ProjectOutOfRange {
                project,
                projects: project_count,
            });
        }

        let project_sector = drive
            .project_sectors(superblock.max_projects)
            .nth(project - 1)
            .filter(|sector| *sector != 0)
            .ok_or(AudioError::ProjectOutOfRange {
                project,
                projects: project_count,
            })?;
        let project_info = ProjectInfo::read(&mut fst, project_sector)?;
        let song_count = project_info
            .song_count
            .min(superblock.max_songs_per_project);
        if song == 0 || song as u32 > song_count {
            return Err(AudioError::SongOutOfRange {
                song,
                songs: song_count,
            });
        }

        let song_sector = project_info
            .song_sectors(superblock.max_songs_per_project)
            .nth(song - 1)
            .filter(|sector| *sector != 0)
            .ok_or(AudioError::SongOutOfRange {
                song,
                songs: song_count,
            })?;
        let song_entry = SongEntry::read(&mut fst, song_sector)?;
        let allocation = superblock.read_file_allocation(&mut fst, song_sector)?;
        let audio = Self::new(superblock, song_entry, allocation)?;
        Ok((audio, fst))
    }

    fn open_with_mode(
        image: &Path,
        project: usize,
        song: usize,
        mode: OpenMode,
    ) -> Result<(Self, WordSwapSource<Box<dyn SectorSource>>), AudioError> {
        let source = open_sector_source(image, mode)?;
        Self::open_with_source(source, project, song)
    }

    pub fn song(&self) -> &SongEntry {
        &self.song
    }

    pub fn song_mut(&mut self) -> &mut SongEntry {
        &mut self.song
    }

    pub fn superblock(&self) -> &Superblock {
        &self.superblock
    }

    pub fn allocation(&self) -> &FileAllocationTable {
        &self.allocation
    }

    pub fn physical_channels(&self) -> u32 {
        self.physical_channels
    }

    pub fn logical_channels(&self) -> u32 {
        self.logical_channels
    }

    pub fn chanmult(&self) -> u32 {
        self.chanmult
    }

    pub fn bits_per_sample(&self) -> u16 {
        self.bits_per_sample
    }

    pub fn bytes_per_sample(&self) -> usize {
        self.bytes_per_sample
    }

    pub fn block_bytes(&self) -> usize {
        self.block_bytes
    }

    pub fn wamples_per_block(&self) -> u32 {
        self.wamples_per_block
    }

    pub fn logical_samples_per_block(&self) -> u32 {
        self.logical_samples_per_block
    }

    pub fn required_blocks(&self) -> u32 {
        self.required_blocks
    }

    pub fn available_blocks(&self) -> u32 {
        self.block_sectors.len() as u32
    }

    pub fn is_complete(&self) -> bool {
        self.available_blocks() >= self.required_blocks
    }

    pub fn block_sectors(&self) -> &[u64] {
        &self.block_sectors
    }

    pub fn read_block(
        &self,
        source: &mut impl SectorSource,
        block_index: u32,
    ) -> Result<Vec<u8>, AudioError> {
        let mut buffer = Vec::new();
        self.read_block_into(source, block_index, &mut buffer)?;
        Ok(buffer)
    }

    pub fn read_block_into(
        &self,
        source: &mut impl SectorSource,
        block_index: u32,
        buffer: &mut Vec<u8>,
    ) -> Result<(), AudioError> {
        if block_index >= self.required_blocks {
            return Err(AudioError::BlockOutOfRange {
                block: block_index,
                blocks: self.required_blocks,
            });
        }
        let index = block_index as usize;
        let sector = *self
            .block_sectors
            .get(index)
            .ok_or(AudioError::IncompleteSong {
                required: self.required_blocks,
                available: self.available_blocks(),
            })?;
        if buffer.len() != self.block_bytes {
            buffer.resize(self.block_bytes, 0);
        }
        source.read_sectors(sector, buffer)?;
        Ok(())
    }

    pub fn block_track_sample<'a>(
        &self,
        block: &'a [u8],
        track: u32,
        wample: u32,
    ) -> Result<&'a [u8], AudioError> {
        self.check_track(track)?;
        if wample >= self.wamples_per_block {
            return Err(AudioError::RangeOutOfRange {
                start: wample,
                count: 1,
                total: self.wamples_per_block,
            });
        }
        let track_bytes = self.block_bytes / self.logical_channels as usize;
        let within = usize::try_from(wample)
            .ok()
            .and_then(|value| value.checked_mul(self.bytes_per_sample))
            .ok_or(AudioError::InvalidGeometry("sample offset overflows"))?;
        let start = usize::try_from(track)
            .ok()
            .and_then(|value| value.checked_mul(track_bytes))
            .and_then(|value| value.checked_add(within))
            .ok_or(AudioError::InvalidGeometry("sample offset overflows"))?;
        let end = start
            .checked_add(self.bytes_per_sample)
            .ok_or(AudioError::InvalidGeometry("sample offset overflows"))?;
        block.get(start..end).ok_or(AudioError::InvalidGeometry(
            "audio block buffer is too small",
        ))
    }

    pub fn read_track_block(
        &self,
        source: &mut impl SectorSource,
        block_index: u32,
        track: u32,
    ) -> Result<Vec<u8>, AudioError> {
        let mut cache = AudioBlockCache::new(self);
        cache.ensure(self, source, block_index)?;
        let mut output = Vec::with_capacity(self.block_bytes / self.logical_channels as usize);
        self.copy_track_wamples_from_block(
            &cache.data,
            track,
            0,
            self.wamples_per_block,
            &mut output,
        )?;
        Ok(output)
    }

    pub fn read_track_wamples(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        start_wample: u32,
        count: u32,
    ) -> Result<Vec<u8>, AudioError> {
        let mut cache = AudioBlockCache::new(self);
        let mut output = Vec::new();
        self.read_track_wamples_into(source, track, start_wample, count, &mut cache, &mut output)?;
        Ok(output)
    }

    /// Read track audio as signed samples scaled to the song's bit depth.
    pub fn read_track_samples(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        start_wample: u32,
        count: u32,
    ) -> Result<Vec<i32>, AudioError> {
        let width = sample_bytes(self.bits_per_sample())
            .ok_or(AudioError::UnsupportedBitDepth(self.bits_per_sample() as u8))?;
        let bytes = self.read_track_wamples(source, track, start_wample, count)?;
        if !bytes.len().is_multiple_of(width) {
            return Err(AudioError::InvalidGeometry("sample buffer is not aligned"));
        }
        bytes
            .chunks_exact(width)
            .map(|chunk| {
                decode_be_sample(chunk, self.bits_per_sample())
                    .ok_or(AudioError::UnsupportedBitDepth(self.bits_per_sample() as u8))
            })
            .collect()
    }

    pub fn read_track_wamples_into(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        start_wample: u32,
        count: u32,
        cache: &mut AudioBlockCache,
        output: &mut Vec<u8>,
    ) -> Result<(), AudioError> {
        self.check_track(track)?;
        if start_wample > self.song.wamples || count > self.song.wamples - start_wample {
            return Err(AudioError::RangeOutOfRange {
                start: start_wample,
                count,
                total: self.song.wamples,
            });
        }

        output.clear();
        let mut wample = start_wample;
        let mut remaining = count;
        while remaining > 0 {
            let block_index = wample / self.wamples_per_block;
            let within = wample % self.wamples_per_block;
            let take = remaining.min(self.wamples_per_block - within);
            cache.ensure(self, source, block_index)?;
            self.copy_track_wamples_from_block(&cache.data, track, within, take, output)?;
            wample += take;
            remaining -= take;
        }
        Ok(())
    }

    fn copy_track_wamples_from_block(
        &self,
        block: &[u8],
        track: u32,
        within: u32,
        take: u32,
        output: &mut Vec<u8>,
    ) -> Result<(), AudioError> {
        self.check_track(track)?;
        let track_bytes = self.block_bytes / self.logical_channels as usize;
        let track_offset = track as usize * track_bytes;
        let start = within as usize * self.chanmult as usize * self.bytes_per_sample;
        let byte_count = take as usize * self.chanmult as usize * self.bytes_per_sample;
        if start
            .checked_add(byte_count)
            .is_none_or(|end| end > track_bytes)
        {
            return Err(AudioError::InvalidGeometry(
                "sample range exceeds the track region",
            ));
        }
        let region = block.get(track_offset..track_offset + track_bytes).ok_or(
            AudioError::InvalidGeometry("audio block buffer is too small"),
        )?;
        let base = output.len();
        output.resize(base + byte_count, 0);
        if self.chanmult == 1 {
            let target =
                output
                    .get_mut(base..base + byte_count)
                    .ok_or(AudioError::InvalidGeometry(
                        "sample range exceeds the track region",
                    ))?;
            target.copy_from_slice(region.get(start..start + byte_count).ok_or(
                AudioError::InvalidGeometry("audio block buffer is too small"),
            )?);
            return Ok(());
        }

        let half = track_bytes / 2;
        for index in 0..take as usize {
            let even_start = (within as usize + index) * self.bytes_per_sample;
            let odd_start = half + even_start;
            let target = base + index * 2 * self.bytes_per_sample;
            let width = self.bytes_per_sample;
            let even =
                region
                    .get(even_start..even_start + width)
                    .ok_or(AudioError::InvalidGeometry(
                        "audio block buffer is too small",
                    ))?;
            let odd =
                region
                    .get(odd_start..odd_start + width)
                    .ok_or(AudioError::InvalidGeometry(
                        "audio block buffer is too small",
                    ))?;
            output
                .get_mut(target..target + width)
                .ok_or(AudioError::InvalidGeometry(
                    "sample range exceeds the track region",
                ))?
                .copy_from_slice(even);
            output
                .get_mut(target + width..target + 2 * width)
                .ok_or(AudioError::InvalidGeometry(
                    "sample range exceeds the track region",
                ))?
                .copy_from_slice(odd);
        }
        Ok(())
    }

    /// Write raw 24-bit sample values into one logical track.
    ///
    /// Each value is already scaled to the song's bit depth. At high sample
    /// rates each pair of values forms one wample, split across the two halves
    /// of the track's block region. Only the selected track is changed.
    pub fn write_track_wamples(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        start_wample: u32,
        samples: &[i32],
    ) -> Result<(), AudioError> {
        self.check_track(track)?;
        if !samples.len().is_multiple_of(self.chanmult as usize) {
            return Err(AudioError::InvalidGeometry(
                "sample count is not wample aligned",
            ));
        }
        let count = u32::try_from(samples.len() / self.chanmult as usize)
            .map_err(|_| AudioError::InvalidGeometry("sample count overflows"))?;
        if start_wample > self.song.wamples || count > self.song.wamples - start_wample {
            return Err(AudioError::RangeOutOfRange {
                start: start_wample,
                count,
                total: self.song.wamples,
            });
        }

        let mut done = 0;
        while done < count {
            let wample = start_wample + done;
            let block_index = wample / self.wamples_per_block;
            let within = wample % self.wamples_per_block;
            let take = (count - done).min(self.wamples_per_block - within);
            let mut block = self.read_block(source, block_index)?;
            let start = done as usize * self.chanmult as usize;
            let end = (done + take) as usize * self.chanmult as usize;
            let chunk = samples
                .get(start..end)
                .ok_or(AudioError::InvalidGeometry("sample chunk is truncated"))?;
            self.write_samples_to_block(&mut block, track, within, chunk)?;
            let sector = *self.block_sectors.get(block_index as usize).ok_or(
                AudioError::IncompleteSong {
                    required: self.required_blocks,
                    available: self.available_blocks(),
                },
            )?;
            source.write_sectors(sector, &block)?;
            done += take;
        }
        Ok(())
    }

    pub fn write_block_wamples(
        &self,
        source: &mut impl SectorSource,
        block_index: u32,
        writes: &[TrackWampleWrite<'_>],
    ) -> Result<(), AudioError> {
        if writes.is_empty() {
            return Ok(());
        }
        let mut block = self.read_block(source, block_index)?;
        let chanmult = self.chanmult as usize;
        for write in writes {
            self.check_track(write.track)?;
            if !write.samples.len().is_multiple_of(chanmult) {
                return Err(AudioError::InvalidGeometry(
                    "sample count is not wample aligned",
                ));
            }
            let count = u32::try_from(write.samples.len() / chanmult)
                .map_err(|_| AudioError::InvalidGeometry("sample count overflows"))?;
            if count == 0 {
                continue;
            }
            let end_wample = write
                .start_wample
                .checked_add(count)
                .ok_or(AudioError::InvalidGeometry("sample count overflows"))?;
            if write.start_wample > self.song.wamples || end_wample > self.song.wamples {
                return Err(AudioError::RangeOutOfRange {
                    start: write.start_wample,
                    count,
                    total: self.song.wamples,
                });
            }
            let within_block = write.start_wample % self.wamples_per_block;
            if count > self.wamples_per_block - within_block {
                return Err(AudioError::InvalidGeometry(
                    "track wamples cross an audio block",
                ));
            }
            self.write_samples_to_block(&mut block, write.track, within_block, write.samples)?;
        }
        let sector =
            *self
                .block_sectors
                .get(block_index as usize)
                .ok_or(AudioError::IncompleteSong {
                    required: self.required_blocks,
                    available: self.available_blocks(),
                })?;
        source.write_sectors(sector, &block)?;
        Ok(())
    }

    pub fn silence_track_wamples(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        start_wample: u32,
        count: u32,
    ) -> Result<(), AudioError> {
        self.check_track(track)?;
        if start_wample > self.song.wamples || count > self.song.wamples - start_wample {
            return Err(AudioError::RangeOutOfRange {
                start: start_wample,
                count,
                total: self.song.wamples,
            });
        }

        let mut done = 0;
        while done < count {
            let wample = start_wample + done;
            let block_index = wample / self.wamples_per_block;
            let within = wample % self.wamples_per_block;
            let take = (count - done).min(self.wamples_per_block - within);
            let mut block = self.read_block(source, block_index)?;
            self.zero_samples_in_block(&mut block, track, within, take)?;
            let sector = *self.block_sectors.get(block_index as usize).ok_or(
                AudioError::IncompleteSong {
                    required: self.required_blocks,
                    available: self.available_blocks(),
                },
            )?;
            source.write_sectors(sector, &block)?;
            done += take;
        }
        Ok(())
    }

    pub fn write_track_wav<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        output_bits: u16,
        writer: W,
    ) -> Result<W, AudioError> {
        let range = WavRange {
            start_wample: 0,
            count: self.song.wamples,
            output_bits,
            sample_rate: self.song.sample_rate,
        };
        self.write_track_wav_range(source, track, range, writer)
    }

    /// Write one track to a mono WAV file between two wample offsets.
    ///
    /// `start_wample` is inclusive and `count` is the number of wamples to
    /// export. At high sample rates each wample contains two interleaved
    /// samples, so the resulting file has `count * chanmult` samples. The
    /// `sample_rate` argument is stamped into the WAV header; pass
    /// [`Self::song`]'s rate to keep the recording's original rate.
    pub fn write_track_wav_range<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        range: WavRange,
        writer: W,
    ) -> Result<W, AudioError> {
        self.write_track_audio_range(
            source,
            track,
            range,
            AudioContainer::Wav,
            writer,
            &mut TransferMonitor::none(),
        )
    }

    pub fn write_track_audio_range<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        range: AudioRange,
        container: AudioContainer,
        writer: W,
        monitor: &mut TransferMonitor<'_>,
    ) -> Result<W, AudioError> {
        self.check_track(track)?;
        let spec = AudioSpec::pcm(container, 1, range.sample_rate, range.output_bits);
        self.validate_audio_spec(spec)?;
        self.validate_audio_range(range)?;
        let mut output = AudioWriter::new(spec, writer)?;
        self.write_track_samples(source, track, range, container, &mut output, monitor)?;
        Ok(output.finish()?)
    }

    pub fn write_interleaved_audio_range<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        tracks: &[u32],
        range: AudioRange,
        container: AudioContainer,
        writer: W,
        monitor: &mut TransferMonitor<'_>,
    ) -> Result<W, AudioError> {
        if tracks.is_empty() {
            return Err(AudioError::InvalidGeometry("no tracks in output group"));
        }
        let channels = u16::try_from(tracks.len())
            .map_err(|_| AudioError::InvalidGeometry("too many tracks in output group"))?;
        let spec = AudioSpec::pcm(container, channels, range.sample_rate, range.output_bits);
        self.validate_audio_spec(spec)?;
        self.validate_audio_range(range)?;
        for &track in tracks {
            self.check_track(track)?;
        }
        let mut output = AudioWriter::new(spec, writer)?;
        self.write_interleaved_samples(source, tracks, range, container, &mut output, monitor)?;
        Ok(output.finish()?)
    }

    /// Write a stereo master mixdown WAV using default bypass mixer behavior.
    pub fn write_mixdown_wav_range<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        range: WavRange,
        writer: W,
        monitor: &mut TransferMonitor<'_>,
    ) -> Result<W, AudioError> {
        let mixer = MixerState::new(
            self.logical_channels as usize,
            self.song.effective_sample_rate(),
        );
        self.write_mixdown_wav_range_with_mixer(source, range, writer, monitor, &mixer)
    }

    /// Write a stereo master mixdown WAV with mixer DSP (EQ, fader, pan, mute/solo).
    pub fn write_mixdown_wav_range_with_mixer<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        range: WavRange,
        writer: W,
        monitor: &mut TransferMonitor<'_>,
        mixer: &MixerState,
    ) -> Result<W, AudioError> {
        self.validate_audio_range(range)?;
        let WavRange {
            start_wample,
            count,
            sample_rate,
            ..
        } = range;
        let scale = 2f32.powi(i32::from(self.bits_per_sample) - 1);
        let spec = AudioSpec::float(AudioContainer::Wav, 2, sample_rate);
        let mut wav = AudioWriter::new(spec, writer)?;
        let mut mixer = mixer.clone();
        mixer.sample_rate = self.song.effective_sample_rate();
        let mut cache = AudioBlockCache::new(self);
        let mut track_chunks = vec![Vec::new(); self.logical_channels as usize];
        let mut mixed = Vec::new();
        let mut frame_samples = Vec::with_capacity(track_chunks.len());
        let mut done = 0;
        while done < count {
            monitor.check()?;
            let take = (count - done).min(self.wamples_per_block);
            let sample_count = usize::try_from(take)
                .map_err(|_| AudioError::InvalidGeometry("mixdown sample count overflows"))?
                .checked_mul(self.chanmult as usize)
                .ok_or(AudioError::InvalidGeometry(
                    "mixdown sample count overflows",
                ))?;
            mixed.resize(sample_count * 2, 0.0);
            for (track, chunk) in track_chunks.iter_mut().enumerate() {
                self.read_track_wamples_into(
                    source,
                    track as u32,
                    start_wample + done,
                    take,
                    &mut cache,
                    chunk,
                )?;
            }
            for index in 0..sample_count {
                frame_samples.clear();
                for chunk in &track_chunks {
                    let offset = index * self.bytes_per_sample;
                    let bytes = chunk
                        .get(offset..offset + self.bytes_per_sample)
                        .ok_or(AudioError::InvalidGeometry("track chunk is truncated"))?;
                    let sample = decode_be_sample(bytes, self.bits_per_sample)
                        .ok_or(AudioError::UnsupportedBitDepth(self.song.bit_depth))?;
                    frame_samples.push(sample as f32 / scale);
                }
                let (left, right) = mixer.mix_frame(&frame_samples);
                let frame = index * 2;
                mixed[frame] = left;
                mixed[frame + 1] = right;
            }
            wav.write_f32_frames(&mixed)?;
            let bytes = u64::try_from(sample_count)
                .unwrap_or(u64::MAX)
                .saturating_mul(8);
            monitor.advance(bytes)?;
            done += take;
        }
        Ok(wav.finish()?)
    }

    fn write_track_samples<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        track: u32,
        range: AudioRange,
        container: AudioContainer,
        output: &mut AudioWriter<W>,
        monitor: &mut TransferMonitor<'_>,
    ) -> Result<(), AudioError> {
        let mut cache = AudioBlockCache::new(self);
        let mut chunk = Vec::new();
        let mut pcm = Vec::new();
        let mut done = 0;
        while done < range.count {
            monitor.check()?;
            let take = (range.count - done).min(self.wamples_per_block);
            self.read_track_wamples_into(
                source,
                track,
                range.start_wample + done,
                take,
                &mut cache,
                &mut chunk,
            )?;
            self.convert_chunk_into(&chunk, range.output_bits, container, &mut pcm)?;
            output.write_pcm(&pcm)?;
            let bytes = u64::from(take)
                .saturating_mul(u64::from(self.chanmult))
                .saturating_mul(u64::from(range.output_bits) / 8);
            monitor.advance(bytes)?;
            done += take;
        }
        Ok(())
    }

    fn write_interleaved_samples<W: Write + Seek>(
        &self,
        source: &mut impl SectorSource,
        tracks: &[u32],
        range: AudioRange,
        container: AudioContainer,
        output: &mut AudioWriter<W>,
        monitor: &mut TransferMonitor<'_>,
    ) -> Result<(), AudioError> {
        let width = sample_bytes(range.output_bits)
            .ok_or(AudioError::UnsupportedBitDepth(range.output_bits as u8))?;
        let mut cache = AudioBlockCache::new(self);
        let mut chunk = Vec::new();
        let mut pcm_tracks = vec![Vec::new(); tracks.len()];
        let mut interleaved = Vec::new();
        let mut done = 0;
        while done < range.count {
            monitor.check()?;
            let take = (range.count - done).min(self.wamples_per_block);
            let sample_count = usize::try_from(take)
                .map_err(|_| AudioError::InvalidGeometry("interleaved sample count overflows"))?
                .checked_mul(self.chanmult as usize)
                .ok_or(AudioError::InvalidGeometry(
                    "interleaved sample count overflows",
                ))?;
            for (index, &track) in tracks.iter().enumerate() {
                self.read_track_wamples_into(
                    source,
                    track,
                    range.start_wample + done,
                    take,
                    &mut cache,
                    &mut chunk,
                )?;
                let pcm = &mut pcm_tracks[index];
                self.convert_chunk_into(&chunk, range.output_bits, container, pcm)?;
            }
            let byte_count = sample_count
                .checked_mul(tracks.len())
                .and_then(|count| count.checked_mul(width))
                .ok_or(AudioError::InvalidGeometry(
                    "interleaved buffer size overflows",
                ))?;
            interleaved.resize(byte_count, 0);
            for sample in 0..sample_count {
                let offset = sample * width;
                for (track, pcm) in pcm_tracks.iter().enumerate() {
                    let bytes = pcm
                        .get(offset..offset + width)
                        .ok_or(AudioError::InvalidGeometry("track chunk is truncated"))?;
                    let target = (sample * tracks.len() + track) * width;
                    let slot = interleaved.get_mut(target..target + width).ok_or(
                        AudioError::InvalidGeometry("interleaved buffer is truncated"),
                    )?;
                    slot.copy_from_slice(bytes);
                }
            }
            output.write_pcm(&interleaved)?;
            let bytes = u64::try_from(sample_count)
                .unwrap_or(u64::MAX)
                .saturating_mul(u64::try_from(tracks.len()).unwrap_or(u64::MAX))
                .saturating_mul(u64::try_from(width).unwrap_or(u64::MAX));
            monitor.advance(bytes)?;
            done += take;
        }
        Ok(())
    }

    fn convert_chunk_into(
        &self,
        chunk: &[u8],
        output_bits: u16,
        container: AudioContainer,
        output: &mut Vec<u8>,
    ) -> Result<(), AudioError> {
        match container {
            AudioContainer::Wav => Ok(convert_be_to_le_into(
                chunk,
                self.bits_per_sample,
                output_bits,
                output,
            )?),
            AudioContainer::Aiff => Ok(convert_be_to_be_into(
                chunk,
                self.bits_per_sample,
                output_bits,
                output,
            )?),
        }
    }

    fn validate_audio_spec(&self, spec: AudioSpec) -> Result<(), AudioError> {
        if sample_bytes(spec.bits).is_none() {
            return Err(AudioError::UnsupportedBitDepth(spec.bits as u8));
        }
        if spec.container == AudioContainer::Aiff && spec.bits != 24 {
            return Err(AudioError::UnsupportedBitDepth(spec.bits as u8));
        }
        Ok(())
    }

    fn validate_audio_range(&self, range: AudioRange) -> Result<(), AudioError> {
        let WavRange {
            start_wample,
            count,
            output_bits: _,
            sample_rate,
        } = range;
        if sample_rate == 0 {
            return Err(AudioError::InvalidGeometry(
                "output sample rate must be greater than zero",
            ));
        }
        if start_wample > self.song.wamples || count > self.song.wamples - start_wample {
            return Err(AudioError::RangeOutOfRange {
                start: start_wample,
                count,
                total: self.song.wamples,
            });
        }
        if !self.is_complete() {
            return Err(AudioError::IncompleteSong {
                required: self.required_blocks,
                available: self.available_blocks(),
            });
        }
        Ok(())
    }

    fn check_track(&self, track: u32) -> Result<(), AudioError> {
        if track >= self.logical_channels {
            return Err(AudioError::TrackOutOfRange {
                track,
                tracks: self.logical_channels,
            });
        }
        Ok(())
    }

    fn write_samples_to_block(
        &self,
        block: &mut [u8],
        track: u32,
        start_wample: u32,
        samples: &[i32],
    ) -> Result<(), AudioError> {
        let track_bytes = self.block_bytes / self.logical_channels as usize;
        let track_offset = track as usize * track_bytes;
        let width = self.bytes_per_sample;
        let within = start_wample as usize * width;
        let mut cursor = 0;

        for wample in 0..samples.len() / self.chanmult as usize {
            let first = samples
                .get(cursor)
                .ok_or(AudioError::InvalidGeometry("sample chunk is truncated"))?;
            let target = track_offset + within + wample * width;
            self.write_sample(block, target, *first)?;
            cursor += 1;
            if self.chanmult == 2 {
                let second = samples
                    .get(cursor)
                    .ok_or(AudioError::InvalidGeometry("sample chunk is truncated"))?;
                let half = track_bytes / 2;
                let target = track_offset + half + within + wample * width;
                self.write_sample(block, target, *second)?;
                cursor += 1;
            }
        }
        Ok(())
    }

    fn zero_samples_in_block(
        &self,
        block: &mut [u8],
        track: u32,
        start_wample: u32,
        count: u32,
    ) -> Result<(), AudioError> {
        let track_bytes = self.block_bytes / self.logical_channels as usize;
        let track_offset = track as usize * track_bytes;
        let width = self.bytes_per_sample;
        let within = (start_wample as usize)
            .checked_mul(width)
            .ok_or(AudioError::InvalidGeometry("silence offset overflows"))?;
        let span = (count as usize)
            .checked_mul(width)
            .ok_or(AudioError::InvalidGeometry("silence length overflows"))?;
        let first = track_offset
            .checked_add(within)
            .ok_or(AudioError::InvalidGeometry("silence offset overflows"))?;
        zero_range(block, first, span)?;
        if self.chanmult == 2 {
            let half = track_bytes / 2;
            let second = track_offset
                .checked_add(half)
                .and_then(|value| value.checked_add(within))
                .ok_or(AudioError::InvalidGeometry("silence offset overflows"))?;
            zero_range(block, second, span)?;
        }
        Ok(())
    }

    fn write_sample(&self, block: &mut [u8], offset: usize, value: i32) -> Result<(), AudioError> {
        let width = self.bytes_per_sample;
        let target = block
            .get_mut(offset..offset + width)
            .ok_or(AudioError::InvalidGeometry("track chunk is truncated"))?;
        if !encode_be_sample(value, self.bits_per_sample, target) {
            return Err(AudioError::UnsupportedBitDepth(self.song.bit_depth));
        }
        Ok(())
    }
}

fn zero_range(block: &mut [u8], offset: usize, len: usize) -> Result<(), AudioError> {
    let end = offset
        .checked_add(len)
        .ok_or(AudioError::InvalidGeometry("silence range overflows"))?;
    let range = block
        .get_mut(offset..end)
        .ok_or(AudioError::InvalidGeometry("track chunk is truncated"))?;
    range.fill(0);
    Ok(())
}

fn build_block_sectors(
    superblock: &Superblock,
    allocation: &FileAllocationTable,
    required_blocks: u32,
) -> Vec<u64> {
    let mut sectors = Vec::new();
    if required_blocks == 0 {
        return sectors;
    }
    let block_sectors = u64::from(superblock.audio_block_sectors);
    for entry in allocation.entries() {
        for index in 0..entry.audio_blocks {
            if sectors.len() >= required_blocks as usize {
                return sectors;
            }
            let sector = u64::from(entry.start_sector) + u64::from(index) * block_sectors;
            sectors.push(sector);
        }
    }
    sectors
}

#[cfg(test)]
#[path = "audio/tests.rs"]
mod tests;
