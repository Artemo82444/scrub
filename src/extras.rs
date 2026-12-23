//! Дополнительные возможности Scrub, «позаимствованные» из референсов:
//! статистика Корзины, чеки очистки, сведения о системе, история свободного места,
//! оценка здоровья ПК, топ процессов по памяти, точка восстановления,
//! аудит/очистка пользовательского PATH и HTML-отчёт.

use crate::cleaner::{CleanReport, CustomReport};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Текущее время в Unix-секундах.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Локальное время (Win32 GetLocalTime / FileTimeToLocalFileTime)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct LocalDateTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

#[cfg(windows)]
fn local_from_unix(unix: u64) -> Option<LocalDateTime> {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToLocalFileTime(
            lp_file_time: *const FileTime,
            lp_local_file_time: *mut FileTime,
        ) -> i32;
        fn FileTimeToSystemTime(
            lp_file_time: *const FileTime,
            lp_system_time: *mut SystemTime,
        ) -> i32;
    }

    // Unix epoch → FILETIME: (unix + 11644473600) * 10_000_000.
    let ticks = unix.checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
    let ft = FileTime {
        low: ticks as u32,
        high: (ticks >> 32) as u32,
    };
    let mut local = FileTime { low: 0, high: 0 };
    let mut st = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    let ok = unsafe { FileTimeToLocalFileTime(&ft, &mut local) };
    if ok == 0 {
        return None;
    }
    let ok = unsafe { FileTimeToSystemTime(&local, &mut st) };
    if ok == 0 {
        return None;
    }
    Some(LocalDateTime {
        year: st.year,
        month: st.month,
        day: st.day,
        hour: st.hour,
        minute: st.minute,
        second: st.second,
    })
}

#[cfg(not(windows))]
fn local_from_unix(unix: u64) -> Option<LocalDateTime> {
    // Простой UTC-фолбэк для не-Windows сборок.
    let days = (unix / 86_400) as i64;
    let secs_of_day = unix % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    Some(LocalDateTime {
        year: year.max(0) as u16,
        month: m as u16,
        day: d as u16,
        hour: (secs_of_day / 3600) as u16,
        minute: ((secs_of_day % 3600) / 60) as u16,
        second: (secs_of_day % 60) as u16,
    })
}

/// Текущие локальные дата и время по системным часам компьютера.
pub fn local_now() -> Option<LocalDateTime> {
    local_from_unix(now_unix())
}

/// Локальная дата `ГГГГ-ММ-ДД` для Unix-времени.
pub fn local_date(unix: u64) -> String {
    match local_from_unix(unix) {
        Some(t) => format!("{:04}-{:02}-{:02}", t.year, t.month, t.day),
        None => format!("{unix}"),
    }
}

/// Локальные дата и время `ГГГГ-ММ-ДД ЧЧ:ММ`.
pub fn format_unix_local(unix: u64) -> String {
    match local_from_unix(unix) {
        Some(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute
        ),
        None => "—".to_string(),
    }
}

/// Локальные дата и время с секундами.
pub fn format_unix_local_full(unix: u64) -> String {
    match local_from_unix(unix) {
        Some(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        ),
        None => "—".to_string(),
    }
}

/// Компактная метка времени для имён файлов: `ГГГГММДД_ЧЧММСС`.
pub fn timestamp_compact(unix: u64) -> String {
    match local_from_unix(unix) {
        Some(t) => format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        ),
        None => format!("{unix}"),
    }
}

// ---------------------------------------------------------------------------
// Статистика Корзины (SHQueryRecycleBinW)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct RecycleBinInfo {
    pub ok: bool,
    pub items: u64,
    pub bytes: u64,
}

/// Возвращает количество элементов и суммарный размер в Корзине Windows.
#[cfg(windows)]
pub fn recycle_bin_info() -> RecycleBinInfo {
    #[repr(C)]
    struct ShQueryRbInfo {
        cb_size: u32,
        i64_size: i64,
        i64_num_items: i64,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHQueryRecycleBinW(
            psz_root_path: *const u16,
            p_query_rb_info: *mut ShQueryRbInfo,
        ) -> i32;
    }

    let mut info = ShQueryRbInfo {
        cb_size: std::mem::size_of::<ShQueryRbInfo>() as u32,
        i64_size: 0,
        i64_num_items: 0,
    };
    let hr = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
    if hr >= 0 {
        RecycleBinInfo {
            ok: true,
            items: info.i64_num_items.max(0) as u64,
            bytes: info.i64_size.max(0) as u64,
        }
    } else {
        RecycleBinInfo::default()
    }
}

