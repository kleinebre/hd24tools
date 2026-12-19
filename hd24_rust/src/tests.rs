pub(crate) mod support;

use std::fs::File;
#[cfg(unix)]
use std::io::{Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::format::{
    AUDIO_BLOCK_SECTORS, FIRST_PROJECT_SECTOR, FormatParams, MIN_LAST_SECTOR, MIN_TOTAL_SECTORS,
    create_smart_hd24_image, format_hd24, geometry_for,
};
use crate::fst::{
    BitTable, DriveInfo, DriveUsageTable, FileAllocationEntry, FileAllocationTable,
    LOCATE_LOOP_END, LOCATE_PUNCH_IN, LOCATE_PUNCH_OUT, LOCATE_SONG_START, LocatePoint,
    ProjectInfo, SONG_INFO_BYTES, SUPERBLOCK_MAGIC, SUPERBLOCK_SIGNATURE, SongEntry,
    SongEntryUsageTable, Superblock, WordSwapSource, swap_words_in_place, track_slip_limit,
};
use crate::raw::RawSectorSource;
use crate::sector::{SECTOR_SIZE, SectorSource, buffer_sector_count, check_range};
use crate::smart::{SmartHeader, SmartSectorSource};
use crate::{
    OpenMode, SectorError, is_smart_image, open_sector_source, open_sector_source_plain,
    should_retry_read_only,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_{}_{}_{}.h24",
            std::process::id(),
            tag,
            id
        ));
        support::remove_image_files(&path);
        Self(path)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        support::remove_image_files(&self.0);
    }
}

#[cfg(target_os = "linux")]
struct TempDir(PathBuf);

#[cfg(target_os = "linux")]
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hd24_rust_dir_{}_{}_{}",
            std::process::id(),
            tag,
            id
        ));
        Self(path)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

#[cfg(target_os = "linux")]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn create_raw(path: &PathBuf, sectors: u64) {
    let file = File::create(path).unwrap();
    file.set_len(sectors * SECTOR_SIZE as u64).unwrap();
}

fn test_pattern(length: usize, seed: u8) -> Vec<u8> {
    (0..length)
        .map(|index| seed.wrapping_add((index % 251) as u8))
        .collect()
}

#[test]
fn raw_round_trip_single_and_multiple_sectors() {
    let temp = TempPath::new("raw_round_trip");
    create_raw(temp.path(), 16);

    let mut source = RawSectorSource::open_read_write(temp.path()).unwrap();
    assert_eq!(source.sector_count(), 16);
    assert!(source.is_writable());
    assert_eq!(source.description(), "raw");

    let single = test_pattern(SECTOR_SIZE, 0x10);
    source.write_sectors(3, &single).unwrap();

    let mut read_single = [0u8; SECTOR_SIZE];
    source.read_sector(3, &mut read_single).unwrap();
    assert_eq!(read_single.as_slice(), single.as_slice());

    let multiple = test_pattern(5 * SECTOR_SIZE, 0x80);
    source.write_sectors(7, &multiple).unwrap();

    let mut read_multiple = vec![0u8; 5 * SECTOR_SIZE];
    source.read_sectors(7, &mut read_multiple).unwrap();
    assert_eq!(read_multiple, multiple);
}

#[test]
fn raw_rejects_unaligned_and_out_of_range_access() {
    let temp = TempPath::new("raw_bounds");
    create_raw(temp.path(), 4);
    let mut source = RawSectorSource::open_read_only(temp.path()).unwrap();

    let mut unaligned = [0u8; 100];
    assert!(matches!(
        source.read_sectors(0, &mut unaligned),
        Err(SectorError::BufferNotSectorAligned { length: 100 })
    ));

    let mut buffer = [0u8; SECTOR_SIZE];
    assert!(matches!(
        source.read_sector(4, &mut buffer),
        Err(SectorError::OutOfRange { .. })
    ));
    assert!(matches!(
        source.read_sectors(3, &mut [0u8; 2 * SECTOR_SIZE]),
        Err(SectorError::OutOfRange { .. })
    ));
}

#[test]
fn raw_read_only_rejects_writes() {
    let temp = TempPath::new("raw_read_only");
    create_raw(temp.path(), 2);
    let mut source = RawSectorSource::open_read_only(temp.path()).unwrap();
    assert!(!source.is_writable());
    assert!(matches!(
        source.write_sector(0, &[0u8; SECTOR_SIZE]),
        Err(SectorError::ReadOnly)
    ));
}

#[cfg(unix)]
#[test]
fn character_devices_are_rejected() {
    assert!(matches!(
        RawSectorSource::open_read_only("/dev/null"),
        Err(SectorError::Unsupported(_))
    ));
}

#[cfg(unix)]
#[test]
fn character_device_paths_are_identified_before_opening() {
    assert!(crate::is_character_device(std::path::Path::new(
        "/dev/null"
    )));
    assert!(!crate::is_character_device(std::path::Path::new(
        "/nonexistent-hd24-test"
    )));
}

#[cfg(unix)]
#[test]
fn open_sector_source_rejects_character_devices_in_both_modes() {
    for mode in [OpenMode::ReadOnly, OpenMode::ReadWrite] {
        assert!(matches!(
            open_sector_source("/dev/null", mode),
            Err(SectorError::Unsupported("character device"))
        ));
        assert!(matches!(
            open_sector_source_plain("/dev/null", mode),
            Err(SectorError::Unsupported("character device"))
        ));
    }
}

#[cfg(unix)]
#[test]
fn seek_file_size_restores_the_original_position() {
    let temp = TempPath::new("seek_file_size");
    create_raw(temp.path(), 9);
    let mut file = File::open(temp.path()).unwrap();
    file.seek(SeekFrom::Start(SECTOR_SIZE as u64)).unwrap();

    let size = crate::raw::seek_file_size(&mut file).unwrap();

    assert_eq!(size, 9 * SECTOR_SIZE as u64);
    assert_eq!(file.stream_position().unwrap(), SECTOR_SIZE as u64);
}

#[test]
fn read_write_open_retries_only_open_failures() {
    let denied = SectorError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "denied",
    ));
    assert!(should_retry_read_only(OpenMode::ReadWrite, &denied));
    assert!(should_retry_read_only(
        OpenMode::ReadWrite,
        &SectorError::ReadOnlyDevice
    ));
    assert!(!should_retry_read_only(
        OpenMode::ReadOnly,
        &SectorError::ReadOnlyDevice
    ));
    assert!(!should_retry_read_only(
        OpenMode::ReadWrite,
        &SectorError::InvalidSmartImage("bad")
    ));
}

#[test]
fn smart_header_round_trips() {
    let header = SmartHeader {
        uuid: [0x5a; 16],
        cluster_sectors: 4096,
        last_sector: 9999,
        data_start: 8193,
    };
    let serialized = header.serialize();
    assert_eq!(SmartHeader::parse(&serialized).unwrap(), header);
    assert_eq!(header.cluster_count(), 3);
}

#[test]
fn smart_header_rejects_invalid_data() {
    assert!(matches!(
        SmartHeader::parse(&[0u8; SECTOR_SIZE]),
        Err(SectorError::InvalidSmartImage(_))
    ));

    let mut zero_cluster = SmartHeader {
        uuid: [0; 16],
        cluster_sectors: 0,
        last_sector: 10,
        data_start: 2,
    }
    .serialize();
    zero_cluster[0..8].copy_from_slice(b"SMARTIMG");
    assert!(matches!(
        SmartHeader::parse(&zero_cluster),
        Err(SectorError::InvalidSmartImage(_))
    ));
}

