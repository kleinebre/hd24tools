//! Library for reading and writing HD24/ADAT drives.
//!
//! The entry point for callers is [`open_sector_source`], which transparently
//! opens a raw drive device, a raw drive image, or a "smart" drive image and
//! returns a common [`SectorSource`].

pub mod aiff;
pub mod audio;
pub mod audio_backend;
pub mod audio_frame_ring;
pub mod audio_writer;
pub mod catalog;
pub mod click;
pub mod clipboard;
pub mod devices;
pub mod error;
pub mod fade;
pub mod format;
pub mod fst;
pub mod header;
pub mod hexview;
pub mod image;
pub mod import;
pub mod mixer;
pub mod mount_speed;
pub mod mutation;
pub mod pcm;
pub mod pcm_input;
pub mod playback;
pub mod progress;
pub mod raw;
pub mod realtime;
pub mod realtime_ring;
pub mod recorder;
pub mod recording;
pub mod replace;
pub mod reverse;
pub mod sector;
pub mod smart;
pub mod smpte;
pub mod song_copy;
pub mod syx;
pub mod transfer;
pub mod undo;
pub mod wav;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

/// Append the platform separator to a directory string when one is missing.
pub fn normalize_directory_path(value: &str) -> String {
    let separator = std::path::MAIN_SEPARATOR.to_string();
    if value.is_empty() {
        return separator;
    }
    if value.ends_with(std::path::MAIN_SEPARATOR) {
        return value.to_owned();
    }
    format!("{value}{separator}")
}