#[cfg(not(windows))]
pub fn recycle_bin_info() -> RecycleBinInfo {
    RecycleBinInfo::default()
}

// ---------------------------------------------------------------------------
// Чеки очистки (receipts/cleanup_*.json)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupReceipt {
    pub timestamp: String,
    pub timestamp_unix: u64,
    /// `"rules"` или `"custom"`.
    pub kind: String,
    pub mode: String,
    pub files_deleted: usize,
    pub bytes_deleted: u64,
    pub dirs_deleted: usize,
    pub failed: usize,
    /// Число правил (для rules) или папок (для custom).
    pub items_count: usize,
    #[serde(default)]
    pub rules: Option<CleanReport>,
    #[serde(default)]
    pub custom: Option<CustomReport>,
}

pub fn receipts_dir() -> PathBuf {
    crate::leftovers::data_dir().join("receipts")
}

fn write_receipt(mut receipt: CleanupReceipt) -> Result<PathBuf, String> {
    let dir = receipts_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| crate::trf!("Не удалось создать папку чеков '{}': {e}", dir.display()))?;
    let unix = now_unix();
    receipt.timestamp_unix = unix;
    receipt.timestamp = format_unix_local_full(unix);
    let base = format!("cleanup_{}", timestamp_compact(unix));
    let mut path = dir.join(format!("{base}.json"));
    let mut suffix = 1u32;
    while path.exists() {
        path = dir.join(format!("{base}_{suffix}.json"));
        suffix += 1;
    }
    let json = serde_json::to_string_pretty(&receipt)
        .map_err(|e| crate::trf!("Ошибка сериализации чека очистки: {e}"))?;
    fs::write(&path, json)
        .map_err(|e| crate::trf!("Не удалось сохранить чек '{}': {e}", path.display()))?;
    Ok(path)
}

/// Сохраняет чек по обычной очистке (правила).
pub fn save_receipt_rules(report: &CleanReport) -> Result<PathBuf, String> {
    write_receipt(CleanupReceipt {
        timestamp: String::new(),
        timestamp_unix: 0,
        kind: "rules".to_string(),
        mode: report.mode.clone(),
        files_deleted: report.total_files_deleted,
        bytes_deleted: report.total_bytes_deleted,
        dirs_deleted: report.total_dirs_deleted,
        failed: report.total_failed,
        items_count: report.rules.len(),
        rules: Some(report.clone()),
        custom: None,
    })
}

/// Сохраняет чек по очистке пользовательских папок.
pub fn save_receipt_custom(report: &CustomReport) -> Result<PathBuf, String> {
    write_receipt(CleanupReceipt {
        timestamp: String::new(),
        timestamp_unix: 0,
        kind: "custom".to_string(),
        mode: report.mode.clone(),
        files_deleted: report.total_files_deleted,
        bytes_deleted: report.total_bytes_deleted,
        dirs_deleted: report.total_dirs_deleted,
        failed: report.total_failed,
        items_count: report.folders.len(),
        rules: None,
        custom: Some(report.clone()),
    })
}

/// Загружает самый свежий чек очистки (по времени изменения файла).
pub fn load_latest_receipt() -> Option<(PathBuf, CleanupReceipt)> {
    let dir = receipts_dir();
    let read = fs::read_dir(&dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in read.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !name.starts_with("cleanup_") || !name.ends_with(".json") {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| modified >= *t) {
            best = Some((modified, path));
        }
    }
    let (_, path) = best?;
    let text = fs::read_to_string(&path).ok()?;
    let receipt: CleanupReceipt = serde_json::from_str(&text).ok()?;
    Some((path, receipt))
}

// ---------------------------------------------------------------------------
// Сведения о системе
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct SystemInfo {
    pub os_name: String,
    pub version: String,
    pub build: String,
    pub ram_total_mb: u64,
    pub ram_used_pct: u8,
    pub uptime_secs: u64,
    pub computer_name: String,
    pub user_name: String,
}

