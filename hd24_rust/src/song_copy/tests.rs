use std::path::{Path, PathBuf};

use crate::audio::SongAudio;
use crate::format::{
    AUDIO_BLOCK_SECTORS, FormatParams, MIN_TOTAL_SECTORS, create_smart_hd24_image,
    finalize_metadata_block,
};
use crate::fst::{
    DriveInfo, ProjectInfo, SONG_INFO_BYTES, SONG_LENGTH_OFFSET, Superblock, WordSwapSource,
};
use crate::mutation::{create_song, set_song_length};
use crate::sector::SectorSource;
use crate::{OpenMode, open_sector_source};

use super::{SongCopyError, SongCopyRequest, copy_song};

fn request<'a>(source: &'a Path, target: &'a Path) -> SongCopyRequest<'a> {
    SongCopyRequest {
        source_image: source,
        source_project: 1,
        source_song: 1,
        target_image: target,
        target_project: 1,
        target_song: 1,
    }
}

struct TempPath(PathBuf);

impl TempPath {
    fn new(label: &str) -> Self {
        let unique = format!(
            "hd24_song_copy_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        );
        Self(std::env::temp_dir().join(unique))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        crate::tests::support::remove_image_files(&self.0);
    }
}

fn create_image(path: &Path) {
    let total_sectors = MIN_TOTAL_SECTORS + AUDIO_BLOCK_SECTORS * 4;
    create_smart_hd24_image(path, &FormatParams::new(total_sectors), false).unwrap();
}

fn expected_block(index: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|offset| offset.wrapping_add(index.wrapping_mul(37)) as u8)
        .collect()
}

fn write_source_blocks(path: &Path, blocks: u32) -> usize {
    let (audio, mut fst) = SongAudio::open_for_write(path, 1, 1).unwrap();
    let block_bytes = audio.block_bytes();
    for index in 0..blocks as usize {
        let sector = audio.block_sectors()[index];
        fst.inner_mut()
            .write_sectors(sector, &expected_block(index, block_bytes))
            .unwrap();
    }
    fst.inner_mut().sync().unwrap();
    block_bytes
}

fn force_song_wamples(path: &Path, song_index: usize, wamples: u32) {
    let source = open_sector_source(path, OpenMode::ReadWrite).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    let drive = DriveInfo::read(&mut fst).unwrap();
    let project_sector = drive
        .project_sectors(superblock.max_projects)
        .next()
        .unwrap();
    let project = ProjectInfo::read(&mut fst, project_sector).unwrap();
    let song_sector = project
        .song_sectors(superblock.max_songs_per_project)
        .nth(song_index - 1)
        .unwrap();
    let mut buffer = [0u8; SONG_INFO_BYTES];
    fst.read_sectors(song_sector as u64, &mut buffer).unwrap();
    buffer[SONG_LENGTH_OFFSET..SONG_LENGTH_OFFSET + 4].copy_from_slice(&wamples.to_be_bytes());
    finalize_metadata_block(&mut buffer, song_sector).unwrap();
    fst.write_sectors(song_sector as u64, &buffer).unwrap();
    fst.sync().unwrap();
}

#[test]
fn copy_song_rewrites_target_blocks_verbatim() {
    let source = TempPath::new("verbatim_source");
    let target = TempPath::new("verbatim_target");
    create_image(source.path());
    create_image(target.path());
    create_song(source.path(), 1, "Source", 48_000, 24).unwrap();
    create_song(target.path(), 1, "Target", 48_000, 24).unwrap();

    let (audio, _) = SongAudio::open(source.path(), 1, 1).unwrap();
    let wamples_per_block = audio.wamples_per_block();
    let source_wamples = wamples_per_block * 2;
    set_song_length(source.path(), 1, 1, source_wamples, true).unwrap();
    set_song_length(target.path(), 1, 1, wamples_per_block, true).unwrap();

    let block_bytes = write_source_blocks(source.path(), 2);

    let report = copy_song(request(source.path(), target.path()), None, None).unwrap();
    assert_eq!(report.blocks, 2);
    assert_eq!(report.bytes, (block_bytes * 2) as u64);

    let (target_audio, mut target_fst) = SongAudio::open(target.path(), 1, 1).unwrap();
    assert_eq!(target_audio.required_blocks(), 2);
    assert_eq!(target_audio.song().wamples, source_wamples);
    for index in 0..2 {
        let mut buffer = vec![0u8; block_bytes];
        target_fst
            .inner_mut()
            .read_sectors(target_audio.block_sectors()[index], &mut buffer)
            .unwrap();
        assert_eq!(buffer, expected_block(index, block_bytes));
    }
}