#[test]
fn smart_new_image_reads_as_zeroes() {
    let temp = TempPath::new("smart_zeroes");
    let mut source = SmartSectorSource::create(temp.path(), 10_000).unwrap();
    assert_eq!(source.sector_count(), 10_000);
    assert_eq!(source.description(), "smart");
    assert!(source.is_writable());

    let mut buffer = vec![0xAAu8; 4 * SECTOR_SIZE];
    source.read_sectors(0, &mut buffer).unwrap();
    assert!(buffer.iter().all(|&byte| byte == 0));
}

#[test]
fn smart_write_round_trips_across_cluster_boundary() {
    let temp = TempPath::new("smart_boundary");
    let mut source = SmartSectorSource::create(temp.path(), 10_000).unwrap();
    let cluster_sectors = source.header().cluster_sectors as u64;

    let start = cluster_sectors - 1;
    let data = test_pattern(3 * SECTOR_SIZE, 0x20);
    source.write_sectors(start, &data).unwrap();

    let mut read_back = vec![0u8; 3 * SECTOR_SIZE];
    source.read_sectors(start, &mut read_back).unwrap();
    assert_eq!(read_back, data);

    let mut untouched = [0xFFu8; SECTOR_SIZE];
    source.read_sector(start + 3, &mut untouched).unwrap();
    assert!(untouched.iter().all(|&byte| byte == 0));
}

#[test]
fn smart_image_persists_across_reopen() {
    let temp = TempPath::new("smart_persist");
    let data = test_pattern(2 * SECTOR_SIZE, 0x44);
    {
        let mut source = SmartSectorSource::create(temp.path(), 20_000).unwrap();
        source.write_sectors(1234, &data).unwrap();
    }

    let mut source = SmartSectorSource::open_read_only(temp.path()).unwrap();
    let mut read_back = vec![0u8; 2 * SECTOR_SIZE];
    source.read_sectors(1234, &mut read_back).unwrap();
    assert_eq!(read_back, data);
}

#[test]
fn smart_image_reopens_read_write_and_persists() {
    let temp = TempPath::new("smart_reopen_rw");
    let cluster_sectors = {
        let source = SmartSectorSource::create(temp.path(), 20_000).unwrap();
        source.header().cluster_sectors as u64
    };
    let start = cluster_sectors + 17;
    let data = test_pattern(2 * SECTOR_SIZE, 0x5a);
    {
        let mut source = SmartSectorSource::open_read_write(temp.path()).unwrap();
        assert!(source.is_writable());
        source.write_sectors(start, &data).unwrap();
    }

    let mut source = SmartSectorSource::open_read_only(temp.path()).unwrap();
    let mut read_back = vec![0u8; 2 * SECTOR_SIZE];
    source.read_sectors(start, &mut read_back).unwrap();
    assert_eq!(read_back, data);
}

#[test]
fn hexview_writes_to_a_reopened_smart_image() {
    use crate::hexview::HexSession;

    let temp = TempPath::new("hexview_smart_write");
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    create_smart_hd24_image(temp.path(), &params, false).unwrap();

    {
        let source = open_sector_source(temp.path(), OpenMode::ReadWrite).unwrap();
        assert_eq!(source.description(), "smart");
        let mut session = HexSession::new(source, true);
        let mut output = Vec::new();
        session.execute("d1", &mut output).unwrap();
        session.read_current().unwrap();
        session.execute("e0 'AB'", &mut output).unwrap();
        session.execute("ws", &mut output).unwrap();
    }

    let mut source = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    let mut sector = [0u8; SECTOR_SIZE];
    source.read_sector(1, &mut sector).unwrap();
    assert_eq!(&sector[0..2], b"AB");
}

#[test]
fn smart_sparse_write_does_not_materialise_whole_drive() {
    let temp = TempPath::new("smart_sparse");
    let total_sectors = 5_000_000u32;
    let mut source = SmartSectorSource::create(temp.path(), total_sectors).unwrap();

    let last = total_sectors as u64 - 1;
    let data = test_pattern(SECTOR_SIZE, 0x77);
    source.write_sectors(last, &data).unwrap();

    let mut read_back = [0u8; SECTOR_SIZE];
    source.read_sector(last, &mut read_back).unwrap();
    assert_eq!(read_back.as_slice(), data.as_slice());

    let file_sectors = std::fs::metadata(temp.path()).unwrap().len() / SECTOR_SIZE as u64;
    assert!(
        file_sectors < 100_000,
        "image grew to {file_sectors} sectors"
    );
}

#[test]
fn smart_read_only_rejects_writes() {
    let temp = TempPath::new("smart_read_only");
    {
        SmartSectorSource::create(temp.path(), 10_000).unwrap();
    }
    let mut source = SmartSectorSource::open_read_only(temp.path()).unwrap();
    assert!(!source.is_writable());
    assert!(matches!(
        source.write_sector(0, &[1u8; SECTOR_SIZE]),
        Err(SectorError::ReadOnly)
    ));
}

#[test]
fn factory_detects_raw_and_smart_images() {
    let raw_temp = TempPath::new("factory_raw");
    create_raw(raw_temp.path(), 8);
    assert!(!is_smart_image(raw_temp.path()).unwrap());

    let raw = open_sector_source(raw_temp.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(raw.description(), "raw");
    assert_eq!(raw.sector_count(), 8);

    let smart_temp = TempPath::new("factory_smart");
    {
        SmartSectorSource::create(smart_temp.path(), 10_000).unwrap();
    }
    assert!(is_smart_image(smart_temp.path()).unwrap());

    let mut smart = open_sector_source(smart_temp.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(smart.description(), "smart");
    assert_eq!(smart.sector_count(), 10_000);

    let mut buffer = [0u8; SECTOR_SIZE];
    smart.read_sector(0, &mut buffer).unwrap();
}

#[test]
fn factory_short_file_is_treated_as_raw() {
    let temp = TempPath::new("factory_short");
    std::fs::write(temp.path(), b"abc").unwrap();
    assert!(!is_smart_image(temp.path()).unwrap());
    let source = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(source.sector_count(), 0);
}

struct MemorySource {
    data: Vec<u8>,
    writable: bool,
}

impl MemorySource {
    fn new(sectors: u64) -> Self {
        Self {
            data: vec![0u8; sectors as usize * SECTOR_SIZE],
            writable: true,
        }
    }
}

impl SectorSource for MemorySource {
    fn sector_count(&self) -> u64 {
        (self.data.len() / SECTOR_SIZE) as u64
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn description(&self) -> &'static str {
        "memory"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;
        let begin = start as usize * SECTOR_SIZE;
        let end = begin + buffer.len();
        buffer.copy_from_slice(&self.data[begin..end]);
        Ok(count as usize)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        if !self.writable {
            return Err(SectorError::ReadOnly);
        }
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;
        let begin = start as usize * SECTOR_SIZE;
        let end = begin + buffer.len();
        self.data[begin..end].copy_from_slice(buffer);
        Ok(count as usize)
    }
}

fn fixture(name: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../images")
        .join(name)
}

fn workspace_file(name: &str) -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(name)
}

#[test]
fn word_swap_reverses_each_four_byte_group() {
    let mut buffer = *b"TADATSF  0113";
    swap_words_in_place(&mut buffer);
    assert_eq!(&buffer[0..8], b"ADAT FST");
    assert_eq!(&buffer[8..12], b"110 ");

    let mut trailing = vec![1u8, 2, 3, 4, 5];
    swap_words_in_place(&mut trailing);
    assert_eq!(trailing, vec![4, 3, 2, 1, 5]);
}

#[test]
fn word_swap_source_round_trips() {
    let mut inner = MemorySource::new(2);
    let mut raw = [0u8; SECTOR_SIZE];
    raw[0..8].copy_from_slice(b"TADATSF ");
    raw[12..16].copy_from_slice(&[0x33, 0xcc, 0xaa, 0x55]);
    inner.write_sectors(0, &raw).unwrap();

    let mut view = WordSwapSource::new(inner);
    assert_eq!(view.description(), "fst");
    assert_eq!(view.sector_count(), 2);

    let mut buffer = [0u8; SECTOR_SIZE];
    view.read_sectors(0, &mut buffer).unwrap();
    assert_eq!(&buffer[0..8], b"ADAT FST");
    assert_eq!(&buffer[12..16], &SUPERBLOCK_SIGNATURE);

    let mut updated = [0u8; SECTOR_SIZE];
    updated[0..4].copy_from_slice(b"ABCD");
    view.write_sectors(0, &updated).unwrap();

    let inner = view.into_inner();
    assert_eq!(&inner.data[0..4], b"DCBA");
}

#[test]
fn superblock_parses_example_fixture() {
    let path = fixture("example.h24");
    if !path.exists() {
        return;
    }

    let raw = RawSectorSource::open_read_only(&path).unwrap();
    let mut fst = WordSwapSource::new(raw);
    let superblock = Superblock::read(&mut fst).unwrap();

    assert_eq!(superblock.version, *b"110 ");
    assert_eq!(superblock.signature, SUPERBLOCK_SIGNATURE);
    assert_eq!(superblock.audio_block_sectors, 0x480);
    assert_eq!(superblock.audio_blocks_per_cluster, 9);
    assert_eq!(superblock.superblock_sectors, 1);
    assert_eq!(superblock.drive_info_sectors, 1);
    assert_eq!(superblock.first_project_sector, 0x14);
    assert_eq!(superblock.max_projects, 99);
    assert_eq!(superblock.max_songs_per_project, 99);
    assert_eq!(superblock.first_song_sector, 0x77);
    assert_eq!(superblock.song_entry_sectors, 2);
    assert_eq!(superblock.song_alloc_sectors, 5);
    assert_eq!(superblock.sectors_per_song, 7);
    assert_eq!(superblock.sectors_per_song_entry(), 7);
    assert_eq!(superblock.undo_buffer_audio_blocks, 0x41f);
    assert_eq!(superblock.data_area_sector, 0x1397f6);
    assert_eq!(superblock.cluster_size_sectors(), 0x480 * 9);
}

#[test]
fn superblock_parses_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let superblock = Superblock::read(&mut fst).unwrap();

    assert_eq!(superblock.audio_block_sectors, 0x480);
    assert_eq!(superblock.audio_blocks_per_cluster, 2);
    assert_eq!(superblock.cluster_size_sectors(), 0x900);
    assert_eq!(superblock.current_songs, 1);
    assert_eq!(superblock.last_sector, 0x04c9_2d7f);
}