impl SystemInfo {
    /// Аптайм в виде «3 дн. 4 ч 12 мин» / «4 ч 12 мин» / «12 мин».
    pub fn uptime_text(&self) -> String {
        let total_min = self.uptime_secs / 60;
        let days = total_min / 1440;
        let hours = (total_min % 1440) / 60;
        let mins = total_min % 60;
        if days > 0 {
            crate::trf!("{days} дн. {hours} ч {mins} мин")
        } else if hours > 0 {
            crate::trf!("{hours} ч {mins} мин")
        } else {
            crate::trf!("{mins} мин")
        }
    }
}

#[cfg(windows)]
pub fn system_info() -> SystemInfo {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        fn GetTickCount64() -> u64;
    }

    let mut info = SystemInfo::default();

    if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ)
    {
        let product: String = key.get_value("ProductName").unwrap_or_default();
        let build: String = key.get_value("CurrentBuildNumber").unwrap_or_default();
        let display: String = key
            .get_value("DisplayVersion")
            .or_else(|_| key.get_value("ReleaseId"))
            .unwrap_or_default();
        let ubr: u32 = key.get_value("UBR").unwrap_or(0);
        let mut os_name = product.trim().to_string();
        if let Ok(n) = build.trim().parse::<u32>()
            && n >= 22_000
        {
            os_name = os_name.replace("Windows 10", "Windows 11");
        }
        info.os_name = if os_name.is_empty() {
            "Windows".to_string()
        } else {
            os_name
        };
        info.version = display.trim().to_string();
        let build_trim = build.trim();
        info.build = if ubr > 0 && !build_trim.is_empty() {
            format!("{build_trim}.{ubr}")
        } else {
            build_trim.to_string()
        };
    }

    let mut mem = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok != 0 {
        info.ram_total_mb = mem.ull_total_phys / (1024 * 1024);
        info.ram_used_pct = mem.dw_memory_load.min(100) as u8;
    }
    let ticks = unsafe { GetTickCount64() };
    info.uptime_secs = ticks / 1000;
    info.computer_name = std::env::var("COMPUTERNAME").unwrap_or_default();
    info.user_name = std::env::var("USERNAME").unwrap_or_default();
    info
}

#[cfg(not(windows))]
pub fn system_info() -> SystemInfo {
    SystemInfo {
        os_name: "Windows".to_string(),
        computer_name: std::env::var("COMPUTERNAME").unwrap_or_default(),
        user_name: std::env::var("USERNAME").unwrap_or_default(),
        ..SystemInfo::default()
    }
}

// ---------------------------------------------------------------------------
// История свободного места на системном диске
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageSnapshot {
    pub unix: u64,
    pub date: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

pub fn storage_history_path() -> PathBuf {
    crate::leftovers::data_dir().join("storage_history.json")
}

pub fn load_storage_history() -> Vec<StorageSnapshot> {
    let Ok(text) = fs::read_to_string(storage_history_path()) else {
        return Vec::new();
    };
    let mut list: Vec<StorageSnapshot> = serde_json::from_str(&text).unwrap_or_default();
    list.sort_by_key(|s| s.unix);
    list
}

pub fn save_storage_history(history: &[StorageSnapshot]) {
    if let Ok(json) = serde_json::to_string_pretty(history) {
        let _ = fs::write(storage_history_path(), json);
    }
}

/// Записывает снимок свободного места (не чаще одного раза в день — обновляет
/// сегодняшний снимок). Возвращает актуальную историю (не больше 60 точек).
pub fn record_storage_snapshot(free: u64, total: u64) -> Vec<StorageSnapshot> {
    let mut history = load_storage_history();
    let unix = now_unix();
    let date = local_date(unix);
    if let Some(last) = history.last_mut()
        && last.date == date
    {
        last.unix = unix;
        last.free_bytes = free;
        last.total_bytes = total;
    } else {
        history.push(StorageSnapshot {
            unix,
            date,
            free_bytes: free,
            total_bytes: total,
        });
    }
    while history.len() > 60 {
        history.remove(0);
    }
    save_storage_history(&history);
    history
}

/// Изменение свободного места за последние ~7 дней (байт, со знаком).
pub fn storage_delta_7d(history: &[StorageSnapshot]) -> Option<i64> {
    let latest = history.last()?;
    let cutoff = latest.unix.saturating_sub(7 * 86_400);
    let base = history
        .iter()
        .find(|s| s.unix <= cutoff)
        .or_else(|| history.first())?;
    if base.unix == latest.unix {
        return None;
    }
    Some(latest.free_bytes as i64 - base.free_bytes as i64)
}

// ---------------------------------------------------------------------------
// Оценка здоровья ПК (0–100)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HealthBreakdown {
    pub disk: u32,
    pub recycle: u32,
    pub cleanup: u32,
    pub history: u32,
}

