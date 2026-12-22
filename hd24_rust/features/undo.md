# Undo (layered smart images)

## Idea
Destructive edit operations (cut/copy/paste/fade in/fade out, etc.) should be undoable without rewriting the original image.

- Use a **smart drive image** (`SMARTIMG`, sparse/clustered) as an overlay layer on top of the previous image.
- **Write** operations from an edit go to the topmost overlay image only (never mutate the base image).
- **Read**: if a sector/cluster is allocated in the overlay, read it there; if not, fall through to the layer below (eventually the base image).
- Each edit (or edit group) can push a new overlay, forming an **undo stack**; undo = drop top overlay, redo = reapply.

This matches the existing smart-image semantics: unallocated clusters read as zero in a standalone image, but in a layered reader "unallocated" means "defer to lower layer" (not "zero").

## Terminology / usage model
- **Bottom** of stack = original drive image/device (base `SectorSource`, e.g. `example.h24`). It is never written by undoable edits.
- **Top** of stack = last created undo-level smart image overlay; this is where new writes go.
- On open, wrap the original source in `UndoStackSource` and appoint the original as base layer. All sector/drive operations then go through `UndoStackSource` (it is used wherever the original source would be used).
- To make an undoable change: create a new sparse smart image and push it as top overlay. Writes apply to that overlay (cluster COW); reads resolve via an O(1) per-cluster lookup table to the topmost layer containing the cluster, falling back to base when no overlay owns it.

## Implemented drop-in open behavior

- `open_sector_source(path, mode)` is now the drop-in opener. It returns a `Box<dyn SectorSource>` whose base is the original image/device and whose writable changes land in a smart-image overlay sidecar, leaving the original untouched.
- `default_overlay_path(base)` appends `.undo.h24` for layer 0; `default_undo_layer_path(base, n)` appends `.undo.n.h24` for later layers. Each overlay is a normal sparse smart image (`SMARTIMG`); no separate metadata file is used.
- `open_undo_sector_source(path, mode)` builds the stack explicitly. In `ReadWrite`, it verifies the base can be opened read-write (to preserve permission/read-only fallback), then opens the base read-only so undoable edits cannot mutate it. It creates the overlay sidecar when missing. If an overlay already exists, it is opened and its touched-cluster map is rebuilt in RAM from the smart-image allocation table (cluster 0 is treated as owned only when its contents are no longer all-zero; the smart-image format reserves cluster 0 as a zero-filled allocation sentinel). Comparing cluster 0 against the base is incorrect: a fresh overlay over an FST-bearing base differs from the base but must not shadow it. `ReadOnly` opens the base and any existing overlay read-only; it does not create an overlay.
- `open_sector_source_plain(path, mode)` is the escape hatch with the old raw/smart direct behavior. Header files use it because they are metadata sidecars, not drive images; drive/image reads and writes use the drop-in opener so overlay edits remain visible.
- `UndoStackSource::description()` delegates to the base description (for example `raw` or `smart`) so callers cannot distinguish the wrapped source by description.
- Undo/redo touched-cluster maps are kept in RAM for the session (one map per layer, not persisted as undo history across sessions). Overlay data remains in `.undo.h24` plus numbered `.undo.N.h24` sidecars; reopening rebuilds the active touched map from allocated clusters.
- Character devices are still rejected and read-only retry behavior is preserved. Stale sidecars can affect later opens; tools that need the original bytes must use `open_sector_source_plain`. Tests must create their own drive images and remove the base image plus its `.undo.h24` sidecar, rather than relying on checked-in images or overlays left by an earlier run. Header-only fixtures are for metadata parsing only.

## Smart image creation cost (measured)
Measured in `hd24_rust` (debug build, local machine, 2026-12-16) by timing `create_smart_hd24_image(MIN_TOTAL_SECTORS)`:

- **~10 ms** (10 ms observed)

Reason (from `hd24_rust/src/smart.rs` / `src/format.rs`, mirrors C++ `src/lib/hd24driveimage.cpp::initimage`):
- Writes 1 header sector + 8192 allocation-table sectors (zeroed) = 8193 sectors (~4 MiB).
- Reserves cluster 0 (4096 sectors, 2 MiB) and writes FST metadata sectors.
- Total actual data written ~6 MiB; fixed/constant cost, **no full-image preallocation** (logically sparse, though header+alloc table+first cluster are materialized).

Implication: creating a new overlay per edit is cheap (milliseconds), so overlay creation is not a performance concern; IO cost will be dominated by the edited audio data written into the overlay.

## Real-time read/write access (O(1) layer lookup)

Linear scan through N overlay layers per read is too slow for playback. The overlay granularity is the smart-image **cluster** (default 4096 sectors = 2 MiB; `sector / cluster_sectors` gives cluster index), so lookup is per cluster.

