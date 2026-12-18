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

fn make_base_image(prefix: &str, sector_count: u64) -> (TempPath, crate::raw::RawSectorSource) {
    let path = TempPath::new(prefix);
    let mut src = crate::raw::RawSectorSource::create(path.path(), sector_count, false).unwrap();
    for sector in 0..sector_count {
        src.write_sectors(sector, &pattern(sector, 0)).unwrap();
    }
    (path, src)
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

#[test]
fn undo_stack_wraps_drive_image_base_and_keeps_base_untouched() {
    let overlay_path = TempPath::new("overlay");
    let sector_count = 8192u64;
    let (base_path, mut base) = make_base_image("base", sector_count);

    let original = pattern(7, 0x10);
    base.write_sectors(7, &original).unwrap();
    let untouched = pattern(5000, 0x20);
    base.write_sectors(5000, &untouched).unwrap();
    base.sync().unwrap();
    drop(base);

    let base: Box<dyn crate::sector::SectorSource> = Box::new(
        crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap(),
    );
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    undo.push_overlay(SmartSectorSource::create(overlay_path.path(), sector_count as u32).unwrap())
        .unwrap();

    let edited = pattern(7, 0xEE);
    undo.write_sectors(7, &edited).unwrap();

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(7, &mut buf).unwrap();
    assert_eq!(buf, edited);
    undo.read_sectors(5000, &mut buf).unwrap();
    assert_eq!(buf, untouched);

    let mut reopened = crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap();
    reopened.read_sectors(7, &mut buf).unwrap();
    assert_eq!(buf, original);
    reopened.read_sectors(5000, &mut buf).unwrap();
    assert_eq!(buf, untouched);
}

#[test]
fn undo_stack_contains_any_sector_source_as_base() {
    let base: Box<dyn SectorSource> = Box::new(MemSource::new(16));
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p = TempPath::new("ov");
    undo.push_overlay(SmartSectorSource::create(p.path(), 16).unwrap())
        .unwrap();

    undo.write_sectors(0, &pattern(0, 0x5A)).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(0, &mut buf).unwrap();
    assert_eq!(buf, pattern(0, 0x5A));
}

#[test]
fn cluster_lookup_table_reports_topmost_layer_for_touched_cluster() {
    let base = MemSource::new(8192);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p1 = TempPath::new("ov1");
    let p2 = TempPath::new("ov2");
    undo.push_overlay(SmartSectorSource::create(p1.path(), 8192).unwrap())
        .unwrap();
    undo.write_sectors(0, &pattern(0, 0x11)).unwrap();
    undo.push_overlay(SmartSectorSource::create(p2.path(), 8192).unwrap())
        .unwrap();
    undo.write_sectors(0, &pattern(0, 0x22)).unwrap();

    let touched_cluster = 0usize;
    let untouched_cluster = 1usize;
    assert_eq!(undo.top_layer_for_cluster(touched_cluster), Some(2));
    assert_eq!(undo.top_layer_for_cluster(untouched_cluster), Some(0));
}

#[test]
fn read_only_base_can_be_wrapped_and_edited_through_overlay() {
    let overlay_path = TempPath::new("overlay");
    let sector_count = 16u64;
    let (base_path, mut base) = make_base_image("base", sector_count);
    base.write_sectors(3, &pattern(3, 0x33)).unwrap();
    drop(base);

    let mut undo = UndoStackSource::new(
        crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap(),
        crate::smart::DEFAULT_CLUSTER_SECTORS,
    )
    .unwrap();
    assert!(!undo.is_writable());
    undo.push_overlay(SmartSectorSource::create(overlay_path.path(), sector_count as u32).unwrap())
        .unwrap();
    assert!(undo.is_writable());

    undo.write_sectors(3, &pattern(3, 0x44)).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(3, &mut buf).unwrap();
    assert_eq!(buf, pattern(3, 0x44));
}

#[test]
fn undo_stack_routes_all_sector_operations_through_stack_view() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    let p = TempPath::new("ov");
    undo.push_overlay(SmartSectorSource::create(p.path(), 16).unwrap())
        .unwrap();

    assert_eq!(undo.sector_count(), 16);
    assert_eq!(undo.description(), "mem");
    assert!(undo.is_writable());

    let written = pattern(9, 0x99);
    undo.write_sectors(9, &written).unwrap();
    undo.sync().unwrap();

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(9, &mut buf).unwrap();
    assert_eq!(buf, written);
}

