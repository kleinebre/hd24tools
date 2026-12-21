//! Layered smart-image undo stack over a base [`SectorSource`].
//!
//! Overlays are sparse smart images. Reads consult a dense per-cluster map
//! (O(1)) to find the topmost active layer; unwritten clusters fall through to
//! the base. Writes apply cluster copy-on-write into the active overlay so
//! untouched sectors inside a touched cluster still resolve from lower layers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::error::SectorError;
use crate::sector::{SECTOR_SIZE, SectorSource, buffer_sector_count, check_range};
use crate::smart::SmartSectorSource;

/// Base-layer index in [`UndoStackSource::top_layer`].
const BASE_LAYER: u16 = 0;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct UndoLayerMeta {
    name: String,
}

/// Layered undo stack implementing [`SectorSource`].
pub struct UndoStackSource<B: SectorSource> {
    base: B,
    layers: Vec<SmartSectorSource>,
    active: usize,
    baseline_layers: usize,
    cluster_sectors: u32,
    cluster_count: usize,
    top_layer: Vec<u16>,
    top_entry: Vec<u32>,
    layer_touched: Vec<HashSet<u32>>,
    layer_meta: Vec<UndoLayerMeta>,
    overlay_paths: Vec<Option<PathBuf>>,
    scratch: Vec<u8>,
}

impl<B: SectorSource> UndoStackSource<B> {
    /// Create an undo stack over `base` with no overlay layers.
    pub fn new(base: B, cluster_sectors: u32) -> Result<Self, SectorError> {
        if cluster_sectors == 0 {
            return Err(SectorError::InvalidSmartImage("cluster size is zero"));
        }
        let sector_count = base.sector_count();
        let cluster_count = cluster_count_for(sector_count, cluster_sectors);
        Ok(Self {
            base,
            layers: Vec::new(),
            active: 0,
            baseline_layers: 0,
            cluster_sectors,
            cluster_count,
            top_layer: vec![BASE_LAYER; cluster_count],
            top_entry: vec![0; cluster_count],
            layer_touched: Vec::new(),
            layer_meta: Vec::new(),
            overlay_paths: Vec::new(),
            scratch: vec![0u8; cluster_bytes(cluster_sectors)],
        })
    }

    /// Number of overlay layers (including inactive redo layers).
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// Number of active (visible) overlay layers.
    pub fn active_layers(&self) -> usize {
        self.active
    }

    pub fn can_undo(&self) -> bool {
        self.active > self.baseline_layers
    }

    pub fn can_redo(&self) -> bool {
        self.active < self.layers.len()
    }

    pub fn cluster_sectors(&self) -> u32 {
        self.cluster_sectors
    }

    pub fn cluster_count(&self) -> usize {
        self.cluster_count
    }

    pub fn has_pending_changes(&self) -> bool {
        self.layer_touched
            .iter()
            .take(self.active)
            .any(|t| !t.is_empty())
    }

    pub fn overlay_path(&self, layer: usize) -> Option<&Path> {
        self.overlay_paths.get(layer).and_then(|p| p.as_deref())
    }

    pub fn clear_history(&mut self) {
        self.layers.clear();
        self.active = 0;
        self.baseline_layers = 0;
        self.top_layer.fill(BASE_LAYER);
        self.top_entry.fill(0);
        self.layer_touched.clear();
        self.layer_meta.clear();
        self.overlay_paths.clear();
    }

    /// Topmost active layer for `cluster` (`0` = base).
    pub fn top_layer_for_cluster(&self, cluster: usize) -> Option<u16> {
        self.top_layer.get(cluster).copied()
    }

    pub fn touched_clusters(&self, layer: usize) -> Option<&HashSet<u32>> {
        self.layer_touched.get(layer)
    }

    pub fn base(&self) -> &B {
        &self.base
    }

    pub fn base_mut(&mut self) -> &mut B {
        &mut self.base
    }

    /// Push a new overlay layer. Discards redo layers above the active point.
    pub fn push_overlay(&mut self, layer: SmartSectorSource) -> Result<(), SectorError> {
        self.push_named_overlay("", layer)
    }

