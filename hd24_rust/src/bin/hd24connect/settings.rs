use fltk::app::prefs::{Preferences, Root};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};

const VENDOR: &str = "HD24";
const APPLICATION: &str = "HD24connect";
const LAST_IMAGE_ENTRY: &str = "last_drive_image";
const LAST_PROJECT_DIR_ENTRY: &str = "last_project_dir";
const FILENAME_FORMAT_ENTRY: &str = "filenameformat";
const CATALOG_LOCPOINTS_ENTRY: &str = "catalog_locpoints";
const CATALOG_SONGSIZE_ENTRY: &str = "catalog_songsize";
const SAFETY_FSTMODE_ENTRY: &str = "safety_fstmode";
const DRIVE_WRITEENABLED_ENTRY: &str = "drive_writeenabled";
const LAST_ACTIVE_DRIVE_ENTRY: &str = "last_active_drive";
const AUTO_SAVE_PENDING_CHANGES_ENTRY: &str = "undo_autosave_pending";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub filename_format: String,
    pub catalog_locpoints: u8,
    pub catalog_songsize: u8,
    pub safety_fstmode: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            filename_format: String::new(),
            catalog_locpoints: 1,
            catalog_songsize: 1,
            safety_fstmode: 0,
        }
    }
}

/// Last drive selection persisted between sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LastActiveDrive {
    #[default]
    Unset,
    None,
    Drive(usize),
}

#[cfg(test)]
static TEST_DRIVE_WRITE_ENABLED: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
fn root() -> Root {
    Root::MEMORY
}

#[cfg(not(test))]
fn root() -> Root {
    Root::USER_L
}

pub fn last_image() -> Option<PathBuf> {
    let mut prefs = preferences(root(), VENDOR, APPLICATION)?;
    read_last_image(&mut prefs)
}

pub fn remember_image(path: &Path) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    remember_image_if_file(&mut prefs, path);
}

pub(crate) fn preferences(root: Root, vendor: &str, application: &str) -> Option<Preferences> {
    Preferences::new(root, vendor, application)
}

pub(crate) fn read_last_image(prefs: &mut Preferences) -> Option<PathBuf> {
    if !prefs.entry_exists(LAST_IMAGE_ENTRY) {
        return None;
    }
    let value = prefs.get_str(LAST_IMAGE_ENTRY).ok()?;
    if value.is_empty() {
        return None;
    }
    Some(PathBuf::from(value))
}

pub(crate) fn write_last_image(prefs: &mut Preferences, path: &Path) {
    let _ = prefs.set_str(LAST_IMAGE_ENTRY, &path.to_string_lossy());
}

pub(crate) fn remember_image_if_file(prefs: &mut Preferences, path: &Path) {
    if !path.is_file() {
        return;
    }
    write_last_image(prefs, path);
}

pub fn last_project_dir() -> Option<String> {
    let mut prefs = preferences(root(), VENDOR, APPLICATION)?;
    read_project_dir(&mut prefs)
}

pub fn remember_project_dir(path: &str) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    write_project_dir(&mut prefs, path);
}

pub(crate) fn read_project_dir(prefs: &mut Preferences) -> Option<String> {
    if !prefs.entry_exists(LAST_PROJECT_DIR_ENTRY) {
        return None;
    }
    let value = prefs.get_str(LAST_PROJECT_DIR_ENTRY).ok()?;
    (!value.is_empty()).then_some(value)
}

pub(crate) fn write_project_dir(prefs: &mut Preferences, path: &str) {
    let _ = prefs.set_str(LAST_PROJECT_DIR_ENTRY, path);
}

#[cfg(test)]
pub fn drive_write_enabled() -> bool {
    TEST_DRIVE_WRITE_ENABLED.load(Ordering::SeqCst)
}

#[cfg(not(test))]
pub fn drive_write_enabled() -> bool {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return false;
    };
    read_drive_write_enabled(&mut prefs)
}