#[test]
fn superblock_rejects_invalid_data() {
    let mut sector = [0u8; SECTOR_SIZE];
    assert!(matches!(
        Superblock::parse(&sector),
        Err(SectorError::InvalidSuperblock(_))
    ));

    sector[0..8].copy_from_slice(SUPERBLOCK_MAGIC);
    assert!(matches!(
        Superblock::parse(&sector),
        Err(SectorError::InvalidSuperblock(_))
    ));

    sector[12..16].copy_from_slice(&SUPERBLOCK_SIGNATURE);
    sector[0x10..0x14].copy_from_slice(&0x480u32.to_be_bytes());
    assert!(matches!(
        Superblock::parse(&sector),
        Err(SectorError::InvalidSuperblock(_))
    ));

    sector[0x14..0x18].copy_from_slice(&1u32.to_be_bytes());
    assert!(Superblock::parse(&sector).is_ok());
}

#[test]
fn superblock_requires_editable_representation() {
    let path = fixture("example.h24");
    if !path.exists() {
        return;
    }

    let mut raw = RawSectorSource::open_read_only(&path).unwrap();
    assert!(matches!(
        Superblock::read(&mut raw),
        Err(SectorError::InvalidSuperblock(_))
    ));
}

#[test]
fn bit_table_uses_lsb_first_bit_order() {
    let mut table = BitTable::from_bytes(vec![0, 0, 0, 1, 0, 0, 0, 0]);
    assert_eq!(table.bit_len(), 64);
    assert_eq!(table.word(0), Some(1));
    assert_eq!(table.get(0), Some(true));
    assert_eq!(table.get(1), Some(false));
    assert_eq!(table.get(33), Some(false));

    assert_eq!(table.set(33, true), Some(false));
    assert_eq!(table.get(33), Some(true));
    assert_eq!(table.count_set_bits(), 2);

    assert_eq!(table.set(64, true), None);
    assert_eq!(table.get(64), None);
}

#[test]
fn bit_table_checksum_is_wrapping_word_sum() {
    let table = BitTable::from_bytes(vec![0, 0, 0, 5, 0xff, 0xff, 0xff, 0xfb]);
    assert_eq!(table.checksum(), 0);

    let table = BitTable::from_bytes(vec![0, 0, 0, 1, 0, 0, 0, 0]);
    assert_eq!(table.checksum(), 1);
}

#[test]
fn drive_info_parses_example_fixture() {
    let path = fixture("example.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let info = DriveInfo::read(&mut fst).unwrap();

    assert_eq!(info.volume_name(), "Drive Name");
    assert_eq!(info.project_count, 99);
    assert_eq!(info.last_project_sector, 0x14);
    assert_eq!(&info.project_sectors[0..3], &[0x14, 0x15, 0x16]);
    assert_eq!(info.active_project_sectors(99).count(), 99);
}

#[test]
fn drive_info_parses_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let info = DriveInfo::read(&mut fst).unwrap();

    assert_eq!(info.volume_name(), "LongLiveRec");
    assert_eq!(info.project_count, 4);
    assert_eq!(info.last_project_sector, 0x15);
    assert_eq!(&info.project_sectors[0..4], &[0x14, 0x15, 0x16, 0x17]);
    assert_eq!(info.active_project_sectors(99).count(), 4);
}

#[test]
fn usage_tables_parse_example_fixture() {
    let path = fixture("example.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let superblock = Superblock::read(&mut fst).unwrap();

    let songs = superblock.read_song_usage(&mut fst).unwrap();
    assert_eq!(songs.capacity(), 3 * SECTOR_SIZE * 8);
    assert_eq!(songs.used_count(), 2445);

    let drive = superblock.read_drive_usage(&mut fst).unwrap();
    assert!(drive.checksum_valid());
    assert_eq!(drive.capacity(), (15 * SECTOR_SIZE / 4 - 1) * 32);
    assert_eq!(drive.used_clusters(), 4996);
}

#[test]
fn usage_tables_parse_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let superblock = Superblock::read(&mut fst).unwrap();

    let songs = superblock.read_song_usage(&mut fst).unwrap();
    assert_eq!(songs.used_count(), 2445);
    assert!(songs.is_used(0));

    let drive = superblock.read_drive_usage(&mut fst).unwrap();
    assert!(drive.checksum_valid());
    assert_eq!(drive.used_clusters(), 27569);
    assert!(drive.is_cluster_used(0));
}

#[test]
fn song_entry_usage_table_bit_lookup() {
    let mut bits = BitTable::from_bytes(vec![0u8; 8]);
    bits.set(0, true);
    bits.set(33, true);
    let table = SongEntryUsageTable::from_bits(bits);

    assert!(table.is_used(0));
    assert!(table.is_used(33));
    assert!(!table.is_used(1));
    assert!(!table.is_used(64));
    assert_eq!(table.used_count(), 2);
}