#[test]
fn open_undo_sector_source_is_drop_in_and_creates_overlay_sidecar() {
    let (base_path, mut base) = make_base_image("base", 16);
    base.write_sectors(2, &pattern(2, 0x22)).unwrap();
    drop(base);

    let mut src = crate::open_sector_source(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    let edited = pattern(2, 0xAA);
    src.write_sectors(2, &edited).unwrap();
    src.sync().unwrap();
    drop(src);

    let overlay = crate::default_overlay_path(base_path.path());
    assert!(overlay.exists());

    let mut reopened =
        crate::open_sector_source(base_path.path(), crate::OpenMode::ReadOnly).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    reopened.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, edited);

    let mut plain =
        crate::open_sector_source_plain(base_path.path(), crate::OpenMode::ReadOnly).unwrap();
    plain.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2, 0x22));

    let _ = std::fs::remove_file(&overlay);
    let _ = std::fs::remove_file(format!("{}.meta", overlay.display()));
}

struct SidecarCleanup(PathBuf);

impl Drop for SidecarCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let mut meta = self.0.as_os_str().to_os_string();
        meta.push(".meta");
        let _ = fs::remove_file(PathBuf::from(meta));
    }
}

#[test]
fn rename_top_layer_updates_undo_label() {
    let base = MemSource::new(16);
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();
    assert!(!undo.rename_top_layer("Reverse audio"));

    let overlay = SmartSectorSource::create(TempPath::new("rename_ov").path(), 16).unwrap();
    undo.push_overlay(overlay).unwrap();
    assert!(undo.rename_top_layer("Reverse audio"));
    assert_eq!(undo.undo_label(), Some("Reverse audio"));
}

#[test]
fn undo_clears_persisted_touched_clusters() {
    let (base_path, _) = make_base_image("clear_meta", 16);
    let overlay_path = default_overlay_path(base_path.path());
    let _cleanup = SidecarCleanup(overlay_path.clone());

    let mut undo = crate::open_undo_stack(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    undo.write_sectors(3, &pattern(3, 0xAA)).unwrap();
    undo.sync().unwrap();
    assert!(
        !read_overlay_meta(overlay_meta_path(&overlay_path))
            .unwrap()
            .is_empty()
    );

    assert!(undo.undo());
    undo.sync().unwrap();
    assert!(
        read_overlay_meta(overlay_meta_path(&overlay_path))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn pending_changes_false_for_empty_rw_session() {
    let (base_path, _) = make_base_image("pending_empty", 16);
    let overlay_path = default_overlay_path(base_path.path());
    let _cleanup = SidecarCleanup(overlay_path.clone());
    let undo = crate::open_undo_stack(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    assert!(!undo.has_pending_changes());
}

#[test]
fn pending_changes_true_after_write() {
    let (base_path, _) = make_base_image("pending_write", 16);
    let overlay_path = default_overlay_path(base_path.path());
    let _cleanup = SidecarCleanup(overlay_path.clone());
    let mut undo = crate::open_undo_stack(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    undo.write_sectors(1, &pattern(1, 0xAA)).unwrap();
    assert!(undo.has_pending_changes());
}

#[test]
fn flatten_writes_visible_state_to_base_and_clears_pending() {
    let (base_path, mut base) = make_base_image("flatten", 16);
    base.write_sectors(2, &pattern(2, 0x22)).unwrap();
    drop(base);
    let overlay_path = default_overlay_path(base_path.path());
    let _cleanup = SidecarCleanup(overlay_path.clone());

    let mut undo = crate::open_undo_stack(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    undo.write_sectors(2, &pattern(2, 0xCC)).unwrap();
    undo.sync().unwrap();
    crate::undo::flatten_to_base(&mut undo, base_path.path()).unwrap();

    let mut reopened = crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    reopened.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2, 0xCC));
    assert!(!undo.has_pending_changes());
    assert!(!overlay_path.exists());
}

#[test]
fn flatten_after_undo_keeps_base_and_clears_pending() {
    let (base_path, mut base) = make_base_image("flatten_undo", 16);
    base.write_sectors(2, &pattern(2, 0x22)).unwrap();
    drop(base);
    let overlay_path = default_overlay_path(base_path.path());
    let _cleanup = SidecarCleanup(overlay_path.clone());

    let mut undo = crate::open_undo_stack(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    undo.write_sectors(2, &pattern(2, 0xCC)).unwrap();
    assert!(undo.undo());
    assert!(!undo.has_pending_changes());
    crate::undo::flatten_to_base(&mut undo, base_path.path()).unwrap();

    let mut reopened = crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    reopened.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2, 0x22));
    assert!(!undo.has_pending_changes());
    assert!(!overlay_path.exists());
}

#[test]
fn discard_changes_removes_overlay_and_restores_base_view() {
    let (base_path, mut base) = make_base_image("discard", 16);
    base.write_sectors(2, &pattern(2, 0x22)).unwrap();
    drop(base);
    let overlay_path = default_overlay_path(base_path.path());
    let _cleanup = SidecarCleanup(overlay_path.clone());

    let mut undo = crate::open_undo_stack(base_path.path(), crate::OpenMode::ReadWrite).unwrap();
    undo.write_sectors(2, &pattern(2, 0xCC)).unwrap();
    undo.sync().unwrap();
    crate::undo::discard_overlay(&mut undo, base_path.path()).unwrap();

    let mut buf = [0u8; SECTOR_SIZE];
    undo.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2, 0x22));

    let mut reopened = crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap();
    reopened.read_sectors(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2, 0x22));
    assert!(!undo.has_pending_changes());
    assert!(!overlay_path.exists());
}