#[cfg(test)]
pub fn set_drive_write_enabled(enabled: bool) {
    TEST_DRIVE_WRITE_ENABLED.store(enabled, Ordering::SeqCst);
}

#[cfg(not(test))]
pub fn set_drive_write_enabled(enabled: bool) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    write_drive_write_enabled(&mut prefs, enabled);
}

pub(crate) fn read_drive_write_enabled(prefs: &mut Preferences) -> bool {
    if !prefs.entry_exists(DRIVE_WRITEENABLED_ENTRY) {
        return false;
    }
    matches!(prefs.get_str(DRIVE_WRITEENABLED_ENTRY).as_deref(), Ok("1"))
}

pub(crate) fn write_drive_write_enabled(prefs: &mut Preferences, enabled: bool) {
    let value = if enabled { "1" } else { "0" };
    let _ = prefs.set_str(DRIVE_WRITEENABLED_ENTRY, value);
}

#[cfg(test)]
pub fn auto_save_pending_changes() -> bool {
    true
}

#[cfg(not(test))]
pub fn auto_save_pending_changes() -> bool {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return true;
    };
    read_auto_save_pending_changes(&mut prefs)
}

pub(crate) fn read_auto_save_pending_changes(prefs: &mut Preferences) -> bool {
    if !prefs.entry_exists(AUTO_SAVE_PENDING_CHANGES_ENTRY) {
        return true;
    }
    matches!(
        prefs.get_str(AUTO_SAVE_PENDING_CHANGES_ENTRY).as_deref(),
        Ok("1")
    )
}

#[cfg(test)]
pub(crate) fn write_auto_save_pending_changes(prefs: &mut Preferences, enabled: bool) {
    let value = if enabled { "1" } else { "0" };
    let _ = prefs.set_str(AUTO_SAVE_PENDING_CHANGES_ENTRY, value);
}

/// Returns the persisted drive selection, or [`LastActiveDrive::Unset`] on
/// first use.
pub fn last_active_drive() -> LastActiveDrive {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return LastActiveDrive::Unset;
    };
    read_last_active_drive(&mut prefs)
}

/// Persists the current drive selection for the next session.
pub fn remember_last_active_drive(value: LastActiveDrive) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    write_last_active_drive(&mut prefs, value);
}

/// Returns the remembered source path for `index` (0 = Drive 1, 1 = Drive 2).
pub fn drive_source(index: usize) -> Option<PathBuf> {
    let mut prefs = preferences(root(), VENDOR, APPLICATION)?;
    read_drive_source(&mut prefs, index)
}

/// Remembers the source path for `index` (0 = Drive 1, 1 = Drive 2).
pub fn remember_drive_source(index: usize, path: &Path) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    write_drive_source(&mut prefs, index, path);
}

pub(crate) fn read_last_active_drive(prefs: &mut Preferences) -> LastActiveDrive {
    if !prefs.entry_exists(LAST_ACTIVE_DRIVE_ENTRY) {
        return LastActiveDrive::Unset;
    }
    match prefs.get_str(LAST_ACTIVE_DRIVE_ENTRY).as_deref() {
        Ok("none") => LastActiveDrive::None,
        Ok("1") => LastActiveDrive::Drive(0),
        Ok("2") => LastActiveDrive::Drive(1),
        _ => LastActiveDrive::Unset,
    }
}

pub(crate) fn write_last_active_drive(prefs: &mut Preferences, value: LastActiveDrive) {
    let text = match value {
        LastActiveDrive::Unset => "",
        LastActiveDrive::None => "none",
        LastActiveDrive::Drive(0) => "1",
        LastActiveDrive::Drive(_) => "2",
    };
    let _ = prefs.set_str(LAST_ACTIVE_DRIVE_ENTRY, text);
}

pub(crate) fn read_drive_source(prefs: &mut Preferences, index: usize) -> Option<PathBuf> {
    let entry = drive_source_entry(index);
    if !prefs.entry_exists(&entry) {
        return None;
    }
    let value = prefs.get_str(&entry).ok()?;
    if value.is_empty() {
        return None;
    }
    Some(PathBuf::from(value))
}