#[test]
fn copy_song_rejects_incompatible_geometry_before_reset() {
    let source = TempPath::new("geometry_source");
    let target = TempPath::new("geometry_target");
    create_image(source.path());
    create_image(target.path());
    create_song(source.path(), 1, "Source", 48_000, 24).unwrap();
    create_song(target.path(), 1, "Target", 48_000, 12).unwrap();

    let (audio, _) = SongAudio::open(source.path(), 1, 1).unwrap();
    let wamples_per_block = audio.wamples_per_block();
    set_song_length(source.path(), 1, 1, wamples_per_block, true).unwrap();
    set_song_length(target.path(), 1, 1, 5, true).unwrap();

    let result = copy_song(request(source.path(), target.path()), None, None);
    assert!(matches!(result, Err(SongCopyError::IncompatibleGeometry)));

    let (target_audio, _) = SongAudio::open(target.path(), 1, 1).unwrap();
    assert_eq!(target_audio.song().wamples, 5);
}

#[test]
fn copy_song_rejects_the_same_drive() {
    let image = TempPath::new("same_drive");
    create_image(image.path());
    create_song(image.path(), 1, "Song", 48_000, 24).unwrap();

    let result = copy_song(request(image.path(), image.path()), None, None);
    assert!(matches!(result, Err(SongCopyError::SourceIsTarget)));
}

#[test]
fn copy_song_rejects_incomplete_source() {
    let source = TempPath::new("incomplete_source");
    let target = TempPath::new("incomplete_target");
    create_image(source.path());
    create_image(target.path());
    create_song(source.path(), 1, "Source", 48_000, 24).unwrap();
    create_song(target.path(), 1, "Target", 48_000, 24).unwrap();

    let (audio, _) = SongAudio::open(source.path(), 1, 1).unwrap();
    let wamples_per_block = audio.wamples_per_block();
    set_song_length(source.path(), 1, 1, wamples_per_block, true).unwrap();
    force_song_wamples(source.path(), 1, wamples_per_block * 2);

    let result = copy_song(request(source.path(), target.path()), None, None);
    assert!(matches!(
        result,
        Err(SongCopyError::SourceIncomplete {
            required: 2,
            available: 1
        })
    ));
}

#[test]
fn copy_song_honours_cancellation_before_reset() {
    let source = TempPath::new("cancel_source");
    let target = TempPath::new("cancel_target");
    create_image(source.path());
    create_image(target.path());
    create_song(source.path(), 1, "Source", 48_000, 24).unwrap();
    create_song(target.path(), 1, "Target", 48_000, 24).unwrap();

    let (audio, _) = SongAudio::open(source.path(), 1, 1).unwrap();
    let wamples_per_block = audio.wamples_per_block();
    set_song_length(source.path(), 1, 1, wamples_per_block, true).unwrap();
    set_song_length(target.path(), 1, 1, 5, true).unwrap();

    let controller = crate::progress::TransferController::new();
    controller.cancel();
    let result = copy_song(
        request(source.path(), target.path()),
        None,
        Some(&controller),
    );
    assert!(matches!(result, Err(SongCopyError::Cancelled)));

    let (target_audio, _) = SongAudio::open(target.path(), 1, 1).unwrap();
    assert_eq!(target_audio.song().wamples, 5);
}