#[test]
fn drive_usage_excludes_checksum_word_from_cluster_bits() {
    let table = DriveUsageTable::from_bits(BitTable::from_bytes(vec![0, 0, 0, 1, 0, 0, 0, 0]));

    assert_eq!(table.capacity(), 32);
    assert!(table.is_cluster_used(0));
    assert!(!table.is_cluster_used(31));
    assert!(!table.is_cluster_used(32));
    assert_eq!(table.used_clusters(), 1);
    assert!(!table.checksum_valid());
}

#[test]
fn usage_table_rejects_zero_sectors() {
    let mut source = MemorySource::new(1);
    assert!(matches!(
        SongEntryUsageTable::read(&mut source, 0, 0),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn project_info_parses_example_fixture() {
    let path = fixture("example.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let project = ProjectInfo::read(&mut fst, 0x14).unwrap();

    assert_eq!(project.name(), "Proj Name");
    assert_eq!(project.long_name(), "Proj Name");
    assert_eq!(project.short_name(), "Proj Name ");
    assert_eq!(project.song_count, 99);
    assert_eq!(project.last_song_sector, 0x77);
    assert_eq!(&project.song_sectors[0..3], &[0x77, 0x7e, 0x85]);
    assert_eq!(project.active_song_sectors(99).count(), 99);
}

#[test]
fn project_info_parses_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());

    let first = ProjectInfo::read(&mut fst, 0x14).unwrap();
    assert_eq!(first.name(), "44.1 kHz");
    assert_eq!(first.song_count, 5);
    assert_eq!(first.last_song_sector, 0x93);
    assert_eq!(
        first.active_song_sectors(99).collect::<Vec<_>>(),
        vec![0x77, 0x7e, 0x85, 0x8c, 0x93]
    );

    let second = ProjectInfo::read(&mut fst, 0x15).unwrap();
    assert_eq!(second.name(), "48.0 kHz");
    assert_eq!(second.song_count, 5);
    assert_eq!(second.last_song_sector, 0xaf);
    assert_eq!(second.song_sectors[0], 0x9a);
}

#[test]
fn song_entry_parses_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let song = SongEntry::read(&mut fst, 0x93).unwrap();

    assert_eq!(song.audio_blocks, u32::MAX);
    assert_eq!(song.sample_rate, 44_100);
    assert_eq!(song.bit_depth, 24);
    assert_eq!(song.bit_depth_value(), 24);
    assert_eq!(song.physical_channels, 24);
    assert_eq!(song.logical_channels(), 24);
    assert_eq!(song.wamples, u32::MAX);
    assert!(!song.is_write_protected());
    assert_eq!(song.long_name(), "24Tracks");
    assert_eq!(song.short_name(), "24Tracks");
    assert_eq!(song.name(), "24Tracks");
    assert!(song.track_slips.iter().all(|slip| *slip == 0));

    let second = SongEntry::read(&mut fst, 0xaf).unwrap();
    assert_eq!(second.sample_rate, 48_000);
    assert_eq!(second.physical_channels, 16);
    assert_eq!(second.name(), "16Tracks");
}

#[test]
fn song_entry_parses_names_sample_rate_and_write_protect() {
    let mut buffer = [0u8; SONG_INFO_BYTES];
    buffer[0x28..0x30].copy_from_slice(b"My Song!");
    buffer[0x32..0x34].copy_from_slice(b"AB");
    buffer[0x31] = 8;
    buffer[0x34] = 0x00;
    buffer[0x35] = 0xbb;
    buffer[0x36] = 0x80;
    buffer[0x37] = 16;
    buffer[0x38..0x3c].copy_from_slice(&48_000u32.to_be_bytes());
    buffer[0x3c] = 0x04;
    buffer[0x58..0x5c].copy_from_slice(&(-100i32).to_be_bytes());
    buffer[0x3b8..0x3be].copy_from_slice(b"Longer");

    let song = SongEntry::parse(&buffer);

    assert_eq!(song.name(), "Longer");
    assert_eq!(song.short_name(), "My Song!AB");
    assert_eq!(song.sample_rate, 48_000);
    assert_eq!(song.bit_depth_value(), 16);
    assert!(song.is_write_protected());
    assert_eq!(song.track_slips[0], -100);
    assert_eq!(song.logical_channels(), 8);
}

#[test]
fn song_entry_halves_logical_channels_at_high_sample_rates() {
    let mut buffer = [0u8; SONG_INFO_BYTES];
    buffer[0x31] = 16;
    buffer[0x34] = 0x01;
    buffer[0x35] = 0x58;
    buffer[0x36] = 0x88;
    buffer[0x37] = 24;

    let song = SongEntry::parse(&buffer);

    assert_eq!(song.sample_rate, 88_200);
    assert_eq!(song.logical_channels(), 8);
}

#[test]
fn song_entry_track_slip_maps_logical_tracks_to_physical_slots() {
    let mut buffer = [0u8; SONG_INFO_BYTES];
    buffer[0x31] = 16;
    buffer[0x34] = 0x00;
    buffer[0x35] = 0xbb;
    buffer[0x36] = 0x80;
    buffer[0x58..0x5c].copy_from_slice(&480i32.to_be_bytes());
    buffer[0x5c..0x60].copy_from_slice(&(-240i32).to_be_bytes());

    let song = SongEntry::parse(&buffer);

    assert_eq!(song.track_slip(0), 480);
    assert_eq!(song.track_slip(1), -240);
    assert_eq!(song.track_slip(8), 0);

    buffer[0x34] = 0x01;
    buffer[0x35] = 0x58;
    buffer[0x36] = 0x88;
    let high_rate = SongEntry::parse(&buffer);
    assert_eq!(high_rate.track_slip(0), 480);
    assert_eq!(high_rate.track_slip(1), 0);
}

#[test]
fn track_slip_limit_follows_adatfs_millisecond_range() {
    assert_eq!(track_slip_limit(48_000), 8_160);
    assert_eq!(track_slip_limit(44_100), 7_497);
    assert_eq!(track_slip_limit(0), 0);
}

#[test]
fn file_allocation_parses_entries_until_terminator() {
    let mut buffer = vec![0u8; 5 * SECTOR_SIZE];
    buffer[0..4].copy_from_slice(&0x1000u32.to_be_bytes());
    buffer[4..8].copy_from_slice(&3u32.to_be_bytes());
    buffer[8..12].copy_from_slice(&0x2000u32.to_be_bytes());
    buffer[12..16].copy_from_slice(&5u32.to_be_bytes());

    let table = FileAllocationTable::parse(&buffer);

    assert_eq!(table.capacity(), 320);
    assert_eq!(table.len(), 2);
    assert_eq!(
        table.entries()[0],
        FileAllocationEntry {
            start_sector: 0x1000,
            audio_blocks: 3,
        }
    );
    assert_eq!(
        table.entries()[1],
        FileAllocationEntry {
            start_sector: 0x2000,
            audio_blocks: 5,
        }
    );
    assert_eq!(table.total_audio_blocks(), 8);
}

#[test]
fn file_allocation_stops_at_first_empty_entry() {
    let mut buffer = vec![0u8; 5 * SECTOR_SIZE];
    buffer[8..12].copy_from_slice(&0x2000u32.to_be_bytes());
    buffer[12..16].copy_from_slice(&5u32.to_be_bytes());

    let table = FileAllocationTable::parse(&buffer);

    assert!(table.is_empty());
    assert_eq!(table.total_audio_blocks(), 0);
}

#[test]
fn file_allocation_can_use_every_entry_slot() {
    let mut buffer = vec![0u8; 320 * 8];
    for index in 0..320 {
        let offset = index * 8;
        let sector = (index + 1) as u32;
        buffer[offset..offset + 4].copy_from_slice(&sector.to_be_bytes());
        buffer[offset + 4..offset + 8].copy_from_slice(&1u32.to_be_bytes());
    }

    let table = FileAllocationTable::parse(&buffer);

    assert_eq!(table.len(), 320);
    assert_eq!(table.total_audio_blocks(), 320);
}

#[test]
fn file_allocation_parses_longliverec_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let superblock = Superblock::read(&mut fst).unwrap();
    let song = SongEntry::read(&mut fst, 0x93).unwrap();
    let table = superblock.read_file_allocation(&mut fst, 0x93).unwrap();

    assert_eq!(table.len(), 1);
    assert_eq!(
        table.entries()[0],
        FileAllocationEntry {
            start_sector: 0x13_97f6,
            audio_blocks: u32::MAX,
        }
    );
    assert_eq!(table.total_audio_blocks(), u64::from(song.audio_blocks));
}