### Core structure
- `base`: read-only base image (raw/smart/device).
- `layers[0..n]`: sparse smart-image overlays in stack order.
- `active`: number of layers currently visible (supports redo by keeping inactive layers above `active`).
- `top_layer: Vec<u16>` (len = `cluster_count`): topmost active layer owning cluster, `0 = base`. Dense array indexed by cluster => **O(1) read lookup**.
- `top_entry: Vec<u32>` (optional, same len): cached smart-image allocation entry/container location for that cluster in `top_layer` to avoid per-read alloc-table file IO. 160 GB => ~76k clusters (~0.6 MiB for both arrays); 2 TiB => ~1M clusters (~6 MiB).
- `layer_touched: Vec<BitSet|Roaring|sorted Vec<u32>>>` per layer: clusters allocated by that layer (for undo/redo iteration).

`cluster_count` comes from image geometry (`last_sector+1` / `cluster_sectors`).

### Read path (real-time)
1. `c = sector / cluster_sectors` (integer). O(1).
2. `l = top_layer[c]`. O(1).
3. If `l == 0` read from base; else read from `layers[l-1]` (using cached entry / normal smart-image read). No layer scan.

### Write path (during an edit)
Edits write only to the current top active overlay (`layers[active]`, created on first write of an edit group):
1. `c = sector / cluster_sectors`.
2. Ensure cluster allocated in overlay (normal smart-image alloc); record `layer_touched[active].set(c)`.
3. `top_layer[c] = active+1`; update `top_entry[c]`.
4. Write sector data to overlay. O(1) per touched cluster (plus file IO).

Copy-on-write is cluster-sized (2 MiB), same as smart-image semantics.

### Undo / redo
Undo/redo is a UI action (not real-time), so work proportional to touched clusters is acceptable.

- **Undo** (`active -> active-1`): for each cluster `c` in `layer_touched[active-1]`, recompute `top_layer[c]`/`top_entry[c]` = highest active layer below that owns `c`, else base. Then `active -= 1`. Overlay file may be kept for redo.
- **Redo** (`active -> active+1`): for each cluster `c` in `layer_touched[active]`, set `top_layer[c]=active+1`, `top_entry[c]` to that layer's entry. Then `active += 1`.
- **New edit after undo**: discard/forget redo layers above `active` (and their touched sets) before pushing a new overlay; this invalidates redo history.

Optimization (if undo needs to be O(touched) without scanning down): keep a small per-cluster history stack only for clusters owned by >=2 active layers (`HashMap<u32, SmallVec<u16>>`); most clusters are touched once, so memory stays small. The dense `top_layer` still serves reads.

### Notes
- Forked/reopened stacks rebuild `top_layer` from `0..active` only: inactive redo layers are hidden from reads until redo, so playback sources never hear an undone edit.
- Standalone smart-image semantics: unallocated => zero. Overlay semantics: unallocated => defer to lower layer/base.
- Base may be raw or smart; overlay layers are smart images.
- The alloc table is 4 MiB max (covers 2 TiB); caching it per layer (or caching entries on touch) removes extra seeks from the hot path.
- Persisting an undo stack requires persisting overlay files + the active index (+ optionally the maps, which can be rebuilt by scanning layer alloc tables).

## Recorder / `SectorSource` compatibility

Goal: a base drive image + undo stack can be mounted as one logical drive and used by existing code (catalog, playback, recorder) without special cases.

### Why it fits
- The codebase already abstracts storage behind `SectorSource` (`read_sectors`/`write_sectors`/`sector_count`/`sync`, `src/sector.rs`). `open_sector_source()` returns `Box<dyn SectorSource>`; `WordSwapSource<T: SectorSource>` and `DriveCatalog` consume it generically.
- `UndoStackSource` implements `SectorSource`:
  - `sector_count()` = base sector count.
  - `is_writable()` = has an active writable overlay.
  - `read_sectors()` = O(1) `top_layer` lookup per cluster, then read base or overlay.
  - `write_sectors()` = write to active overlay (COW; see below), update `top_layer`/touched sets.
  - `sync()` = sync active overlay.
- Recorder/playback/catalog therefore use the merged undo view transparently (same as raw/smart today) through the default opener.

### Implementation status
1. **`UndoStackSource` type** implements `SectorSource` in `src/undo.rs`, owning `base: Box<dyn SectorSource>` + overlay `SmartSectorSource` layers + lookup maps.
2. **Open/identification convention**: overlays are normal smart-image files (`SMARTIMG`); the sidecar is `<base>.undo.h24`. Touched clusters are tracked in RAM and, when reopening an existing overlay, rebuilt from allocated clusters in the smart-image alloc table. `open_sector_source()` wraps by default; `open_undo_sector_source()` is the explicit API; `open_sector_source_plain()` bypasses wrapping.
3. **Overlay creation policy**: the opener creates one writable session overlay sized to base `sector_count()`; each GUI edit pushes a new named overlay via `UndoStackSource::push_new_undo_layer()`. The session overlay is a non-undoable baseline: it stays writable, but `can_undo()`/`undo_label()` are false at baseline and `undo()` stops there, so the Edit menu greys out Undo after undoing the last real edit. `set_active(n)` clamps to the baseline.
4. **Metadata/FST writes**: recorder/catalog metadata writes go through the same `SectorSource`, so they land in the overlay automatically (undo covers metadata too). Overlay has identical logical geometry as base. GUI locate-point edits are written through `with_baseline_active()` so they stay in the baseline and are not undone together with a named audio edit.
5. **Commit/flatten**: function to merge active view into a plain image (copy resolved sectors/clusters into base or a new raw/smart image) and discard overlays; needed to produce a normal "drive image" again.
6. **GUI/API**: surface "open with undo stack" / "commit" / undo-redo controls; recorder uses the mounted `SectorSource` unchanged.