impl HealthBreakdown {
    pub fn total(&self) -> u32 {
        self.disk + self.recycle + self.cleanup + self.history
    }
}

/// Считает оценку «заботы о ПК»: диск 40, Корзина 25, последняя очистка 20, история 15.
pub fn health_score(
    disk: Option<(u64, u64)>,
    recycle: &RecycleBinInfo,
    last_clean_unix: u64,
    runs: u64,
) -> HealthBreakdown {
    let now = now_unix();
    let disk_pts = match disk {
        Some((free, total)) if total > 0 => {
            let pct = free as f64 / total as f64;
            if pct >= 0.25 {
                40
            } else if pct >= 0.15 {
                32
            } else if pct >= 0.08 {
                22
            } else {
                10
            }
        }
        Some(_) => 10,
        None => 0,
    };
    let recycle_pts = if !recycle.ok {
        12
    } else if recycle.bytes == 0 {
        25
    } else if recycle.bytes < 500 * 1024 * 1024 {
        20
    } else if recycle.bytes < 2 * 1024 * 1024 * 1024 {
        12
    } else {
        4
    };
    let cleanup_pts = if last_clean_unix == 0 {
        0
    } else {
        let age = now.saturating_sub(last_clean_unix);
        if age <= 7 * 86_400 {
            20
        } else if age <= 30 * 86_400 {
            12
        } else {
            5
        }
    };
    let history_pts = if runs >= 5 {
        15
    } else if runs >= 2 {
        10
    } else if runs >= 1 {
        6
    } else {
        0
    };
    HealthBreakdown {
        disk: disk_pts,
        recycle: recycle_pts,
        cleanup: cleanup_pts,
        history: history_pts,
    }
}

// ---------------------------------------------------------------------------
// Топ процессов по памяти (tasklist, только чтение)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ProcessMem {
    pub name: String,
    pub pid: u32,
    pub mem_bytes: u64,
}

/// Возвращает `limit` самых «прожорливых» по памяти процессов.
#[cfg(windows)]
pub fn top_memory_processes(limit: usize) -> Vec<ProcessMem> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let Ok(output) = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut list: Vec<ProcessMem> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        let fields: Vec<&str> = line.split("\",\"").collect();
        if fields.len() < 5 {
            continue;
        }
        let name = fields[0].trim_matches('"').to_string();
        let pid = fields[1]
            .trim_matches('"')
            .trim()
            .parse::<u32>()
            .unwrap_or(0);
        let mem_raw = fields[4].trim_matches('"');
        // Формат памяти в tasklist локализован («12 345 КБ», «12,345 K») —
        // берём только цифры (значение всегда в килобайтах).
        let digits: String = mem_raw.chars().filter(|c| c.is_ascii_digit()).collect();
        let kb = digits.parse::<u64>().unwrap_or(0);
        list.push(ProcessMem {
            name,
            pid,
            mem_bytes: kb.saturating_mul(1024),
        });
    }
    list.sort_by_key(|p| std::cmp::Reverse(p.mem_bytes));
    list.truncate(limit);
    list
}

#[cfg(not(windows))]
pub fn top_memory_processes(_limit: usize) -> Vec<ProcessMem> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Точка восстановления Windows (Checkpoint-Computer)
// ---------------------------------------------------------------------------

