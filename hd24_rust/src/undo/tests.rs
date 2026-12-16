use super::*;
use crate::sector::SECTOR_SIZE;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempPath(PathBuf);

impl TempPath {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "hd24_rust_undo_{prefix}_{}_{}.img",
            std::process::id(),
            id
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[derive(Clone)]
struct MemSource {
    sectors: Vec<u8>,
    writable: bool,
}

impl MemSource {
    fn new(sector_count: usize) -> Self {
        let mut sectors = vec![0u8; sector_count * SECTOR_SIZE];
        for sector in 0..sector_count {
            sectors[sector * SECTOR_SIZE] = sector as u8;
            if SECTOR_SIZE > 1 {
                sectors[sector * SECTOR_SIZE + 1] = (sector >> 8) as u8;
            }
        }
        Self {
            sectors,
            writable: true,
        }
    }
}

impl SectorSource for MemSource {
    fn sector_count(&self) -> u64 {
        (self.sectors.len() / SECTOR_SIZE) as u64
    }

    fn is_writable(&self) -> bool {
        self.writable
    }

    fn description(&self) -> &'static str {
        "mem"
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;
        let begin = start as usize * SECTOR_SIZE;
        let end = begin + buffer.len();
        buffer.copy_from_slice(&self.sectors[begin..end]);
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
        self.sectors[begin..end].copy_from_slice(buffer);
        Ok(count as usize)
    }
}

fn pattern(sector: u64, fill: u8) -> [u8; SECTOR_SIZE] {
    let mut buf = [fill; SECTOR_SIZE];
    buf[0] = sector as u8;
    buf[1] = (sector >> 8) as u8;
    buf
}

#[test]
fn reads_fall_through_to_base_without_layers() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(3, &mut buf).unwrap();
    assert_eq!(buf[0], 3);
    assert_eq!(buf[1], 0);
}

#[test]
fn write_without_active_layer_is_read_only() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let err = undo.write_sectors(0, &[1u8; SECTOR_SIZE]).unwrap_err();
    assert!(matches!(err, SectorError::ReadOnly));
}

#[test]
fn overlay_write_shadows_base_and_preserves_cluster_cow() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let overlay = SmartSectorSource::create(TempPath::new("ov").path(), 16).unwrap();
    undo.push_overlay(overlay).unwrap();

    undo.write_sectors(5, &pattern(5, 0xAA)).unwrap();

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(5, &mut buf).unwrap();
    assert_eq!(buf, pattern(5, 0xAA));

    undo.read_sectors(4, &mut buf).unwrap();
    assert_eq!(buf[0], 4);
    undo.read_sectors(6, &mut buf).unwrap();
    assert_eq!(buf[0], 6);

    undo.read_sectors(0, &mut buf).unwrap();
    assert_eq!(buf[0], 0);
}

#[test]
fn undo_restores_base_view() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let path = TempPath::new("ov");
    let overlay = SmartSectorSource::create(path.path(), 16).unwrap();
    undo.push_overlay(overlay).unwrap();

    undo.write_sectors(2, &pattern(2, 0xCC)).unwrap();
    assert!(undo.undo());

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf[0], 2);
    assert_ne!(buf[2], 0xCC);
    assert!(undo.can_redo());
}

#[test]
fn redo_reapplies_overlay() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let path = TempPath::new("ov");
    undo.push_overlay(SmartSectorSource::create(path.path(), 16).unwrap())
        .unwrap();
    undo.write_sectors(2, &pattern(2, 0xCC)).unwrap();
    assert!(undo.undo());
    assert!(undo.redo());

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2, 0xCC));
}

#[test]
fn new_push_discards_redo_layers() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    let p2 = TempPath::new("ov2");
    undo.push_overlay(SmartSectorSource::create(p1.path(), 16).unwrap())
        .unwrap();
    undo.write_sectors(1, &pattern(1, 0x11)).unwrap();
    undo.undo();
    assert!(undo.can_redo());

    undo.push_overlay(SmartSectorSource::create(p2.path(), 16).unwrap())
        .unwrap();
    assert!(!undo.can_redo());
    assert_eq!(undo.layer_count(), 1);

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf[0], 1);
}