#[test]
fn file_allocation_parses_testimage2_fixture() {
    let path = workspace_file("testimage2.h24");
    if !path.exists() {
        return;
    }

    let source = open_sector_source(&path, OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();

    let project = ProjectInfo::read(&mut fst, 0x15).unwrap();
    assert_eq!(project.name(), "Client A");
    assert_eq!(project.song_sectors[0], 0xcb);

    let song = SongEntry::read(&mut fst, 0xcb).unwrap();
    assert_eq!(song.name(), "Song One");
    assert_eq!(song.audio_blocks, 404);

    let table = superblock.read_file_allocation(&mut fst, 0xcb).unwrap();
    assert_eq!(table.len(), 1);
    assert_eq!(
        table.entries()[0],
        FileAllocationEntry {
            start_sector: 0x2a_17f6,
            audio_blocks: 404,
        }
    );
    assert_eq!(table.total_audio_blocks(), u64::from(song.audio_blocks));
}

#[test]
fn song_entry_parses_locate_points_from_buffer() {
    let mut buffer = [0u8; SONG_INFO_BYTES];
    let offset = 0xb8 + LOCATE_LOOP_END * 12;
    buffer[offset..offset + 4].copy_from_slice(&12_345u32.to_be_bytes());
    buffer[offset + 4..offset + 12].copy_from_slice(b"LoopEnd\0");

    let song = SongEntry::parse(&buffer);

    assert_eq!(
        song.locate_point(LOCATE_LOOP_END),
        Some(&LocatePoint {
            timecode: 12_345,
            name: *b"LoopEnd\0",
        })
    );
    assert_eq!(song.locate_points.len(), 25);
    assert!(song.locate_point(25).is_none());
}

#[test]
fn song_entry_parses_locate_points_from_fixture() {
    let path = fixture("longliverec.h24");
    if !path.exists() {
        return;
    }

    let mut fst = WordSwapSource::new(RawSectorSource::open_read_only(&path).unwrap());
    let song = SongEntry::read(&mut fst, 0x93).unwrap();

    let start = song.locate_point(LOCATE_SONG_START).unwrap();
    assert_eq!(start.timecode, 0);
    assert_eq!(start.name(), " START  ");

    let loop_end = song.locate_point(LOCATE_LOOP_END).unwrap();
    assert_eq!(loop_end.timecode, 0x25d9_f100);
    assert_eq!(loop_end.name(), "LocNam02");

    let punch_in = song.locate_point(LOCATE_PUNCH_IN).unwrap();
    assert_eq!(punch_in.timecode, 0);
    assert_eq!(punch_in.name(), "PunchIn ");

    let punch_out = song.locate_point(LOCATE_PUNCH_OUT).unwrap();
    assert_eq!(punch_out.timecode, 0x1c_6330);
    assert_eq!(punch_out.name(), "PunchOut");
}

#[test]
fn hexview_parses_hex_numbers_and_byte_sequences() {
    use crate::hexview::{parse_hex_bytes, parse_hex_u64};

    assert_eq!(parse_hex_u64("10"), Some(16));
    assert_eq!(parse_hex_u64("0x10"), Some(16));
    assert_eq!(parse_hex_u64(""), Some(0));
    assert_eq!(parse_hex_u64("xyz"), None);

    assert_eq!(parse_hex_bytes("41 42 43"), Some(vec![0x41, 0x42, 0x43]));
    assert_eq!(parse_hex_bytes("0x41 0x0a"), Some(vec![0x41, 0x0a]));
    assert_eq!(parse_hex_bytes("'ABC'"), Some(b"ABC".to_vec()));
    assert_eq!(parse_hex_bytes("123"), None);
    assert_eq!(parse_hex_bytes("'unterminated"), None);
}

#[test]
fn hexview_formats_sector_dump() {
    use crate::hexview::format_hex_dump;

    let mut sector = [0u8; SECTOR_SIZE];
    sector[0..4].copy_from_slice(b"ADAT");
    sector[15] = 0x7f;
    let dump = format_hex_dump(2, &sector);

    assert!(dump.starts_with("Sector 00000002\n"));
    assert!(dump.contains("00000400  41 44 41 54"));
    assert!(dump.contains("7F "));
    assert!(dump.contains("ADAT"));
    assert!(dump.lines().count() == 33);
}

#[test]
fn hexview_edits_and_moves_within_a_sector() {
    use crate::hexview::{edit_bytes, move_bytes};

    let mut buffer = [0u8; SECTOR_SIZE];
    edit_bytes(&mut buffer, 4, b"hello").unwrap();
    assert_eq!(&buffer[4..9], b"hello");

    move_bytes(&mut buffer, 4, 5, 20).unwrap();
    assert_eq!(&buffer[20..25], b"hello");

    assert!(edit_bytes(&mut buffer, 511, &[1, 2]).is_err());
    assert!(move_bytes(&mut buffer, 510, 4, 0).is_err());
    assert!(move_bytes(&mut buffer, 0, 4, 510).is_err());
}

#[test]
fn hexview_computes_and_zeroes_block_checksums() {
    use crate::hexview::{block_checksum, set_zero_checksum};

    let mut first = [0u8; SECTOR_SIZE];
    first[0..4].copy_from_slice(&1u32.to_le_bytes());
    first[4..8].copy_from_slice(&2u32.to_le_bytes());
    let mut source = MemorySource::new(2);
    source.write_sector(0, &first).unwrap();
    assert_eq!(block_checksum(&mut source, 0, 2).unwrap(), 3);

    set_zero_checksum(&mut first, 3);
    assert_eq!(
        u32::from_le_bytes(first[508..512].try_into().unwrap()),
        u32::MAX - 2
    );
    source.write_sector(0, &first).unwrap();
    assert_eq!(block_checksum(&mut source, 0, 2).unwrap(), 0);
}

#[test]
fn hexview_finds_patterns_across_sector_boundaries() {
    use crate::hexview::search_source;

    let mut source = MemorySource::new(2);
    let mut first = [0u8; SECTOR_SIZE];
    first[SECTOR_SIZE - 1] = 0xaa;
    source.write_sector(0, &first).unwrap();
    let mut second = [0u8; SECTOR_SIZE];
    second[0] = 0xbb;
    source.write_sector(1, &second).unwrap();

    let found = search_source(&mut source, &[0xaa, 0xbb], 0, 2).unwrap();
    assert_eq!(found, Some(SECTOR_SIZE as u64 - 1));
    assert_eq!(search_source(&mut source, &[], 0, 2).unwrap(), None);
    assert_eq!(search_source(&mut source, &[0xcc], 0, 2).unwrap(), None);
}

#[test]
fn hexview_session_navigates_edits_and_writes_in_expert_mode() {
    use crate::hexview::HexSession;

    let mut memory = MemorySource::new(4);
    let mut sector = [0u8; SECTOR_SIZE];
    sector[0] = 0x11;
    memory.write_sector(1, &sector).unwrap();
    let source = Box::new(memory);
    let mut session = HexSession::new(source, true);
    let mut output = Vec::new();

    session.execute("d1", &mut output).unwrap();
    session.read_current().unwrap();
    assert_eq!(session.sector(), 1);
    assert_eq!(session.buffer()[0], 0x11);

    session.execute("e0 'AB'", &mut output).unwrap();
    let step = session.execute("ws", &mut output).unwrap();
    assert!(step.read && step.dump);
    session.read_current().unwrap();
    assert_eq!(&session.buffer()[0..2], b"AB");
}

#[test]
fn hexview_session_blocks_writes_without_expert_mode() {
    use crate::hexview::HexSession;

    let mut memory = MemorySource::new(2);
    let mut sector = [0u8; SECTOR_SIZE];
    sector[0] = 0x11;
    memory.write_sector(0, &sector).unwrap();
    let source = Box::new(memory);
    let mut session = HexSession::new(source, false);
    let mut output = Vec::new();

    session.read_current().unwrap();
    session.execute("e0 'AB'", &mut output).unwrap();
    session.execute("ws", &mut output).unwrap();
    session.read_current().unwrap();
    assert_eq!(session.buffer()[0], 0x11);
    assert!(String::from_utf8(output).unwrap().contains("Expert mode"));
}

#[test]
fn hexview_commit_mirrors_written_metadata_sector() {
    use crate::fst::commit::commit_ok_sectors;
    use crate::hexview::HexSession;

    let temp = TempPath::new("hexview_commit");
    create_smart_hd24_image(temp.path(), &FormatParams::new(MIN_TOTAL_SECTORS), false).unwrap();
    let source = open_sector_source(temp.path(), OpenMode::ReadWrite).unwrap();
    let mut session = HexSession::new(source, true);
    let mut output = Vec::new();

    session.execute("d1", &mut output).unwrap();
    session.execute("e0 'AB'", &mut output).unwrap();
    session.execute("ws", &mut output).unwrap();
    session.execute("commit", &mut output).unwrap();
    drop(session);

    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("Committed metadata backup blocks")
    );
    let mut check = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    assert!(commit_ok_sectors(&mut check, &[1], false).unwrap());
}