/// Создаёт точку восстановления Windows через скрытый PowerShell.
/// Может занять несколько секунд — вызывать из фонового потока.
#[cfg(windows)]
pub fn create_restore_point(description: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let desc = description.replace('\'', "''");
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $ErrorActionPreference = 'Stop'; Checkpoint-Computer -Description '{desc}' -RestorePointType 'MODIFY_SETTINGS'; Write-Output 'OK'"
    );
    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| crate::trf!("Не удалось запустить PowerShell: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => {
                return Err(crate::trf!(
                    "Не удалось дождаться создания точки восстановления: {e}"
                ));
            }
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| crate::trf!("Не удалось получить результат Checkpoint-Computer: {e}"))?;
    if timed_out {
        return Err(crate::i18n::tr(
            "Создание точки восстановления заняло слишком много времени (90 с).",
        )
        .to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() && stdout.contains("OK") {
        Ok(crate::i18n::tr("Точка восстановления Windows создана.").to_string())
    } else {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        Err(crate::trf!(
            "Не удалось создать точку восстановления ({}){}",
            output.status,
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ))
    }
}

#[cfg(not(windows))]
pub fn create_restore_point(_description: &str) -> Result<String, String> {
    Err(crate::i18n::tr("Точка восстановления поддерживается только в Windows.").to_string())
}

// ---------------------------------------------------------------------------
// Аудит и очистка пользовательского PATH
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathEntryKind {
    Valid,
    Missing,
    Duplicate,
    Empty,
}

#[derive(Debug, Clone)]
pub struct PathEntry {
    pub raw: String,
    pub expanded: String,
    pub kind: PathEntryKind,
}

#[derive(Debug, Clone, Default)]
pub struct PathAudit {
    pub entries: Vec<PathEntry>,
}

impl PathAudit {
    pub fn problem_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind != PathEntryKind::Valid)
            .count()
    }

    pub fn missing_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind == PathEntryKind::Missing)
            .count()
    }

    pub fn duplicate_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind == PathEntryKind::Duplicate)
            .count()
    }

    pub fn empty_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind == PathEntryKind::Empty)
            .count()
    }
}

/// Раскрывает `%ИМЯ%` в строке (как `ExpandEnvironmentStrings`).
pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let name = &after[..end];
            if !name.is_empty() && !name.contains('%') {
                if let Ok(val) = std::env::var(name) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn normalize_path_key(path: &str) -> String {
    path.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

#[cfg(windows)]
pub fn audit_user_path() -> Result<PathAudit, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags("Environment", KEY_READ)
        .map_err(|e| crate::trf!("Не удалось открыть HKCU\\Environment: {e}"))?;
    let raw = match key.get_raw_value("Path") {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PathAudit::default());
        }
        Err(e) => return Err(crate::trf!("Не удалось прочитать PATH пользователя: {e}")),
    };
    let units: Vec<u16> = raw
        .bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    let value = text.trim_end_matches('\0').to_string();

    let mut entries = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for part in value.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            entries.push(PathEntry {
                raw: String::new(),
                expanded: String::new(),
                kind: PathEntryKind::Empty,
            });
            continue;
        }
        let expanded = expand_env_vars(trimmed);
        let key_norm = normalize_path_key(&expanded);
        let kind = if !seen.insert(key_norm) {
            PathEntryKind::Duplicate
        } else if expanded.trim().trim_matches('"').is_empty()
            || !Path::new(expanded.trim().trim_matches('"')).exists()
        {
            PathEntryKind::Missing
        } else {
            PathEntryKind::Valid
        };
        entries.push(PathEntry {
            raw: trimmed.to_string(),
            expanded,
            kind,
        });
    }
    Ok(PathAudit { entries })
}

#[cfg(not(windows))]
pub fn audit_user_path() -> Result<PathAudit, String> {
    Ok(PathAudit::default())
}

#[cfg(windows)]
fn broadcast_environment_change() {
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageTimeoutW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }
    const HWND_BROADCAST: *mut c_void = 0xFFFF_usize as *mut c_void;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;
    let wide: Vec<u16> = "Environment"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut result = 0usize;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            3000,
            &mut result,
        );
    }
}

/// Убирает из пользовательского PATH пустые, отсутствующие и дублирующиеся записи.
/// Перед изменением делает `.reg`-бэкап `HKCU\Environment`; запись — `REG_EXPAND_SZ`.
#[cfg(windows)]
pub fn clean_user_path_bad() -> Result<String, String> {
    use winreg::RegKey;
    use winreg::RegValue;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ};

    let audit = audit_user_path()?;
    let bad = audit.problem_count();
    if bad == 0 {
        return Ok(crate::i18n::tr("В PATH пользователя нет проблемных записей.").to_string());
    }
    let cleaned: Vec<String> = audit
        .entries
        .iter()
        .filter(|e| e.kind == PathEntryKind::Valid)
        .map(|e| e.raw.clone())
        .collect();
    let joined = cleaned.join(";");

    let backup = crate::leftovers::backup_registry_key_or_placeholder("HKCU\\Environment", "path")?;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
        .map_err(|e| crate::trf!("Не удалось открыть HKCU\\Environment для записи: {e}"))?;
    let mut units: Vec<u16> = joined.encode_utf16().collect();
    units.push(0);
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    key.set_raw_value(
        "Path",
        &RegValue {
            bytes,
            vtype: REG_EXPAND_SZ,
        },
    )
    .map_err(|e| crate::trf!("Не удалось записать PATH пользователя: {e}"))?;
    broadcast_environment_change();
    Ok(crate::trf!(
        "PATH пользователя очищен: убрано проблемных записей — {bad}. Бэкап: {}",
        backup.display()
    ))
}