#[test]
fn multiple_layers_resolve_topmost() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    let p2 = TempPath::new("ov2");
    undo.push_overlay(SmartSectorSource::create(p1.path(), 16).unwrap())
        .unwrap();
    undo.write_sectors(1, &pattern(1, 0x11)).unwrap();
    undo.push_overlay(SmartSectorSource::create(p2.path(), 16).unwrap())
        .unwrap();
    undo.write_sectors(1, &pattern(1, 0x22)).unwrap();

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf, pattern(1, 0x22));

    undo.undo();
    undo.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf, pattern(1, 0x11));

    undo.undo();
    undo.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf[0], 1);
}

#[test]
fn top_layer_lookup_is_constant_index() {
    let base = MemSource::new(32);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    undo.push_overlay(SmartSectorSource::create(p1.path(), 32).unwrap())
        .unwrap();
    undo.write_sectors(8, &pattern(8, 0x55)).unwrap();
    assert_eq!(undo.top_layer_for_cluster(0), Some(1));
}

#[test]
fn named_layers_expose_undo_redo_labels() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    let p2 = TempPath::new("ov2");
    undo.push_named_overlay(
        "Punch in",
        SmartSectorSource::create(p1.path(), 16).unwrap(),
    )
    .unwrap();
    undo.write_sectors(1, &pattern(1, 0x11)).unwrap();
    undo.push_named_overlay(
        "Reverse track",
        SmartSectorSource::create(p2.path(), 16).unwrap(),
    )
    .unwrap();
    undo.write_sectors(1, &pattern(1, 0x22)).unwrap();

    assert_eq!(undo.undo_label(), Some("Reverse track"));
    assert_eq!(undo.redo_label(), None);
    assert_eq!(undo.undo_labels(), vec!["Reverse track", "Punch in"]);
    assert_eq!(undo.redo_labels(), Vec::<&str>::new());

    assert!(undo.undo());
    assert_eq!(undo.undo_label(), Some("Punch in"));
    assert_eq!(undo.redo_label(), Some("Reverse track"));
    assert_eq!(undo.undo_labels(), vec!["Punch in"]);
    assert_eq!(undo.redo_labels(), vec!["Reverse track"]);

    assert!(undo.undo());
    assert_eq!(undo.undo_label(), None);
    assert_eq!(undo.redo_label(), Some("Punch in"));
}

#[test]
fn push_named_overlay_discards_redo_names() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    let p2 = TempPath::new("ov2");
    let p3 = TempPath::new("ov3");
    undo.push_named_overlay("A", SmartSectorSource::create(p1.path(), 16).unwrap())
        .unwrap();
    undo.push_named_overlay("B", SmartSectorSource::create(p2.path(), 16).unwrap())
        .unwrap();
    undo.undo();
    undo.push_named_overlay("C", SmartSectorSource::create(p3.path(), 16).unwrap())
        .unwrap();

    assert_eq!(undo.undo_labels(), vec!["C", "A"]);
    assert_eq!(undo.redo_labels(), Vec::<&str>::new());
}

#[test]
fn set_active_navigates_stack() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    let p2 = TempPath::new("ov2");
    undo.push_named_overlay("A", SmartSectorSource::create(p1.path(), 16).unwrap())
        .unwrap();
    undo.write_sectors(1, &pattern(1, 0x11)).unwrap();
    undo.push_named_overlay("B", SmartSectorSource::create(p2.path(), 16).unwrap())
        .unwrap();
    undo.write_sectors(1, &pattern(1, 0x22)).unwrap();

    assert!(undo.set_active(0));
    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf[0], 1);

    assert!(undo.set_active(2));
    undo.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf, pattern(1, 0x22));

    assert!(!undo.set_active(3));
}