    /// Push a named overlay layer. Discards redo layers above the active point.
    pub fn push_named_overlay(
        &mut self,
        name: impl Into<String>,
        layer: SmartSectorSource,
    ) -> Result<(), SectorError> {
        self.validate_layer(&layer)?;
        self.discard_redo_layers();
        self.layers.push(layer);
        self.layer_touched.push(HashSet::new());
        self.layer_meta.push(UndoLayerMeta { name: name.into() });
        self.overlay_paths.push(None);
        self.active = self.layers.len();
        Ok(())
    }

    /// Push an overlay whose touched-cluster map is persisted beside it.
    pub fn push_persistent_overlay(
        &mut self,
        name: impl Into<String>,
        layer: SmartSectorSource,
        path: impl AsRef<Path>,
    ) -> Result<(), SectorError> {
        self.push_named_overlay(name, layer)?;
        let index = self.layers.len() - 1;
        self.overlay_paths[index] = Some(path.as_ref().to_path_buf());
        Ok(())
    }

    /// Create and push a new overlay for one edit.
    ///
    /// Cluster ownership maps stay in RAM only; the overlay files hold sector
    /// data and can be used to rebuild those maps when reopening an image.
    pub fn push_new_undo_layer(
        &mut self,
        base_path: impl AsRef<Path>,
        name: impl Into<String>,
    ) -> Result<(), SectorError> {
        self.discard_redo_layers();
        let layer = self.active;
        let path = default_undo_layer_path(base_path, layer);
        remove_overlay_files(&path);
        let total = u32::try_from(self.base.sector_count())
            .map_err(|_| SectorError::Unsupported("drive image exceeds 2 TiB"))?;
        let overlay = SmartSectorSource::create(&path, total)?;
        if let Err(error) = self.push_persistent_overlay(name, overlay, &path) {
            remove_overlay_files(&path);
            return Err(error);
        }
        Ok(())
    }

    /// Discard inactive redo layers and their overlay files.
    pub fn discard_redo_layers(&mut self) {
        while self.layers.len() > self.active {
            self.layers.pop();
            self.layer_touched.pop();
            self.layer_meta.pop();
            if let Some(path) = self.overlay_paths.pop().flatten() {
                remove_overlay_files(path);
            }
        }
    }

    /// Rename the topmost active overlay.
    pub fn rename_top_layer(&mut self, name: impl Into<String>) -> bool {
        let Some(index) = self.active.checked_sub(1) else {
            return false;
        };
        let Some(meta) = self.layer_meta.get_mut(index) else {
            return false;
        };
        meta.name = name.into();
        true
    }

    /// Restore a persisted touched-cluster map for the top overlay.
    pub fn restore_touched_clusters(
        &mut self,
        layer: usize,
        clusters: &[u32],
    ) -> Result<(), SectorError> {
        let touched = self
            .layer_touched
            .get_mut(layer)
            .ok_or(SectorError::InvalidSmartImage("undo layer missing"))?;
        for cluster in clusters {
            let cluster_usize = *cluster as usize;
            touched.insert(*cluster);
            if cluster_usize < self.top_layer.len() {
                self.top_layer[cluster_usize] = layer as u16 + 1;
                self.top_entry[cluster_usize] = 0;
            }
        }
        Ok(())
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.active
            .checked_sub(1)
            .filter(|_| self.can_undo())
            .and_then(|i| self.layer_meta.get(i).map(|m| m.name.as_str()))
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.layer_meta.get(self.active).map(|m| m.name.as_str())
    }

    pub fn undo_labels(&self) -> Vec<&str> {
        (self.baseline_layers..self.active)
            .rev()
            .filter_map(|i| self.layer_meta.get(i).map(|m| m.name.as_str()))
            .collect()
    }

    pub fn redo_labels(&self) -> Vec<&str> {
        (self.active..self.layer_meta.len())
            .filter_map(|i| self.layer_meta.get(i).map(|m| m.name.as_str()))
            .collect()
    }

    /// Undo the topmost active layer.
    pub fn undo(&mut self) -> bool {
        if !self.can_undo() {
            return false;
        }
        let layer_index = self.active - 1;
        let touched: Vec<u32> = self.layer_touched[layer_index].iter().copied().collect();
        for cluster in touched {
            let cluster_usize = cluster as usize;
            let (owner, entry) = self.resolve_below(layer_index, cluster_usize);
            if cluster_usize < self.top_layer.len() {
                self.top_layer[cluster_usize] = owner;
                self.top_entry[cluster_usize] = entry;
            }
        }
        self.active -= 1;
        true
    }

