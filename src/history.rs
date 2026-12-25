//! Download history: one entry per item, used by the "Recent downloads" card.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::downloader::DownloadOutcome;
use crate::settings::app_data_dir;

/// Most items kept in the history list.
pub const MAX_HISTORY: usize = 50;

/// One downloaded item: where it was saved and which Steam version it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub item_id: u64,
    pub title: String,
    pub app_id: u32,
    pub output_dir: PathBuf,
    pub files: u64,
    pub bytes: u64,
    /// The item's Steam update time at download, in Unix seconds. `None` if Steam gave none.
    #[serde(default)]
    pub updated_at: Option<u64>,
    /// When the item was downloaded, in Unix seconds.
    #[serde(default)]
    pub downloaded_at: u64,
}

fn history_path() -> PathBuf {
    app_data_dir().join("history.json")
}

/// Read the saved history. A missing or damaged file gives an empty list.
pub fn load_history() -> Vec<HistoryEntry> {
    let Ok(text) = fs::read_to_string(history_path()) else {
        return Vec::new();
    };
    parse_history(&text)
}

pub fn parse_history(text: &str) -> Vec<HistoryEntry> {
    let mut entries: Vec<HistoryEntry> = serde_json::from_str(text).unwrap_or_default();
    entries.truncate(MAX_HISTORY);
    entries
}

pub fn save_history(entries: &[HistoryEntry]) {
    let path = history_path();
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    if let Ok(text) = serde_json::to_string_pretty(entries) {
        let _ = fs::write(path, text);
    }
}

/// Add or refresh an entry. The newest item is first and each item appears once.
pub fn record_history(entries: &mut Vec<HistoryEntry>, entry: HistoryEntry) {
    entries.retain(|old| old.item_id != entry.item_id);
    entries.insert(0, entry);
    entries.truncate(MAX_HISTORY);
}

pub fn entry_from_outcome(outcome: &DownloadOutcome, downloaded_at: u64) -> HistoryEntry {
    HistoryEntry {
        item_id: outcome.item.id,
        title: outcome.item.title.clone(),
        app_id: outcome.item.app_id,
        output_dir: outcome.output_dir.clone(),
        files: outcome.files,
        bytes: outcome.bytes,
        updated_at: outcome.item.updated_at,
        downloaded_at,
    }
}

/// True when Steam lists a newer version than the one that was saved.
/// When either date is unknown, the item is downloaded again.
pub fn has_newer_version(remote_updated_at: Option<u64>, saved_updated_at: Option<u64>) -> bool {
    match (remote_updated_at, saved_updated_at) {
        (Some(remote), Some(saved)) => remote > saved,
        _ => true,
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workshop::WorkshopItem;

    fn entry(id: u64, title: &str) -> HistoryEntry {
        HistoryEntry {
            item_id: id,
            title: title.into(),
            app_id: 440,
            output_dir: PathBuf::from(format!("C:/items/{title} ({id})")),
            files: 2,
            bytes: 100,
            updated_at: Some(1_700_000_000),
            downloaded_at: 1_700_000_100,
        }
    }

    #[test]
    fn keeps_one_entry_per_item_newest_first() {
        let mut entries = Vec::new();
        record_history(&mut entries, entry(1, "One"));
        record_history(&mut entries, entry(2, "Two"));
        record_history(&mut entries, entry(3, "Three"));
        record_history(&mut entries, entry(1, "One again"));
        let ids: Vec<u64> = entries.iter().map(|e| e.item_id).collect();
        assert_eq!(ids, vec![1, 3, 2]);
        assert_eq!(entries[0].title, "One again");
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn limits_the_history_size() {
        let mut entries = Vec::new();
        for id in 1..=(MAX_HISTORY as u64 + 9) {
            record_history(&mut entries, entry(id, "Item"));
        }
        assert_eq!(entries.len(), MAX_HISTORY);
        assert_eq!(entries[0].item_id, MAX_HISTORY as u64 + 9);
        assert!(entries.iter().all(|e| e.item_id != 1));
    }

    #[test]
    fn reads_and_writes_history_json() {
        let entries = vec![entry(7, "Seven"), entry(8, "Eight")];
        let text = serde_json::to_string_pretty(&entries).unwrap();
        assert_eq!(parse_history(&text), entries);
        assert!(parse_history("not json").is_empty());
        assert!(parse_history("{}").is_empty());
    }

    #[test]
    fn reads_entries_with_missing_optional_dates() {
        let text = r#"[{"item_id":5,"title":"Old","app_id":550,"output_dir":"/items/Old (5)","files":1,"bytes":9}]"#;
        let entries = parse_history(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].updated_at, None);
        assert_eq!(entries[0].downloaded_at, 0);
    }

    #[test]
    fn checks_for_newer_versions() {
        assert!(has_newer_version(Some(200), Some(100)));
        assert!(!has_newer_version(Some(100), Some(100)));
        assert!(!has_newer_version(Some(50), Some(100)));
        assert!(has_newer_version(None, Some(100)));
        assert!(has_newer_version(Some(100), None));
    }

    #[test]
    fn builds_entry_from_outcome() {
        let outcome = DownloadOutcome {
            item: WorkshopItem {
                id: 9,
                app_id: 440,
                title: "Nine".into(),
                file_size: Some(100),
                updated_at: Some(1_650_000_000),
            },
            output_dir: PathBuf::from("/items/Nine (9)"),
            files: 3,
            bytes: 400,
        };
        let built = entry_from_outcome(&outcome, 1_700_000_000);
        assert_eq!(built.item_id, 9);
        assert_eq!(built.title, "Nine");
        assert_eq!(built.app_id, 440);
        assert_eq!(built.output_dir, PathBuf::from("/items/Nine (9)"));
        assert_eq!(built.files, 3);
        assert_eq!(built.bytes, 400);
        assert_eq!(built.updated_at, Some(1_650_000_000));
        assert_eq!(built.downloaded_at, 1_700_000_000);
    }
}
