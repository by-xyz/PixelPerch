//! Pinned Start Menu apps: validation, deduplication, ordering, and persistence.

use std::path::PathBuf;

use crate::config::data_dir;
use crate::kept;
use crate::log;
use crate::taskbar::pins::valid_app_id;

pub const APPS_FOLDER_PREFIX: &str = "shell:AppsFolder\\";
const PINS_FILE: &str = "startmenu-pins.json";
const MAX_ENTRY_LEN: usize = 512;

/// Formats a raw `search::shell` app id as a `shell:AppsFolder\<id>` pin entry.
pub fn app_pin_entry(app_id: &str) -> String {
    format!("{APPS_FOLDER_PREFIX}{app_id}")
}

/// Extracts the raw app id from a `shell:AppsFolder\<id>` pin entry (case-insensitive prefix).
pub fn app_id_from_pin(entry: &str) -> Option<&str> {
    let prefix = entry.get(..APPS_FOLDER_PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(APPS_FOLDER_PREFIX) {
        return None;
    }
    let id = &entry[APPS_FOLDER_PREFIX.len()..];
    (!id.is_empty()).then_some(id)
}

/// Whether `entry` is a safe pinned Start Menu target: either a
/// `shell:AppsFolder\<id>` app id, a Windows drive/UNC path, or a shell GUID.
pub fn is_valid_entry(entry: &str) -> bool {
    if entry.is_empty() || entry.len() > MAX_ENTRY_LEN || entry.trim() != entry {
        return false;
    }
    if let Some(prefix) = entry.get(..APPS_FOLDER_PREFIX.len())
        && prefix.eq_ignore_ascii_case(APPS_FOLDER_PREFIX)
    {
        return valid_app_id(&entry[APPS_FOLDER_PREFIX.len()..]);
    }
    if entry.chars().any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '|' | '*' | '?' | '/' | '%')) {
        return false;
    }
    let b = entry.as_bytes();
    let is_drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    let is_unc = entry.starts_with("\\\\") && entry.len() > 2;
    let is_guid = entry.starts_with("::{") && entry.contains('}');
    is_drive || is_unc || is_guid
}

fn sanitize(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in raw {
        if is_valid_entry(entry) && !out.iter().any(|existing| existing.eq_ignore_ascii_case(entry)) {
            out.push(entry.clone());
        }
    }
    out
}

/// Ordered, deduplicated list of pinned Start Menu entries.
#[derive(Debug, Default)]
pub struct PinList {
    entries: Vec<String>,
    file: Option<PathBuf>,
}

impl PinList {
    pub fn default_file() -> PathBuf {
        data_dir().join(PINS_FILE)
    }

    /// Creates an in-memory pin list without disk backing.
    pub fn from_entries(raw: &[String]) -> Self {
        Self { entries: sanitize(raw), file: None }
    }

    /// Loads pinned apps from `file` if it exists; otherwise seeds from
    /// `fallback_pins` without writing until the first mutation.
    pub fn load(file: PathBuf, fallback_pins: &[String]) -> Self {
        let entries = if file.exists() {
            let loaded: Vec<String> = kept::load(&file);
            sanitize(&loaded)
        } else {
            sanitize(fallback_pins)
        };
        Self { entries, file: Some(file) }
    }

    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    pub fn contains(&self, entry: &str) -> bool {
        self.entries.iter().any(|existing| existing.eq_ignore_ascii_case(entry))
    }

    /// Adds `entry` to the end if valid and not already present (case-insensitive).
    pub fn add(&mut self, entry: &str) -> bool {
        if !is_valid_entry(entry) || self.contains(entry) {
            return false;
        }
        self.entries.push(entry.to_string());
        self.persist();
        true
    }

    /// Removes the first case-insensitive match for `entry`.
    pub fn remove(&mut self, entry: &str) -> bool {
        let Some(idx) = self.entries.iter().position(|existing| existing.eq_ignore_ascii_case(entry)) else {
            return false;
        };
        self.entries.remove(idx);
        self.persist();
        true
    }

    /// Toggles `entry` in the pin list: removes it if present (returning `false`),
    /// otherwise adds it if valid (returning `true` when added).
    pub fn toggle(&mut self, entry: &str) -> bool {
        if self.contains(entry) {
            self.remove(entry);
            false
        } else {
            self.add(entry)
        }
    }