    /// Redo the next inactive layer.
    pub fn redo(&mut self) -> bool {
        if self.active >= self.layers.len() {
            return false;
        }
        let layer_index = self.active;
        let touched: Vec<u32> = self.layer_touched[layer_index].iter().copied().collect();
        for cluster in touched {
            let cluster_usize = cluster as usize;
            if cluster_usize < self.top_layer.len() {
                self.top_layer[cluster_usize] = layer_index as u16 + 1;
                // entry unknown/cached lazily; 0 means "ask layer" during reads.
                self.top_entry[cluster_usize] = 0;
            }
        }
        self.active += 1;
        true
    }

    /// Move active pointer to `index` (0..=layer_count), applying undo/redo steps.
    pub fn set_active(&mut self, index: usize) -> bool {
        let target = index.max(self.baseline_layers);
        if target > self.layers.len() {
            return false;
        }
        while self.active > target {
            if !self.undo() {
                return false;
            }
        }
        while self.active < target {
            if !self.redo() {
                return false;
            }
        }
        true
    }

    pub fn with_baseline_active<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<T, SectorError>,
    ) -> Result<T, SectorError> {
        let previous = self.active;
        if !self.set_active(self.baseline_layers) {
            return Err(SectorError::InvalidSmartImage(
                "baseline undo layer unavailable",
            ));
        }
        let result = operation(self);
        let result = match result {
            Ok(value) => self.sync().map(|_| value),
            Err(error) => Err(error),
        };
        if !self.set_active(previous) {
            return Err(SectorError::InvalidSmartImage(
                "cannot restore the active undo layer",
            ));
        }
        result
    }

    fn validate_layer(&self, layer: &SmartSectorSource) -> Result<(), SectorError> {
        if layer.header().cluster_sectors != self.cluster_sectors {
            return Err(SectorError::InvalidSmartImage(
                "overlay cluster size does not match undo stack",
            ));
        }
        if layer.sector_count() != self.base.sector_count() {
            return Err(SectorError::InvalidSmartImage(
                "overlay size does not match base image",
            ));
        }
        Ok(())
    }

    fn rebuild_top_maps(&mut self, top: usize) {
        self.top_layer.fill(BASE_LAYER);
        self.top_entry.fill(0);
        for (index, touched) in self.layer_touched.iter().enumerate().take(top) {
            for &cluster in touched {
                let cluster_usize = cluster as usize;
                if cluster_usize < self.top_layer.len() {
                    self.top_layer[cluster_usize] = index as u16 + 1;
                    self.top_entry[cluster_usize] = 0;
                }
            }
        }
    }

    fn resolve_below(&self, layer_index: usize, cluster: usize) -> (u16, u32) {
        let mut i = layer_index;
        while i > 0 {
            i -= 1;
            if self.layer_touched[i].contains(&(cluster as u32)) {
                return (i as u16 + 1, 0);
            }
        }
        (BASE_LAYER, 0)
    }

    fn source_for_cluster(&self, cluster: usize) -> u16 {
        self.top_layer.get(cluster).copied().unwrap_or(BASE_LAYER)
    }

    fn read_cluster_from_source(&mut self, source: u16, cluster: usize) -> Result<(), SectorError> {
        let start = cluster as u64 * self.cluster_sectors as u64;
        let bytes = self.cluster_io_bytes(cluster);
        let buf = &mut self.scratch[..bytes];
        if source == BASE_LAYER {
            self.base.read_sectors(start, buf)?;
        } else {
            let index = (source - 1) as usize;
            let layer = self
                .layers
                .get_mut(index)
                .ok_or(SectorError::InvalidSmartImage("undo layer missing"))?;
            layer.read_sectors(start, buf)?;
        }
        Ok(())
    }

    fn ensure_cluster_copied(&mut self, cluster: usize) -> Result<(), SectorError> {
        if self.active == 0 {
            return Err(SectorError::ReadOnly);
        }
        let active_index = self.active - 1;
        if self.layer_touched[active_index].contains(&(cluster as u32)) {
            return Ok(());
        }
        let source = self.source_for_cluster(cluster);
        self.read_cluster_from_source(source, cluster)?;
        // read_cluster_from_source filled scratch with resolved content.
        let start = cluster as u64 * self.cluster_sectors as u64;
        let bytes = self.cluster_io_bytes(cluster);
        let buf = &self.scratch[..bytes].to_vec();
        let layer = self
            .layers
            .get_mut(active_index)
            .ok_or(SectorError::InvalidSmartImage("undo layer missing"))?;
        layer.write_sectors(start, buf)?;
        self.layer_touched[active_index].insert(cluster as u32);
        self.top_layer[cluster] = active_index as u16 + 1;
        self.top_entry[cluster] = 0;
        Ok(())
    }

    fn cluster_io_bytes(&self, cluster: usize) -> usize {
        let start = cluster as u64 * self.cluster_sectors as u64;
        let remaining = self.base.sector_count().saturating_sub(start);
        let sectors = remaining.min(self.cluster_sectors as u64) as usize;
        sectors * SECTOR_SIZE
    }
}