pub(crate) fn write_drive_source(prefs: &mut Preferences, index: usize, path: &Path) {
    let _ = prefs.set_str(&drive_source_entry(index), &path.to_string_lossy());
}

fn drive_source_entry(index: usize) -> String {
    format!("drive_source_{}", index + 1)
}

pub fn options() -> Options {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return Options::default();
    };
    read_options(&mut prefs)
}

pub fn save_options(options: &Options) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    write_options(&mut prefs, options);
}

pub fn filename_format_or_default(value: &str) -> String {
    if value.is_empty() {
        hd24_rust::DEFAULT_FILENAME_FORMAT.to_owned()
    } else {
        value.to_owned()
    }
}

pub(crate) fn read_options(prefs: &mut Preferences) -> Options {
    Options {
        filename_format: read_string_setting(prefs, FILENAME_FORMAT_ENTRY),
        catalog_locpoints: read_choice_setting(prefs, CATALOG_LOCPOINTS_ENTRY, 1, 2),
        catalog_songsize: read_choice_setting(prefs, CATALOG_SONGSIZE_ENTRY, 1, 3),
        safety_fstmode: read_choice_setting(prefs, SAFETY_FSTMODE_ENTRY, 0, 2),
    }
}

pub(crate) fn write_options(prefs: &mut Preferences, options: &Options) {
    let _ = prefs.set_str(FILENAME_FORMAT_ENTRY, &options.filename_format);
    let _ = prefs.set_str(
        CATALOG_LOCPOINTS_ENTRY,
        &options.catalog_locpoints.to_string(),
    );
    let _ = prefs.set_str(
        CATALOG_SONGSIZE_ENTRY,
        &options.catalog_songsize.to_string(),
    );
    let _ = prefs.set_str(SAFETY_FSTMODE_ENTRY, &options.safety_fstmode.to_string());
}

pub(crate) fn parse_choice_setting(value: &str, default: u8, max: u8) -> u8 {
    let Some(first) = value.bytes().next() else {
        return default;
    };
    if !first.is_ascii_digit() {
        return default;
    }
    first.saturating_sub(b'0').min(max)
}

fn read_string_setting(prefs: &mut Preferences, entry: &str) -> String {
    if !prefs.entry_exists(entry) {
        return String::new();
    }
    prefs.get_str(entry).unwrap_or_default()
}

fn read_choice_setting(prefs: &mut Preferences, entry: &str, default: u8, max: u8) -> u8 {
    if !prefs.entry_exists(entry) {
        return default;
    }
    parse_choice_setting(&prefs.get_str(entry).unwrap_or_default(), default, max)
}

pub fn last_dir(key: &str) -> Option<PathBuf> {
    let mut prefs = preferences(root(), VENDOR, APPLICATION)?;
    read_dir(&mut prefs, key)
}

pub fn remember_dir(key: &str, path: &Path) {
    let Some(mut prefs) = preferences(root(), VENDOR, APPLICATION) else {
        return;
    };
    write_dir(&mut prefs, key, path);
}

pub fn remember_path_dir(key: &str, path: &Path) {
    let Some(dir) = path.parent() else {
        return;
    };
    remember_dir(key, dir);
}

pub(crate) fn read_dir(prefs: &mut Preferences, key: &str) -> Option<PathBuf> {
    let entry = dir_entry(key);
    if !prefs.entry_exists(&entry) {
        return None;
    }
    let value = prefs.get_str(&entry).ok()?;
    let path = PathBuf::from(value);
    path.is_dir().then_some(path)
}

pub(crate) fn write_dir(prefs: &mut Preferences, key: &str, path: &Path) {
    let _ = prefs.set_str(&dir_entry(key), &path.to_string_lossy());
}

fn dir_entry(key: &str) -> String {
    format!("last_dir_{key}")
}

#[cfg(test)]
#[path = "settings/tests.rs"]
mod tests;
