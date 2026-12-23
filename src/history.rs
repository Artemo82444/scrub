//! Небольшая история успешных очисток: сколько запусков и сколько отправлено в Корзину.

use crate::cleaner::CleanReport;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanHistory {
    pub runs: u64,
    pub total_files_deleted: u64,
    pub total_bytes_deleted: u64,
    pub total_dirs_deleted: u64,
    pub last_run_unix: u64,
}

/// Файл истории лежит рядом с папкой `backups` (рядом с `.exe` или в `%LOCALAPPDATA%\Scrub`).
fn history_path() -> PathBuf {
    let backups = crate::leftovers::backups_dir();
    match backups.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("history.json"),
        _ => PathBuf::from("history.json"),
    }
}

/// Загружает историю; если файла нет или он повреждён — возвращает пустую историю.
pub fn load() -> CleanHistory {
    let path = history_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Добавляет в историю один успешный запуск очистки (`apply`) и сохраняет файл.
pub fn record_apply(report: &CleanReport) -> Result<CleanHistory, String> {
    let mut history = load();
    history.runs += 1;
    history.total_files_deleted += report.total_files_deleted as u64;
    history.total_bytes_deleted += report.total_bytes_deleted;
    history.total_dirs_deleted += report.total_dirs_deleted as u64;
    history.last_run_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let path = history_path();
    let json = serde_json::to_string_pretty(&history)
        .map_err(|e| crate::trf!("Ошибка сериализации истории: {e}"))?;
    fs::write(&path, json)
        .map_err(|e| crate::trf!("Не удалось сохранить '{}': {e}", path.display()))?;
    Ok(history)
}