#[test]
fn hexview_dumps_sector_range_to_file_with_offset() {
    use crate::hexview::dump_range_to_file;

    let mut source = MemorySource::new(3);
    let mut sector = [0u8; SECTOR_SIZE];
    sector[0] = 0x5a;
    source.write_sector(1, &sector).unwrap();
    let temp = TempPath::new("hexdump");
    let written = dump_range_to_file(&mut source, 1, 3, 2, temp.path().to_str().unwrap()).unwrap();
    assert_eq!(written, 1024);

    let data = std::fs::read(temp.path()).unwrap();
    assert_eq!(data.len(), 2048);
    assert!(data[..1024].iter().all(|byte| *byte == 0));
    assert_eq!(data[1024], 0x5a);
}

#[test]
fn song_duration_uses_effective_sample_rate() {
    let mut song = SongEntry::parse(&[0u8; SONG_INFO_BYTES]);
    song.sample_rate = 48_000;
    song.physical_channels = 24;
    song.wamples = 48_000 * 3661 + 24_000;
    assert_eq!(song.effective_sample_rate(), 48_000);
    assert_eq!(song.duration_string(30), "01:01:01.15");
    assert_eq!(song.duration_string_at(24_000, 30), "00:00:00.15");

    song.sample_rate = 96_000;
    song.physical_channels = 16;
    song.wamples = 96_000;
    assert_eq!(song.logical_channels(), 8);
    assert_eq!(song.effective_sample_rate(), 48_000);
    assert_eq!(song.duration_string(30), "00:00:02.00");

    song.sample_rate = 0;
    assert_eq!(song.duration_string(30), "00:00:00.00");
}

fn raw_fst_superblock() -> [u8; SECTOR_SIZE] {
    let mut raw = [0u8; SECTOR_SIZE];
    raw[0..8].copy_from_slice(b"TADATSF ");
    raw[0x0c..0x10].copy_from_slice(&[0x33, 0xcc, 0xaa, 0x55]);
    raw[0x10..0x14].copy_from_slice(&0x480u32.to_le_bytes());
    raw[0x14..0x18].copy_from_slice(&2u32.to_le_bytes());
    raw
}

#[test]
fn device_detection_filters_partitions_and_virtual_devices() {
    use crate::devices::is_candidate_device;

    for name in [
        "sda", "sdb", "sdz", "hda", "nvme0n1", "nvme1n2", "mmcblk0", "mmcblk1", "vda", "xvda",
    ] {
        assert!(is_candidate_device(name, false), "{name}");
    }
    for name in ["sda1", "nvme0n1p1", "mmcblk0p1"] {
        assert!(!is_candidate_device(name, true), "{name}");
    }
    for name in [
        "loop0", "ram0", "zram0", "fd0", "sr0", "dm-0", "md0", "nbd0", "rbd0",
    ] {
        assert!(!is_candidate_device(name, false), "{name}");
    }
}

#[test]
fn macos_whole_disk_names_exclude_partitions_and_raw_nodes() {
    use crate::devices::is_macos_whole_disk_name;

    for name in ["disk0", "disk1", "disk12"] {
        assert!(is_macos_whole_disk_name(name), "{name}");
    }
    for name in ["disk0s1", "disk0s10", "rdisk0", "disk", "diskx", "disk0x"] {
        assert!(!is_macos_whole_disk_name(name), "{name}");
    }
}

#[test]
fn windows_physical_drive_paths_use_device_namespace() {
    use crate::devices::windows_physical_drive_path;

    assert_eq!(
        windows_physical_drive_path(0).to_string_lossy(),
        r"\\.\PhysicalDrive0"
    );
    assert_eq!(
        windows_physical_drive_path(12).to_string_lossy(),
        r"\\.\PhysicalDrive12"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_device_enumeration_covers_all_whole_disk_paths() {
    use crate::devices::block_devices_in;

    let root = TempDir::new("device_enumeration");
    let sys_block = root.path().join("sys/class/block");
    let dev = root.path().join("dev");
    std::fs::create_dir_all(&sys_block).unwrap();
    std::fs::create_dir_all(&dev).unwrap();

    let whole = [
        "hda", "sda", "sdz", "nvme0n1", "mmcblk0", "mmcblk1", "vda", "xvda",
    ];
    let skipped = [
        "sda1",
        "nvme0n1p1",
        "mmcblk0p1",
        "loop0",
        "ram0",
        "zram0",
        "fd0",
        "sr0",
        "dm-0",
        "md0",
        "nbd0",
        "rbd0",
    ];
    for name in whole.iter().chain(skipped.iter()) {
        std::fs::create_dir_all(sys_block.join(name)).unwrap();
        std::fs::write(dev.join(name), b"").unwrap();
    }
    for name in ["sda1", "nvme0n1p1", "mmcblk0p1"] {
        std::fs::write(sys_block.join(name).join("partition"), b"1").unwrap();
    }

    let found = block_devices_in(root.path()).unwrap();
    let mut names: Vec<String> = found
        .iter()
        .map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap()
                .to_owned()
        })
        .collect();
    names.sort();
    let mut expected: Vec<String> = whole.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(names, expected);
}

