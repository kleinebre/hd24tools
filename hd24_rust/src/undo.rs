//! Layered smart-image undo stack over a base [`SectorSource`].
//!
//! Overlays are sparse smart images. Reads consult a dense per-cluster map
//! (O(1)) to find the topmost active layer; unwritten clusters fall through to
//! the base. Writes apply cluster copy-on-write into the active overlay so
//! untouched sectors inside a touched cluster still resolve from lower layers.

use std::collections::HashSet;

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
    cluster_sectors: u32,
    cluster_count: usize,
    top_layer: Vec<u16>,
    top_entry: Vec<u32>,
    layer_touched: Vec<HashSet<u32>>,
    layer_meta: Vec<UndoLayerMeta>,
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
            cluster_sectors,
            cluster_count,
            top_layer: vec![BASE_LAYER; cluster_count],
            top_entry: vec![0; cluster_count],
            layer_touched: Vec::new(),
            layer_meta: Vec::new(),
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
        self.active > 0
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
        while self.layers.len() > self.active {
            self.layers.pop();
            self.layer_touched.pop();
            self.layer_meta.pop();
        }
        self.layers.push(layer);
        self.layer_touched.push(HashSet::new());
        self.layer_meta.push(UndoLayerMeta { name: name.into() });
        self.active = self.layers.len();
        Ok(())
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.active
            .checked_sub(1)
            .and_then(|i| self.layer_meta.get(i).map(|m| m.name.as_str()))
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.layer_meta.get(self.active).map(|m| m.name.as_str())
    }

    pub fn undo_labels(&self) -> Vec<&str> {
        (0..self.active)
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
        if self.active == 0 {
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
        if index > self.layers.len() {
            return false;
        }
        while self.active > index {
            if !self.undo() {
                return false;
            }
        }
        while self.active < index {
            if !self.redo() {
                return false;
            }
        }
        true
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
        "undo"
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
        if self.active > 0 {
            if let Some(layer) = self.layers.get_mut(self.active - 1) {
                layer.sync()?;
            }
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

#[cfg(test)]
mod tests;