pub use aiff::{AIFF_HEADER_BYTES, AiffError, AiffWriter, read_pcm_aiff, read_pcm_aiff_file};
pub use audio::{AudioBlockCache, AudioError, AudioRange, SongAudio, TrackWampleWrite, WavRange};
pub use audio_backend::{
    AudioBackend, AudioBackendError, AudioSource, NullAudioBackend, PortAudioBackend,
};
#[cfg(jack)]
pub use audio_backend::{
    JACK_MASTER_PORTS, JACK_OUTPUT_COUNT, JACK_TRACK_PORTS, JackBackend, JackRenderRequest,
};
pub use audio_frame_ring::{
    AudioFrameConsumer, AudioFrameProducer, AudioFrameRing, AudioFrameRingStats,
};
pub use audio_writer::{AudioContainer, AudioSpec, AudioWriter};
pub use catalog::{
    CatalogOpenOptions, DriveCatalog, ProjectCatalog, SongCatalog, last_project_index,
    last_song_index,
};
pub use clipboard::{
    CLIPBOARD_DIR_NAME, CLIPBOARD_FILENAME, Clipboard, ClipboardError, CopyRequest,
    MAX_CLIPBOARD_BYTES, clear_clipboard, clipboard_dir, clipboard_path, copy_mix_to_clipboard,
    copy_region_to_clipboard, estimated_bytes, exceeds_size_limit, sample_multiplier,
};
pub use error::SectorError;
pub use fade::{
    FadeError, FadeKind, apply_fade_to_samples, fade_edit_range, fade_edit_range_on_source,
    fade_gain, fade_track_wamples, fade_track_wamples_on_source,
};
pub use format::{
    FormatGeometry, FormatParams, create_smart_hd24_image, format_hd24, geometry_for,
};
pub use fst::{
    BitTable, DriveInfo, DriveUsageTable, FileAllocationEntry, FileAllocationTable, LOCATE_EDIT_IN,
    LOCATE_EDIT_OUT, LOCATE_LOOP_END, LOCATE_LOOP_START, LOCATE_POINT_COUNT, LOCATE_PUNCH_IN,
    LOCATE_PUNCH_OUT, LOCATE_SONG_START, LocatePoint, MAX_AUDIO_BLOCKS, ProjectInfo,
    SONG_MAX_TRACKS, SongEntry, SongEntryUsageTable, Superblock, TRACK_SLIP_LIMIT_MS,
    WordSwapSource, physical_track_slot, swap_words_in_place, track_slip_limit, track_slip_rate,
};
pub use header::{
    DEFAULT_HEADER_SECTORS, HeaderSectorSource, RECOVERY_HEADER_SECTORS, open_header_overlay,
    recover_song_from_power_failure, save_header_file, save_header_file_with_size,
};
pub use image::{format_image, save_drive_image};
pub use import::{
    ImportError, ImportListOptions, ImportListReport, ImportWarning, ImportWavOptions, erase_track,
    erase_track_on_source, estimate_sectors, import_track_list, import_track_list_with_progress,
    import_track_list_with_progress_and_warnings, import_track_list_with_warnings,
    import_wav_to_track, import_wav_to_track_on_source,
    import_wav_to_track_on_source_with_warnings, import_wav_to_track_with_warnings,
    read_track_list, silence_track_wamples, silence_track_wamples_on_source, stripe_smpte_track,
    stripe_smpte_track_on_source, stripe_smpte_track_with_timecode,
    stripe_smpte_track_with_timecode_on_source,
};
pub use mixer::{
    EQ_BANDS, EqBand, MIXER_CHANNELS, MixError, MixerChannel, MixerState, fader_to_gain,
    gain_to_fader,
};
pub use mount_speed::{
    MountSpeedResult, SPEED_TEST_HEADROOM_DENOMINATOR, SPEED_TEST_HEADROOM_NUMERATOR,
    SPEED_TEST_WINDOW, SpeedProbeOptions, apply_speed_headroom, measure_catalog_write_speed,
    measure_catalog_write_speed_detailed, measure_catalog_write_speed_with_progress,
    measure_mount_write_speed, mount_progress_percent, required_capture_bytes_per_second,
    undo_area_range,
};
pub use mutation::{
    RecordingCommitResult, RecordingTarget, allocation_runs_for_clusters, commit_recording,
    commit_recording_with_locate_edits, create_project, create_song, delete_project, delete_song,
    find_orphan_clusters, find_orphan_clusters_on_source, open_recording_target,
    plan_all_free_recording_clusters, plan_recording_clusters, recover_orphan_clusters,
    recover_orphan_clusters_on_source, release_recording_clusters, set_last_project, set_last_song,
    set_project_name, set_song_length, set_song_locate_point, set_song_locate_point_with_source,
    set_song_locate_position, set_song_locate_position_with_source, set_song_name,
    set_song_sample_rate, set_song_track_slip, set_song_write_protected, set_volume_name,
    sort_project_songs,
};
pub use pcm::{
    PcmError, convert_be_to_be, convert_be_to_be_into, convert_be_to_le, convert_be_to_le_into,
    decode_be_sample, decode_sample, encode_be_sample, encode_le_sample, sample_bytes,
};
pub use pcm_input::{
    InputError, InputSample, PREFERRED_BITS_PER_SAMPLE, PcmInput, SampleFormat,
    input_sample_to_i24, read_pcm_input, read_pcm_input_file,
};
pub use playback::{
    CAPTURE_BLOCK_WAMPLES, CaptureEvent, CaptureFrames, CaptureSink, CapturedWample,
    CrossfadeCurve, PlaybackError, PlaybackRenderer, RecordEvent, crossfade_gain_table,
};
pub use progress::{TransferController, TransferProgress};
pub use raw::RawSectorSource;
pub use realtime::{CaptureWriter, PlaybackPrefetcher, RingCaptureSink};
pub use realtime_ring::{FrameRing, FrameRingConsumer, FrameRingProducer, FrameRingStats};
pub use recorder::{
    InputRoutingPreset, RecorderError, RecorderState, ScrubDirection, TrackInputSource,
    TransportState,
};
pub use recording::{
    ADMIN_COMMIT_ORDER, AdminWrite, LocateEdit, RecordingCapture, RecordingCommit,
    RecordingSession, SharedRecordingSink, SongCaptureSink,
};
pub use replace::{
    REPLACE_CROSSFADE_MS, ReplaceError, ReplaceRequest, crossfade_wamples,
    replace_clipboard_on_source, replace_clipboard_on_source_with_progress,
};
pub use reverse::{
    ReverseError, reverse_edit_range, reverse_edit_range_on_source, reverse_samples,
    reverse_track_wamples, reverse_track_wamples_on_source, validated_range,
};
pub use sector::{SECTOR_SIZE, SectorSource};
pub use smart::{SMART_IMAGE_SIGNATURE, SmartHeader, SmartSectorSource};
pub use smpte::{
    FrameRate, LTC_AMPLITUDE, LTC_BITS, LTC_SYNC_WORD, LtcFrame, LtcGenerator, SamplePosition,
    SmpteError, Timecode, bit_at_sample, level_at_sample, sample_position, sample_value,
    timecode_at_sample,
};
pub use song_copy::{SongCopyError, SongCopyReport, SongCopyRequest, copy_song};
pub use syx::{
    DecodedSyx, OS_CHECKSUM_END, OS_CHECKSUM_OFFSET, OS_CHECKSUM_TARGET, OS_CODE_OFFSET,
    SYX_PREFIX, SyxError, apply_os_checksum, decode_syx, encode_syx, os_checksum, pad_to_group,
    set_os_length,
};
pub use transfer::{
    CopyFormat, CopyOptions, CopyReport, DEFAULT_FILENAME_FORMAT, DEFAULT_SPLIT_BYTES,
    FilenameParts, MAX_TRACKS, OutputKind, PlannedFile, SPLIT_SIZES, TransferError, copy_to_pc,
    copy_to_pc_with_progress, format_timestamp, plan_copy, render_filename,
};
pub use undo::{
    UndoStackSource, default_overlay_path, default_undo_layer_path, discard_overlay,
    flatten_to_base, flatten_to_base_with_progress, fork_undo_stack, open_undo_sector_source,
    open_undo_stack, overlay_has_pending_changes, reopen_undo_stack,
};
pub use wav::{WAV_HEADER_BYTES, WavError, WavPcm, WavWriter, read_pcm_wav, read_pcm_wav_file};