#[test]
fn discarded_redo_overlays_do_not_leave_files_behind() {
    let (base_path, mut base) = make_base_image("redo_cleanup", 16);
    base.write_sectors(1, &pattern(1, 0x11)).unwrap();
    base.sync().unwrap();
    drop(base);

    let overlay_a = TempPath::new("redo_cleanup_a");
    let overlay_b = TempPath::new("redo_cleanup_b");
    let meta_a = overlay_meta_path(overlay_a.path());
    let meta_b = overlay_meta_path(overlay_b.path());
    let _meta_cleanup_a = SidecarCleanup(meta_a.clone());
    let _meta_cleanup_b = SidecarCleanup(meta_b.clone());

    let base_src: Box<dyn crate::sector::SectorSource> = Box::new(
        crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap(),
    );
    let mut undo = UndoStackSource::new(base_src, crate::smart::DEFAULT_CLUSTER_SECTORS).unwrap();

    undo.push_persistent_overlay(
        "action-a",
        SmartSectorSource::create(overlay_a.path(), 16).unwrap(),
        overlay_a.path(),
    )
    .unwrap();
    undo.write_sectors(1, &pattern(1, 0xAA)).unwrap();
    undo.sync().unwrap();
    assert!(overlay_a.path().exists());

    assert!(undo.undo());

    undo.push_persistent_overlay(
        "action-b",
        SmartSectorSource::create(overlay_b.path(), 16).unwrap(),
        overlay_b.path(),
    )
    .unwrap();
    undo.write_sectors(1, &pattern(1, 0xBB)).unwrap();
    undo.sync().unwrap();
    assert!(overlay_b.path().exists());

    assert!(undo.undo());
    assert!(undo.redo());
    assert!(undo.undo());

    let overlay_c = TempPath::new("redo_cleanup_c");
    let meta_c = overlay_meta_path(overlay_c.path());
    let _meta_cleanup_c = SidecarCleanup(meta_c.clone());
    undo.push_persistent_overlay(
        "action-c",
        SmartSectorSource::create(overlay_c.path(), 16).unwrap(),
        overlay_c.path(),
    )
    .unwrap();
    undo.write_sectors(1, &pattern(1, 0xCC)).unwrap();
    undo.sync().unwrap();
    assert!(overlay_c.path().exists());

    crate::undo::flatten_to_base(&mut undo, base_path.path()).unwrap();

    let mut reopened = crate::raw::RawSectorSource::open_read_only(base_path.path()).unwrap();
    let mut buf = [0u8; SECTOR_SIZE];
    reopened.read_sectors(1, &mut buf).unwrap();
    assert_eq!(buf, pattern(1, 0xCC));

    assert!(!overlay_a.path().exists());
    assert!(!meta_a.exists());
    assert!(!overlay_b.path().exists());
    assert!(!meta_b.exists());
    assert!(!overlay_c.path().exists());
    assert!(!meta_c.exists());
}