#[cfg(windows)]
#[test]
fn windows_disk_length_checks_ioctl_code_and_sign() {
    use crate::raw::{IOCTL_DISK_GET_LENGTH_INFO, checked_disk_length};

    let expected = (0x0007_u32 << 16) | (0x0001_u32 << 14) | (0x0017_u32 << 2);
    assert_eq!(IOCTL_DISK_GET_LENGTH_INFO, expected);
    assert_eq!(checked_disk_length(0).unwrap(), 0);
    assert_eq!(checked_disk_length(1024).unwrap(), 1024);
    assert_eq!(checked_disk_length(i64::MAX).unwrap(), i64::MAX as u64);
    assert!(checked_disk_length(-1).is_err());
    assert!(checked_disk_length(i64::MIN).is_err());
}

#[cfg(windows)]
#[test]
fn windows_device_size_rejects_a_regular_file() {
    use crate::raw::windows_device_size;
    use std::fs::File;
    use std::path::Path;

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let file = File::open(manifest).unwrap();
    assert!(windows_device_size(&file).is_err());
}

#[test]
fn device_detection_probes_raw_and_smart_images() {
    use crate::devices::{detect_in, probe_fst};

    let raw = TempPath::new("detect_raw");
    std::fs::write(raw.path(), raw_fst_superblock()).unwrap();
    assert!(probe_fst(raw.path()).unwrap());

    let blank = TempPath::new("detect_blank");
    std::fs::write(blank.path(), [0u8; SECTOR_SIZE]).unwrap();
    assert!(!probe_fst(blank.path()).unwrap());

    let smart = TempPath::new("detect_smart");
    let mut image = SmartSectorSource::create(smart.path(), 100).unwrap();
    image.write_sector(0, &raw_fst_superblock()).unwrap();
    drop(image);
    assert!(probe_fst(smart.path()).unwrap());

    let detected = detect_in([raw.path().clone(), blank.path().clone()]);
    assert_eq!(detected, vec![raw.path().clone()]);
}

#[cfg(unix)]
#[test]
fn raw_seek_size_restores_the_file_position() {
    let temp = TempPath::new("seek_size");
    std::fs::write(temp.path(), vec![0u8; 3 * SECTOR_SIZE + 7]).unwrap();
    let mut file = File::open(temp.path()).unwrap();
    file.seek(std::io::SeekFrom::Start(17)).unwrap();
    let size = crate::raw::seek_file_size(&mut file).unwrap();
    assert_eq!(size, 3 * SECTOR_SIZE as u64 + 7);
    assert_eq!(file.stream_position().unwrap(), 17);
}