#[cfg(not(windows))]
pub fn clean_user_path_bad() -> Result<String, String> {
    Err(crate::i18n::tr("Очистка PATH поддерживается только в Windows.").to_string())
}

// ---------------------------------------------------------------------------
// HTML-отчёт об очистке
// ---------------------------------------------------------------------------

pub fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Сохраняет красивый автономный HTML-отчёт о сканировании/очистке.
pub fn save_html_report(report: &CleanReport, path: &Path) -> Result<(), String> {
    let mode_text = if report.mode == "apply" {
        crate::i18n::tr("Очистка (в Корзину)")
    } else {
        crate::i18n::tr("Просмотр (dry-run)")
    };
    let mut html = String::new();
    html.push_str(
        "<!DOCTYPE html>\n<html lang=\"ru\">\n<head>\n<meta charset=\"utf-8\">\n<title>Scrub — ",
    );
    html.push_str(&html_escape(&crate::i18n::tr("Отчёт об очистке")));
    html.push_str("</title>\n<style>\n");
    html.push_str(
        "body{font-family:'Segoe UI',Arial,sans-serif;background:#0d1420;color:#e8eef7;margin:0;padding:32px;}\
         .wrap{max-width:980px;margin:0 auto;}\
         h1{font-size:26px;margin:0 0 4px;}h2{font-size:17px;margin:28px 0 10px;color:#8ab4ff;}\
         .muted{color:#8a97ab;font-size:13px;}\
         .cards{display:flex;flex-wrap:wrap;gap:12px;margin:18px 0;}\
         .card{background:#161f2e;border:1px solid #2a384d;border-radius:12px;padding:14px 18px;min-width:150px;}\
         .card .v{font-size:22px;font-weight:700;color:#6aa8ff;}\
         .card .t{font-size:12px;color:#8a97ab;margin-top:2px;}\
         table{width:100%;border-collapse:collapse;background:#161f2e;border-radius:10px;overflow:hidden;}\
         th,td{padding:8px 10px;border-bottom:1px solid #243247;text-align:left;font-size:13px;}\
         th{background:#1b283b;color:#9fb6d9;font-weight:600;}\
         td.num{text-align:right;white-space:nowrap;}\
         .ok{color:#5fd38d;}.warn{color:#f0b45a;}.bad{color:#ff7b7b;}\
         footer{margin-top:24px;color:#6d7b90;font-size:12px;}\
         </style>\n</head>\n<body><div class=\"wrap\">\n",
    );
    let _ = writeln!(
        html,
        "<h1>Scrub — {}</h1>",
        html_escape(&crate::i18n::tr("Отчёт об очистке"))
    );
    let _ = writeln!(
        html,
        "<div class=\"muted\">{}: {} &nbsp;•&nbsp; {}: {} &nbsp;•&nbsp; Scrub v{}</div>",
        html_escape(&crate::i18n::tr("Сформирован")),
        html_escape(&format_unix_local_full(now_unix())),
        html_escape(&crate::i18n::tr("Режим")),
        html_escape(&mode_text),
        env!("CARGO_PKG_VERSION")
    );
    html.push_str("<div class=\"cards\">\n");
    let cards: Vec<(String, String)> = vec![
        (
            crate::i18n::tr("Найдено"),
            format!(
                "{} ({})",
                report.total_files_found,
                crate::cleaner::format_bytes(report.total_bytes_found)
            ),
        ),
        (
            crate::i18n::tr("В Корзину"),
            format!(
                "{} ({})",
                report.total_files_deleted,
                crate::cleaner::format_bytes(report.total_bytes_deleted)
            ),
        ),
        (
            crate::i18n::tr("Пустых папок удалено"),
            report.total_dirs_deleted.to_string(),
        ),
        (
            crate::i18n::tr("Пропущено/занято"),
            report.total_failed.to_string(),
        ),
        (
            crate::i18n::tr("Правил в отчёте"),
            report.rules.len().to_string(),
        ),
    ];
    for (title, value) in cards {
        let _ = writeln!(
            html,
            "<div class=\"card\"><div class=\"v\">{}</div><div class=\"t\">{}</div></div>",
            html_escape(&value),
            html_escape(&title)
        );
    }
    html.push_str("</div>\n");
    let _ = writeln!(
        html,
        "<h2>{}</h2>\n<table>\n<thead><tr>",
        html_escape(&crate::i18n::tr("Правила"))
    );
    for h in [
        crate::i18n::tr("Категория"),
        crate::i18n::tr("Правило"),
        crate::i18n::tr("Файлов"),
        crate::i18n::tr("Размер"),
        crate::i18n::tr("В Корзину"),
        crate::i18n::tr("Удалено, байт"),
        crate::i18n::tr("Папок"),
        crate::i18n::tr("Ошибок"),
    ] {
        let _ = write!(html, "<th>{}</th>", html_escape(&h));
    }
    html.push_str("</tr></thead>\n<tbody>\n");
    let mut rules: Vec<&crate::cleaner::RuleReport> = report.rules.iter().collect();
    rules.sort_by(|a, b| {
        b.bytes_found
            .cmp(&a.bytes_found)
            .then_with(|| a.name.cmp(&b.name))
    });
    for r in rules {
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num ok\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num {}\">{}</td></tr>",
            html_escape(&r.category),
            html_escape(&r.name),
            r.files_found,
            html_escape(&crate::cleaner::format_bytes(r.bytes_found)),
            r.files_deleted,
            r.bytes_deleted,
            r.dirs_deleted,
            if r.failed_items > 0 { "bad" } else { "" },
            r.failed_items
        );
    }
    html.push_str("</tbody>\n</table>\n");
    let _ = writeln!(
        html,
        "<footer>{} • {}</footer>\n</div></body></html>",
        html_escape(&crate::i18n::tr(
            "Файлы удаляются только в Корзину Windows и только после подтверждения."
        )),
        html_escape(&crate::i18n::tr(
            "Отчёт сформирован локально, без передачи данных в сеть."
        ))
    );
    fs::write(path, html.as_bytes())
        .map_err(|e| crate::trf!("Не удалось записать '{}': {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_vars_expand_correctly() {
        assert_eq!(expand_env_vars("plain"), "plain");
        assert_eq!(
            expand_env_vars("%UNKNOWN_VAR_SCRUB%"),
            "%UNKNOWN_VAR_SCRUB%"
        );
        unsafe {
            std::env::set_var("SCRUB_TEST_PATH_VAR", r"C:\Tools");
        }
        assert_eq!(
            expand_env_vars(r"%SCRUB_TEST_PATH_VAR%\bin"),
            r"C:\Tools\bin"
        );
        assert_eq!(expand_env_vars("100%"), "100%");
        assert_eq!(expand_env_vars("%%"), "%%");
    }

    #[test]
    fn html_escape_handles_special_chars() {
        assert_eq!(
            html_escape("<script>\"a&b'</script>"),
            "&lt;script&gt;&quot;a&amp;b&#39;&lt;/script&gt;"
        );
    }

    #[test]
    fn health_score_is_bounded() {
        let good = health_score(
            Some((300, 1000)),
            &RecycleBinInfo {
                ok: true,
                items: 0,
                bytes: 0,
            },
            now_unix(),
            10,
        );
        assert_eq!(good.total(), 100);
        let bad = health_score(None, &RecycleBinInfo::default(), 0, 0);
        assert_eq!(bad.total(), 12);
        assert!(good.total() <= 100);
    }

    #[test]
    fn storage_delta_uses_oldest_snapshot() {
        let history = vec![
            StorageSnapshot {
                unix: 1_000_000,
                date: "a".into(),
                free_bytes: 1_000,
                total_bytes: 2_000,
            },
            StorageSnapshot {
                unix: 1_000_000 + 10 * 86_400,
                date: "b".into(),
                free_bytes: 1_500,
                total_bytes: 2_000,
            },
        ];
        assert_eq!(storage_delta_7d(&history), Some(500));
        assert_eq!(storage_delta_7d(&history[..1]), None);
    }

    #[test]
    fn local_time_formatting_is_plausible() {
        let now = now_unix();
        let date = local_date(now);
        assert_eq!(date.len(), 10);
        assert!(date.starts_with("20"));
        let compact = timestamp_compact(now);
        assert_eq!(compact.len(), 15);
    }
}