### Important subtlety: cluster-granularity COW
Smart-image allocation is per **cluster** (2 MiB) and alloc zero-fills the cluster. For a standalone image that means unwritten sectors read as zero. For an overlay, unwritten sectors inside an *allocated* cluster must **defer to base/lower layer**, not read as zero — otherwise one-sector edits would blank the rest of the 2 MiB cluster.

Therefore overlay writes must be **copy-on-write per cluster**:
- on first write to cluster `c` in the active overlay: copy resolved cluster content from (top_layer below / base) into the overlay cluster, then apply the new sector write; mark touched; set `top_layer[c]=active`.
- after that, cluster is fully authoritative in the overlay (further reads/writes stay in overlay).

Cost: 2 MiB read + 2 MiB write per newly-touched cluster (once). Sequential recording touches clusters in order so cost is ~1 extra read+write per 2 MiB (predictable). This keeps overlay files valid smart images and keeps the read path O(1) with no per-sector bitmaps.

(Alternative: sector-granularity presence bitmap per allocated cluster; avoids copy but breaks smart-image-format compatibility and adds complexity/memory.)

### Real-time/recorder notes
- Read path stays O(1) (map lookup + one source read). No layer scan.
- New overlay creation is ~10 ms (measured); can be done before record starts.
- Cluster COW copy adds latency on first touch; pre-touch/prime upcoming clusters on a background thread (or sequentially ahead of write head) for recording.
- `sync()` on overlay is required for durability; same as existing sources.
- Base can remain read-only (safe for physical drive / original image); all mutation in overlay.

## Operation naming / UI navigation (implemented in data structure)
- Each overlay layer carries a name (`push_named_overlay("Punch in", layer)`).
- `undo_label()` / `redo_label()` give menu text targets ("Undo <name>", "Redo <name>").
- `undo_labels()` / `redo_labels()` list the stack for history menus.
- `set_active(n)` navigates to a specific stack point (applies undo/redo steps, keeps O(touched) per step).
- New named push after undo discards redo layers and their names.

### Merge down / commit / grouping
- `merge_down(layer_index)` commits one overlay into the layer below it, or into base for layer 0.
- Merging skips clusters owned by layers above the merged layer, so upper layers keep precedence.
- Use case: commit oldest history to base image (`merge_down(0)`).
- Use case: group edits by merging a newer edit layer into the layer below it (e.g. merge "set punch out" into "set punch in", then merge "do punch" into that same layer => one undo step).
- After merge, layer names/order remain coherent; active/redo pointer is adjusted.
- `flatten()` = discard redo layers above active point, then repeated `merge_down(0)` until no active layers remain (simple/fool-proof; can be optimized later).
- `flatten_to_base_with_progress()` reports 0-100 percent as touched clusters are written to the base image. Dismounting a drive uses it to show `Dismount HD 1` or `Dismount HD 2` with a percentage in the status line and recorder LCD, then returns to `Ready`.

### Intended usage
- Wrap opened source in `UndoStackSource` (base may be read-only; writes go to overlay).
- Before a destructive op/recording: create+push named overlay, then perform writes through the same `SectorSource`.
- Commit oldest layer with `merge_down(0)`; group edits with `merge_down(n)`; flatten with `flatten()`.

## GUI menu (hd24connect)
- Edit menu has `Undo` (`Ctrl+Z`) and `Redo` (`Ctrl+Shift+Z`) entries.
- Items are disabled when no undo/redo is available.
- Labels include operation name when available: `Undo <name>` / `Redo <name>`.
- `open_undo_stack()` returns a typed stack so GUI actions can invoke `undo()`/`redo()` and read labels.
- `reopen_undo_stack()` refreshes the base/overlay handles while carrying the in-RAM layer history forward; `fork_undo_stack()` makes a read-only or read-write copy of the current view for another consumer without losing that history. The GUI uses the fork API to read catalogs and open the playback renderer from the live undo stack, so edits held in numbered overlays are visible without Save/flatten.
- `Tools > Reverse audio` pushes a new "Reverse audio" layer and writes through that stack without a confirmation prompt. Undo hides the layer; redo reapplies it. `UndoStackSource::sync()` flushes overlay data; touched-cluster maps stay in RAM for the session.