#[test]
fn drive_usage_finds_first_free_word_and_wraps() {
    let mut words = vec![0u8; 4 * 4];
    words[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
    words[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    let table = DriveUsageTable::from_bits(BitTable::from_bytes(words));

    assert_eq!(table.next_free_cluster(0), Some(64));
    assert_eq!(table.next_free_cluster(64), Some(64));
    assert_eq!(table.next_free_cluster(96), Some(64));
}

#[test]
fn drive_usage_returns_none_when_all_words_are_used() {
    let words = vec![0xffu8; 4 * 4];
    let table = DriveUsageTable::from_bits(BitTable::from_bytes(words));
    assert_eq!(table.next_free_cluster(0), None);
}

#[test]
fn superblock_maps_free_cluster_to_data_sector() {
    let mut raw = raw_fst_superblock();
    raw[0x7c..0x80].copy_from_slice(&0x100u32.to_le_bytes());
    let mut boot = raw;
    swap_words_in_place(&mut boot);
    let superblock = Superblock::parse(&boot).unwrap();

    let mut words = vec![0u8; 4 * 4];
    words[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
    let usage = DriveUsageTable::from_bits(BitTable::from_bytes(words));
    assert_eq!(
        superblock.next_free_sector(&usage, 0),
        Some(0x100 + 32 * 0x480 * 2)
    );
}

#[test]
fn hexview_reports_next_free_sector_from_metadata() {
    use crate::hexview::HexSession;

    let mut raw = raw_fst_superblock();
    raw[0x38..0x3c].copy_from_slice(&1u32.to_le_bytes());
    raw[0x3c..0x40].copy_from_slice(&1u32.to_le_bytes());
    raw[0x7c..0x80].copy_from_slice(&0x100u32.to_le_bytes());

    let mut usage = [0u8; SECTOR_SIZE];
    usage[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
    swap_words_in_place(&mut usage);

    let mut memory = MemorySource::new(2);
    memory.write_sector(0, &raw).unwrap();
    memory.write_sector(1, &usage).unwrap();
    let mut session = HexSession::new(Box::new(memory), false);

    let expected = 0x100 + 32 * 0x480 * 2;
    assert_eq!(session.next_free_sector().unwrap(), Some(expected));
    let mut output = Vec::new();
    session.execute("freesec", &mut output).unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(text.contains(&format!("Sector {expected:08X}")));
    assert!(text.contains(&format!("\n{expected}\n")));
}

#[test]
fn hexview_toggles_graph_mode() {
    use crate::hexview::HexSession;

    let source = Box::new(MemorySource::new(1));
    let mut session = HexSession::new(source, false);
    let mut output = Vec::new();

    session.execute("gon", &mut output).unwrap();
    assert!(session.graph_mode());
    session.execute("gon", &mut output).unwrap();
    session.execute("gof", &mut output).unwrap();
    assert!(!session.graph_mode());
    session.execute("goff", &mut output).unwrap();

    let text = String::from_utf8(output).unwrap();
    assert_eq!(text.matches("Enabling graph mode.").count(), 1, "{text}");
    assert_eq!(text.matches("Disabling graph mode.").count(), 1, "{text}");
}

#[test]
fn header_overlay_reads_and_writes_only_the_header_area() {
    use crate::header::HeaderSectorSource;

    let header_path = TempPath::new("header_overlay_header");
    let data_path = TempPath::new("header_overlay_data");
    create_raw(header_path.path(), 2);
    create_raw(data_path.path(), 4);

    let mut header = RawSectorSource::open_read_write(header_path.path()).unwrap();
    let mut data = RawSectorSource::open_read_write(data_path.path()).unwrap();
    for (sector, value) in [(0, 0xaa), (1, 0xbb)] {
        let mut buffer = [0u8; SECTOR_SIZE];
        buffer[0] = value;
        header.write_sector(sector, &buffer).unwrap();
    }
    for (sector, value) in [(2, 0xcc), (3, 0xdd)] {
        let mut buffer = [0u8; SECTOR_SIZE];
        buffer[0] = value;
        data.write_sector(sector, &buffer).unwrap();
    }

    let mut overlay = HeaderSectorSource::new(Box::new(header), Box::new(data));
    assert_eq!(overlay.sector_count(), 4);
    assert_eq!(overlay.header_sectors(), 2);

    let mut single = [0u8; SECTOR_SIZE];
    overlay.read_sector(0, &mut single).unwrap();
    assert_eq!(single[0], 0xaa);
    overlay.read_sector(2, &mut single).unwrap();
    assert_eq!(single[0], 0xcc);

    let mut all = vec![0u8; 4 * SECTOR_SIZE];
    overlay.read_sectors(0, &mut all).unwrap();
    assert_eq!(all[0], 0xaa);
    assert_eq!(all[SECTOR_SIZE], 0xbb);
    assert_eq!(all[2 * SECTOR_SIZE], 0xcc);
    assert_eq!(all[3 * SECTOR_SIZE], 0xdd);

    let mut changed = [0u8; SECTOR_SIZE];
    changed[0] = 0x11;
    overlay.write_sector(0, &changed).unwrap();
    overlay.read_sector(0, &mut single).unwrap();
    assert_eq!(single[0], 0x11);

    assert!(matches!(
        overlay.write_sector(2, &changed),
        Err(SectorError::ReadOnly)
    ));
    let three = [0u8; 3 * SECTOR_SIZE];
    assert!(matches!(
        overlay.write_sectors(1, &three),
        Err(SectorError::ReadOnly)
    ));

    drop(overlay);
    let mut header = RawSectorSource::open_read_only(header_path.path()).unwrap();
    header.read_sector(0, &mut single).unwrap();
    assert_eq!(single[0], 0x11);
    let mut data = RawSectorSource::open_read_only(data_path.path()).unwrap();
    data.read_sector(2, &mut single).unwrap();
    assert_eq!(single[0], 0xcc);
}

#[test]
fn geometry_for_minimum_drive_matches_original_format() {
    let geometry = geometry_for(MIN_TOTAL_SECTORS).unwrap();
    assert_eq!(geometry.last_sector, MIN_LAST_SECTOR);
    assert_eq!(geometry.allocatable_sectors, AUDIO_BLOCK_SECTORS);
    assert_eq!(geometry.audio_blocks_per_cluster, 1);
    assert_eq!(geometry.allocation_words, 1);
    assert_eq!(geometry.free_clusters, 1);
}

#[test]
fn geometry_for_40gib_drive() {
    let total_sectors = (40u64 * 1024 * 1024 * 1024 / SECTOR_SIZE as u64) as u32;
    let geometry = geometry_for(total_sectors).unwrap();
    assert_eq!(geometry.total_sectors, 83_886_080);
    assert_eq!(geometry.last_sector, 83_886_079);
    assert_eq!(geometry.allocatable_sectors, 82_533_268);
    assert_eq!(geometry.audio_blocks_per_cluster, 2);
    assert_eq!(geometry.allocation_words, 1120);
    assert_eq!(geometry.free_clusters, 35_821);
}

#[test]
fn geometry_for_example_h24_cluster_words_match_adatfs_formula() {
    let geometry = geometry_for(0x22eec12f + 1).unwrap();
    assert_eq!(geometry.allocation_words, 0x6e3);
}

#[test]
fn geometry_for_longliverec_h24_cluster_words_match_adatfs_formula() {
    let geometry = geometry_for(0x04c92d7f + 1).unwrap();
    assert_eq!(geometry.allocation_words, 0x42f);
}

#[test]
fn geometry_for_rejects_invalid_sizes() {
    assert!(matches!(
        geometry_for(0),
        Err(SectorError::InvalidMetadata(_))
    ));
    assert!(matches!(
        geometry_for(MIN_TOTAL_SECTORS - 1),
        Err(SectorError::InvalidMetadata(_))
    ));
}

#[test]
fn format_params_defaults_match_original_names() {
    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    assert_eq!(params.volume_name, "Drive Name");
    assert_eq!(params.project_name, "Proj Name");
}

#[test]
fn formats_smart_image_with_valid_metadata() {
    let temp = TempPath::new("format_smart");
    let params = FormatParams {
        total_sectors: MIN_TOTAL_SECTORS,
        volume_name: "Test Volume".to_owned(),
        project_name: "Test Project".to_owned(),
    };
    let geometry = create_smart_hd24_image(temp.path(), &params, false).unwrap();
    assert_eq!(geometry.free_clusters, 1);

    let actual_size = std::fs::metadata(temp.path()).unwrap().len();
    let virtual_size = u64::from(MIN_TOTAL_SECTORS) * SECTOR_SIZE as u64;
    assert!(actual_size < 16 * 1024 * 1024);
    assert!(actual_size < virtual_size / 10);

    let source = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    assert_eq!(source.description(), "smart");
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    assert_eq!(superblock.last_sector, MIN_LAST_SECTOR);
    assert_eq!(superblock.version, *b"110 ");
    assert_eq!(superblock.signature, SUPERBLOCK_SIGNATURE);

    let info = superblock.read_drive_info(&mut fst).unwrap();
    assert_eq!(info.volume_name(), "Test Volume");
    assert_eq!(info.project_count, 1);
    assert_eq!(info.last_project_sector, FIRST_PROJECT_SECTOR);
    assert_eq!(info.project_sectors[0], FIRST_PROJECT_SECTOR);

    let songs = superblock.read_song_usage(&mut fst).unwrap();
    assert_eq!(songs.capacity(), 3 * SECTOR_SIZE * 8);
    assert!(!songs.is_used(0));
    assert!(!songs.is_used(9800));
    assert!(songs.is_used(9801));
    assert_eq!(songs.used_count(), 2445);

    let drive = superblock.read_drive_usage(&mut fst).unwrap();
    assert!(drive.checksum_valid());
    assert!(!drive.is_cluster_used(0));
    assert!(drive.is_cluster_used(1));

    let project = superblock
        .read_project_info(&mut fst, FIRST_PROJECT_SECTOR)
        .unwrap();
    assert_eq!(project.name(), "Test Project");
    assert_eq!(project.song_count, 0);
}

#[test]
fn create_smart_image_refuses_existing_file() {
    let temp = TempPath::new("format_existing");
    std::fs::write(temp.path(), b"keep me").unwrap();
    let params = FormatParams::new(MIN_TOTAL_SECTORS);

    assert!(matches!(
        create_smart_hd24_image(temp.path(), &params, false),
        Err(SectorError::AlreadyExists)
    ));
    assert_eq!(std::fs::read(temp.path()).unwrap(), b"keep me");

    create_smart_hd24_image(temp.path(), &params, true).unwrap();
}

#[test]
fn formatted_minimum_image_matches_reference_fixture() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../smartimage.h24");
    if !fixture.exists() {
        return;
    }

    let temp = TempPath::new("format_reference");
    let mut params = FormatParams::new(MIN_TOTAL_SECTORS);
    params.project_name = "The Project".to_owned();
    create_smart_hd24_image(temp.path(), &params, false).unwrap();

    let reference = std::fs::read(&fixture).unwrap();
    let actual = std::fs::read(temp.path()).unwrap();
    let data_start = 8193 * SECTOR_SIZE;
    for sector in 0..=FIRST_PROJECT_SECTOR as usize {
        let offset = data_start + sector * SECTOR_SIZE;
        assert_eq!(
            &actual[offset..offset + SECTOR_SIZE],
            &reference[offset..offset + SECTOR_SIZE],
            "metadata sector {sector:#x} differs from the reference image"
        );
    }
}

#[test]
fn formats_existing_raw_file_and_rejects_read_only_sources() {
    let temp = TempPath::new("format_raw");
    create_raw(temp.path(), u64::from(MIN_TOTAL_SECTORS));

    let params = FormatParams::new(MIN_TOTAL_SECTORS);
    let mut writable = open_sector_source(temp.path(), OpenMode::ReadWrite).unwrap();
    let geometry = format_hd24(&mut writable, &params).unwrap();
    assert_eq!(geometry.last_sector, MIN_LAST_SECTOR);
    drop(writable);

    let mut read_only = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    assert!(matches!(
        format_hd24(&mut read_only, &params),
        Err(SectorError::ReadOnly)
    ));
    drop(read_only);

    let source = open_sector_source(temp.path(), OpenMode::ReadOnly).unwrap();
    let mut fst = WordSwapSource::new(source);
    let superblock = Superblock::read(&mut fst).unwrap();
    assert_eq!(superblock.last_sector, MIN_LAST_SECTOR);
    assert_eq!(superblock.allocatable_sectors, AUDIO_BLOCK_SECTORS);
}

#[test]
fn normalizes_directory_paths_without_gui() {
    let separator = std::path::MAIN_SEPARATOR.to_string();
    assert_eq!(crate::normalize_directory_path(""), separator);
    assert_eq!(
        crate::normalize_directory_path("/tmp/hd24"),
        format!("/tmp/hd24{separator}")
    );
    assert_eq!(
        crate::normalize_directory_path(&format!("/tmp/hd24{separator}")),
        format!("/tmp/hd24{separator}")
    );
}