impl<B: SectorSource> SectorSource for UndoStackSource<B> {
    fn sector_count(&self) -> u64 {
        self.base.sector_count()
    }

    fn is_writable(&self) -> bool {
        self.active > 0
            && self
                .layers
                .get(self.active - 1)
                .is_some_and(SectorSource::is_writable)
    }

    fn description(&self) -> &'static str {
        self.base.description()
    }

    fn read_sectors(&mut self, start: u64, buffer: &mut [u8]) -> Result<usize, SectorError> {
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;

        let cluster_sectors = self.cluster_sectors as u64;
        let mut done = 0u64;
        while done < count {
            let sector = start + done;
            let cluster = (sector / cluster_sectors) as usize;
            let offset = sector % cluster_sectors;
            let chunk = (cluster_sectors - offset).min(count - done);
            let begin = (done as usize) * SECTOR_SIZE;
            let end = begin + (chunk as usize) * SECTOR_SIZE;
            let destination = &mut buffer[begin..end];

            let owner = self.source_for_cluster(cluster);
            if owner == BASE_LAYER {
                self.base.read_sectors(sector, destination)?;
            } else {
                let index = (owner - 1) as usize;
                let layer = self
                    .layers
                    .get_mut(index)
                    .ok_or(SectorError::InvalidSmartImage("undo layer missing"))?;
                // Overlay semantic: if cluster not allocated in owner, defer below.
                // We only map owned clusters, but be defensive.
                layer.read_sectors(sector, destination)?;
            }
            done += chunk;
        }
        Ok(count as usize)
    }

    fn write_sectors(&mut self, start: u64, buffer: &[u8]) -> Result<usize, SectorError> {
        if self.active == 0 {
            return Err(SectorError::ReadOnly);
        }
        let count = buffer_sector_count(buffer.len())?;
        check_range(start, count, self.sector_count())?;

        let cluster_sectors = self.cluster_sectors as u64;
        let mut done = 0u64;
        while done < count {
            let sector = start + done;
            let cluster = (sector / cluster_sectors) as usize;
            let offset = sector % cluster_sectors;
            let chunk = (cluster_sectors - offset).min(count - done);
            let begin = (done as usize) * SECTOR_SIZE;
            let end = begin + (chunk as usize) * SECTOR_SIZE;

            self.ensure_cluster_copied(cluster)?;

            let active_index = self.active - 1;
            let layer = self
                .layers
                .get_mut(active_index)
                .ok_or(SectorError::InvalidSmartImage("undo layer missing"))?;
            layer.write_sectors(sector, &buffer[begin..end])?;
            done += chunk;
        }
        Ok(count as usize)
    }

    fn sync(&mut self) -> Result<(), SectorError> {
        if let Some(index) = self.active.checked_sub(1)
            && let Some(layer) = self.layers.get_mut(index)
        {
            layer.sync()?;
        }
        Ok(())
    }
}

fn cluster_count_for(sector_count: u64, cluster_sectors: u32) -> usize {
    if sector_count == 0 {
        return 0;
    }
    let cluster_sectors = cluster_sectors as u64;
    sector_count.div_ceil(cluster_sectors) as usize
}

fn cluster_bytes(cluster_sectors: u32) -> usize {
    cluster_sectors as usize * SECTOR_SIZE
}