    /// Moves an entry from index `from` to index `to`.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.entries.len() || to >= self.entries.len() || from == to {
            return false;
        }
        let item = self.entries.remove(from);
        self.entries.insert(to, item);
        self.persist();
        true
    }

    fn persist(&self) {
        let Some(file) = &self.file else { return };
        if let Err(e) = kept::save(file, &self.entries) {
            log::debug(&format!("saving start menu pins failed: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_entries_accept_apps_paths_unc_and_guids() {
        assert!(is_valid_entry("shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"));
        assert!(is_valid_entry("SHELL:APPSFOLDER\\Notepad.exe"));
        assert!(is_valid_entry("C:\\Windows\\notepad.exe"));
        assert!(is_valid_entry("\\\\server\\share\\tool.exe"));
        assert!(is_valid_entry("::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}"));
    }

    #[test]
    fn invalid_entries_are_rejected() {
        let long_path = format!("C:\\{}", "a".repeat(MAX_ENTRY_LEN));
        for bad in [
            "",
            " ",
            " C:\\Windows\\notepad.exe",
            "C:\\Windows\\notepad.exe ",
            "shell:AppsFolder\\",
            "shell:AppsFolder\\bad\"id",
            "shell:AppsFolder\\bad\nid",
            "relative\\path.exe",
            "C:\\bad*path.exe",
            "C:\\bad?path.exe",
            "C:\\bad%env%.exe",
            "C:\\bad/slash.exe",
            "::{unclosed",
            long_path.as_str(),
        ] {
            assert!(!is_valid_entry(bad), "expected invalid: {bad:?}");
        }
    }

    #[test]
    fn deduplicates_case_insensitively_and_preserves_order() {
        let raw = vec![
            "C:\\Windows\\notepad.exe".to_string(),
            "c:\\windows\\NOTEPAD.EXE".to_string(),
            "invalid".to_string(),
            "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_string(),
            "SHELL:APPSFOLDER\\microsoft.windowscalculator_8wekyb3d8bbwe!app".to_string(),
        ];
        let pins = PinList::from_entries(&raw);
        assert_eq!(
            pins.entries(),
            [
                "C:\\Windows\\notepad.exe",
                "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            ]
        );
    }

    #[test]
    fn add_remove_and_move_work_as_expected() {
        let mut pins = PinList::default();
        assert!(pins.add("C:\\a.exe"));
        assert!(!pins.add("c:\\A.EXE"));
        assert!(!pins.add("not-a-valid-entry"));
        assert!(pins.add("C:\\b.exe"));
        assert!(pins.add("C:\\c.exe"));
        assert!(pins.contains("C:\\B.EXE"));

        assert!(!pins.move_item(0, 0));
        assert!(!pins.move_item(0, 5));
        assert!(pins.move_item(2, 0));
        assert_eq!(pins.entries(), ["C:\\c.exe", "C:\\a.exe", "C:\\b.exe"]);

        assert!(pins.remove("C:\\A.EXE"));
        assert!(!pins.remove("C:\\missing.exe"));
        assert_eq!(pins.entries(), ["C:\\c.exe", "C:\\b.exe"]);
    }

    #[test]
    fn persists_to_disk_and_seeds_from_fallback_when_missing() {
        let file = kept::test_file("startmenu-pins");
        let _ = std::fs::remove_file(&file);

        let fallback = vec!["C:\\seed.exe".to_string(), "bad".to_string()];
        let mut pins = PinList::load(file.clone(), &fallback);
        assert_eq!(pins.entries(), ["C:\\seed.exe"]);
        assert!(!file.exists(), "load should not write before first mutation");

        assert!(pins.add("shell:AppsFolder\\App.One!Main"));
        assert!(pins.move_item(1, 0));

        let reloaded = PinList::load(file.clone(), &[]);
        assert_eq!(reloaded.entries(), ["shell:AppsFolder\\App.One!Main", "C:\\seed.exe"]);

        let mut mut_reloaded = reloaded;
        assert!(mut_reloaded.remove("C:\\seed.exe"));
        let final_load = PinList::load(file.clone(), &fallback);
        assert_eq!(final_load.entries(), ["shell:AppsFolder\\App.One!Main"]);

        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn app_pin_entry_and_id_extraction_round_trip() {
        let id = "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App";
        let entry = app_pin_entry(id);
        assert_eq!(entry, "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App");
        assert_eq!(app_id_from_pin(&entry), Some(id));
        assert_eq!(app_id_from_pin("SHELL:APPSFOLDER\\Notepad.exe"), Some("Notepad.exe"));
        assert_eq!(app_id_from_pin("shell:AppsFolder\\"), None);
        assert_eq!(app_id_from_pin("C:\\Windows\\notepad.exe"), None);
        assert_eq!(app_id_from_pin(""), None);
    }

    #[test]
    fn toggle_pins_and_unpins_with_persistence() {
        let file = kept::test_file("startmenu-pins-toggle");
        let _ = std::fs::remove_file(&file);

        let entry = app_pin_entry("App.Toggle!Main");
        let mut pins = PinList::load(file.clone(), &[]);
        assert!(pins.toggle(&entry));
        assert!(pins.contains(&entry));
        assert_eq!(PinList::load(file.clone(), &[]).entries(), [entry.as_str()]);

        assert!(!pins.toggle(&entry.to_uppercase()));
        assert!(!pins.contains(&entry));
        assert!(PinList::load(file.clone(), &[]).entries().is_empty());

        assert!(!pins.toggle("not-valid"));
        let _ = std::fs::remove_file(&file);
    }
}