/// How a sector source should be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    ReadOnly,
    ReadWrite,
}

/// Open `path` as a sector source wrapped in an undo stack.
///
/// This is the default drop-in open: callers get a [`SectorSource`] whose writes
/// are routed to a smart-image overlay sidecar (`<path>.undo.h24`) when writable,
/// leaving the original base image/device untouched. The base is always the
/// bottom layer; the overlay is the top layer.
pub fn open_sector_source(
    path: impl AsRef<Path>,
    mode: OpenMode,
) -> Result<Box<dyn SectorSource>, SectorError> {
    undo::open_undo_sector_source(path, mode)
}

/// Open `path` as a plain sector source without undo overlay wrapping.
pub fn open_sector_source_plain(
    path: impl AsRef<Path>,
    mode: OpenMode,
) -> Result<Box<dyn SectorSource>, SectorError> {
    if is_character_device(path.as_ref()) {
        return Err(SectorError::Unsupported("character device"));
    }
    match open_sector_source_once(path.as_ref(), mode) {
        Err(error) if should_retry_read_only(mode, &error) => {
            open_sector_source_once(path.as_ref(), OpenMode::ReadOnly)
        }
        result => result,
    }
}

fn open_sector_source_once(
    path: &Path,
    mode: OpenMode,
) -> Result<Box<dyn SectorSource>, SectorError> {
    if is_smart_image(path)? {
        return match mode {
            OpenMode::ReadOnly => Ok(Box::new(SmartSectorSource::open_read_only(path)?)),
            OpenMode::ReadWrite => Ok(Box::new(SmartSectorSource::open_read_write(path)?)),
        };
    }

    match mode {
        OpenMode::ReadOnly => Ok(Box::new(RawSectorSource::open_read_only(path)?)),
        OpenMode::ReadWrite => Ok(Box::new(RawSectorSource::open_read_write(path)?)),
    }
}

#[cfg(unix)]
pub(crate) fn is_character_device(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.file_type().is_char_device())
        .unwrap_or(false)
}

#[cfg(windows)]
pub(crate) fn is_character_device(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return false;
    };
    let upper = name.to_ascii_uppercase();
    upper == "NUL"
        || upper == "CON"
        || upper == "PRN"
        || upper == "AUX"
        || upper.starts_with("COM")
        || upper.starts_with("LPT")
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn is_character_device(_path: &Path) -> bool {
    false
}

pub(crate) fn should_retry_read_only(mode: OpenMode, error: &SectorError) -> bool {
    mode == OpenMode::ReadWrite
        && matches!(
            error,
            SectorError::ReadOnlyDevice | SectorError::Io(_) | SectorError::Unsupported(_)
        )
}

/// Return whether `path` starts with the smart image signature.
pub fn is_smart_image(path: impl AsRef<Path>) -> Result<bool, SectorError> {
    let mut file = File::open(path)?;
    let mut signature = [0u8; 8];
    match file.read_exact(&mut signature) {
        Ok(()) => Ok(&signature == SMART_IMAGE_SIGNATURE),
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(err) => Err(err.into()),
    }
}