/// Default overlay sidecar path for a base image/device path.
pub fn default_overlay_path(base: impl AsRef<Path>) -> PathBuf {
    let base = base.as_ref();
    let mut os = base.as_os_str().to_os_string();
    os.push(".undo.h24");
    PathBuf::from(os)
}

/// Overlay file for `layer` of the in-RAM undo stack.
///
/// Layer zero uses the default sidecar; later layers use numbered sidecars.
pub fn default_undo_layer_path(base: impl AsRef<Path>, layer: usize) -> PathBuf {
    if layer == 0 {
        return default_overlay_path(base);
    }
    let base = base.as_ref();
    let mut os = base.as_os_str().to_os_string();
    os.push(format!(".undo.{layer}.h24"));
    PathBuf::from(os)
}

fn remove_overlay_files(path: impl AsRef<Path>) {
    let path = path.as_ref();
    let _ = std::fs::remove_file(path);
    let mut meta = path.as_os_str().to_os_string();
    meta.push(".meta");
    let _ = std::fs::remove_file(PathBuf::from(meta));
}

pub(crate) fn remove_all_overlay_files(base: impl AsRef<Path>) {
    let base = base.as_ref();
    remove_overlay_files(default_overlay_path(base));
    for layer in 1.. {
        let path = default_undo_layer_path(base, layer);
        if !path.exists() {
            break;
        }
        remove_overlay_files(path);
    }
}

pub fn overlay_has_pending_changes(path: impl AsRef<Path>) -> Result<bool, SectorError> {
    let path = path.as_ref();
    let overlay_path = default_overlay_path(path);
    if !overlay_path.exists() {
        return Ok(false);
    }
    let mut overlay = SmartSectorSource::open_read_only(&overlay_path)?;
    let clusters = overlay.allocated_clusters()?;
    if clusters.is_empty() {
        return Ok(false);
    }
    if clusters.iter().any(|cluster| *cluster != 0) {
        return Ok(true);
    }
    // Only cluster 0 allocated: sentinel vs real edit.
    let base = open_base_read_write_quiet(path)?;
    let bytes = cluster0_io_bytes(base.sector_count(), overlay.header().cluster_sectors);
    Ok(!cluster0_is_zero(&mut overlay, bytes)?)
}

fn open_base_read_write_quiet(
    path: &Path,
) -> Result<Box<dyn crate::sector::SectorSource>, SectorError> {
    let is_smart = crate::is_smart_image(path)?;
    let base: Box<dyn crate::sector::SectorSource> = if is_smart {
        Box::new(SmartSectorSource::open_read_only(path)?)
    } else {
        Box::new(crate::raw::RawSectorSource::open_read_only(path)?)
    };
    Ok(base)
}

fn open_base_read_write(path: &Path) -> Result<Box<dyn crate::sector::SectorSource>, SectorError> {
    let is_smart = crate::is_smart_image(path)?;
    let base: Box<dyn crate::sector::SectorSource> = if is_smart {
        Box::new(SmartSectorSource::open_read_write(path)?)
    } else {
        Box::new(crate::raw::RawSectorSource::open_read_write(path)?)
    };
    Ok(base)
}

pub fn flatten_to_base(
    undo: &mut UndoStackSource<Box<dyn crate::sector::SectorSource>>,
    path: impl AsRef<Path>,
) -> Result<(), SectorError> {
    flatten_to_base_with_progress(undo, path, &mut |_percent| {})
}

/// Flatten the undo stack into the base image, reporting 0-100 percent progress.
pub fn flatten_to_base_with_progress(
    undo: &mut UndoStackSource<Box<dyn crate::sector::SectorSource>>,
    path: impl AsRef<Path>,
    progress: &mut dyn FnMut(u8),
) -> Result<(), SectorError> {
    let path = path.as_ref();
    if undo.has_pending_changes() {
        let mut base = open_base_read_write(path)?;
        let mut touched = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for layer in 0..undo.active {
            if let Some(clusters) = undo.touched_clusters(layer) {
                for cluster in clusters {
                    if seen.insert(*cluster) {
                        touched.push(*cluster);
                    }
                }
            }
        }
        touched.sort_unstable();
        let divisor = touched.len().max(1);
        let mut buf = vec![0u8; cluster_bytes(undo.cluster_sectors)];
        for (index, cluster) in touched.into_iter().enumerate() {
            let percent = u8::try_from(index.saturating_mul(100) / divisor).unwrap_or(100);
            progress(percent.min(100));
            let cluster_usize = cluster as usize;
            let start = cluster as u64 * undo.cluster_sectors as u64;
            let bytes = undo.cluster_io_bytes(cluster_usize);
            undo.read_sectors(start, &mut buf[..bytes])?;
            base.write_sectors(start, &buf[..bytes])?;
        }
        base.sync()?;
    }
    for index in 0..undo.overlay_paths.len() {
        if let Some(path) = undo.overlay_paths.get(index).and_then(|p| p.as_ref()) {
            remove_overlay_files(path);
        }
    }
    remove_all_overlay_files(path);
    undo.clear_history();
    progress(100);
    Ok(())
}

pub fn discard_overlay(
    undo: &mut UndoStackSource<Box<dyn crate::sector::SectorSource>>,
    path: impl AsRef<Path>,
) -> Result<(), SectorError> {
    let path = path.as_ref();
    for index in 0..undo.overlay_paths.len() {
        if let Some(path) = undo.overlay_paths.get(index).and_then(|p| p.as_ref()) {
            remove_overlay_files(path);
        }
    }
    remove_all_overlay_files(path);
    undo.clear_history();
    Ok(())
}

fn read_overlay_clusters(
    overlay: &mut SmartSectorSource,
    base: &mut Box<dyn crate::sector::SectorSource>,
    cluster_sectors: u32,
) -> Result<Vec<u32>, SectorError> {
    let mut clusters = overlay.allocated_clusters()?;
    if clusters.is_empty() {
        return Ok(clusters);
    }
    let bytes = cluster0_io_bytes(base.sector_count(), cluster_sectors);
    let has_nonzero = clusters.iter().any(|cluster| *cluster != 0);
    if !has_nonzero {
        // Only cluster 0 is allocated. Could be create() sentinel or a real cluster-0 edit.
        if cluster0_is_zero(overlay, bytes)? {
            return Ok(Vec::new());
        }
        return Ok(clusters);
    }
    // Nonzero clusters allocated => cluster 0 was allocated as sentinel by smart-image format.
    // Include cluster 0 only if it was also genuinely touched (content is no longer zero).
    if clusters.first().copied() == Some(0) && cluster0_is_zero(overlay, bytes)? {
        clusters.retain(|cluster| *cluster != 0);
    }
    Ok(clusters)
}

fn cluster0_io_bytes(sector_count: u64, cluster_sectors: u32) -> usize {
    let sectors = sector_count.min(cluster_sectors as u64) as usize;
    sectors * SECTOR_SIZE
}

fn cluster0_is_zero(overlay: &mut SmartSectorSource, bytes: usize) -> Result<bool, SectorError> {
    if bytes == 0 {
        return Ok(true);
    }
    let mut ov = vec![0u8; bytes];
    overlay.read_sectors(0, &mut ov)?;
    Ok(ov.iter().all(|byte| *byte == 0))
}

/// Open `base` and wrap it as an undo stack.
///
/// - Base is bottom layer (never written by undoable edits).
/// - Existing overlay sidecar (`<base>.undo.h24`) is loaded as top layer when present.
/// - In [`crate::OpenMode::ReadWrite`], an overlay sidecar is created when missing so writes are
///   routed to the top overlay instead of mutating base.
/// - In [`crate::OpenMode::ReadOnly`], no overlay is created; existing overlay is opened read-only.
pub fn open_undo_sector_source(
    path: impl AsRef<Path>,
    mode: crate::OpenMode,
) -> Result<Box<dyn crate::sector::SectorSource>, SectorError> {
    Ok(Box::new(open_undo_stack(path, mode)?))
}

/// Open `path` as a typed undo stack so callers can inspect or change history.
pub fn open_undo_stack(
    path: impl AsRef<Path>,
    mode: crate::OpenMode,
) -> Result<UndoStackSource<Box<dyn crate::sector::SectorSource>>, SectorError> {
    let path = path.as_ref();
    if crate::is_character_device(path) {
        return Err(SectorError::Unsupported("character device"));
    }
    match open_undo_stack_once(path, mode) {
        Err(error) if crate::should_retry_read_only(mode, &error) => {
            open_undo_stack_once(path, crate::OpenMode::ReadOnly)
        }
        result => result,
    }
}

/// Reopen `path` while preserving the history held in `existing`.
///
/// Overlay files are reopened from disk; layer names, ordering, active point and
/// touched-cluster maps are carried over from `existing` so a fresh source view
/// does not silently drop the undo stack.
pub fn reopen_undo_stack(
    path: impl AsRef<Path>,
    mode: crate::OpenMode,
    mut existing: UndoStackSource<Box<dyn crate::sector::SectorSource>>,
) -> Result<UndoStackSource<Box<dyn crate::sector::SectorSource>>, SectorError> {
    fork_undo_stack(path, mode, &mut existing)
}

/// Create an independent source view with the same undo history as `existing`.
///
/// The existing stack stays usable. Overlay files are reopened from disk after
/// syncing, so the fork sees the same layer data and metadata.
pub fn fork_undo_stack(
    path: impl AsRef<Path>,
    mode: crate::OpenMode,
    existing: &mut UndoStackSource<Box<dyn crate::sector::SectorSource>>,
) -> Result<UndoStackSource<Box<dyn crate::sector::SectorSource>>, SectorError> {
    existing.sync()?;
    let mut reopened = open_undo_stack(path, mode)?;
    if existing.layers.is_empty() {
        return Ok(reopened);
    }
    let mut layers = Vec::with_capacity(existing.layers.len());
    for overlay_path in &existing.overlay_paths {
        let Some(overlay_path) = overlay_path else {
            return Err(SectorError::InvalidSmartImage("undo layer has no overlay"));
        };
        let layer = match mode {
            crate::OpenMode::ReadOnly => SmartSectorSource::open_read_only(overlay_path)?,
            crate::OpenMode::ReadWrite => SmartSectorSource::open_read_write(overlay_path)?,
        };
        layers.push(layer);
    }
    reopened.layers = layers;
    reopened.layer_touched = existing.layer_touched.clone();
    reopened.layer_meta = existing.layer_meta.clone();
    reopened.overlay_paths = existing.overlay_paths.clone();
    reopened.baseline_layers = existing.baseline_layers;
    reopened.active = existing
        .active
        .clamp(reopened.baseline_layers, reopened.layers.len());
    reopened.rebuild_top_maps(reopened.active);
    Ok(reopened)
}

fn open_undo_stack_once(
    path: &Path,
    mode: crate::OpenMode,
) -> Result<UndoStackSource<Box<dyn crate::sector::SectorSource>>, SectorError> {
    let is_smart = crate::is_smart_image(path)?;
    if mode == crate::OpenMode::ReadWrite {
        if is_smart {
            let _ = SmartSectorSource::open_read_write(path)?;
        } else {
            let _ = crate::raw::RawSectorSource::open_read_write(path)?;
        }
    }
    let base: Box<dyn crate::sector::SectorSource> = if is_smart {
        Box::new(SmartSectorSource::open_read_only(path)?)
    } else {
        Box::new(crate::raw::RawSectorSource::open_read_only(path)?)
    };
    let sector_count = base.sector_count();
    let mut undo = UndoStackSource::new(base, crate::smart::DEFAULT_CLUSTER_SECTORS)?;
    let overlay_path = default_overlay_path(path);
    if overlay_path.exists() {
        let mut overlay = match mode {
            crate::OpenMode::ReadOnly => SmartSectorSource::open_read_only(&overlay_path)?,
            crate::OpenMode::ReadWrite => SmartSectorSource::open_read_write(&overlay_path)?,
        };
        let clusters = read_overlay_clusters(&mut overlay, &mut undo.base, undo.cluster_sectors)?;
        undo.push_persistent_overlay("session", overlay, &overlay_path)?;
        undo.baseline_layers = 1;
        undo.restore_touched_clusters(0, &clusters)?;
    } else if mode == crate::OpenMode::ReadWrite {
        let total = u32::try_from(sector_count)
            .map_err(|_| SectorError::Unsupported("drive image exceeds 2 TiB"))?;
        let overlay = SmartSectorSource::create(&overlay_path, total)?;
        undo.push_persistent_overlay("session", overlay, &overlay_path)?;
        undo.baseline_layers = 1;
    }
    Ok(undo)
}

#[cfg(test)]
mod tests;
