use crate::apps;
use crate::cleaner::is_blacklisted;
use clap::ValueEnum;
use serde::Serialize;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};
use winreg::{HKEY, RegKey};

/// Уровень уверенности, что найденный файл или ветка реестра — остаток именно этой программы
/// (по мотивам `ConfidenceLevel` из BCUninstaller).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ValueEnum)]
pub enum ConfidenceLevel {
    Low = 1,
    Medium = 2,
    High = 3,
}

impl ConfidenceLevel {
    pub fn label(self) -> &'static str {
        match self {
            ConfidenceLevel::High => "HIGH  ",
            ConfidenceLevel::Medium => "MEDIUM",
            ConfidenceLevel::Low => "LOW   ",
        }
    }
}

/// Тип найденного остатка.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LeftoverKind {
    Directory,
    RegistryKey,
}

/// Один найденный остаток (на диске или в реестре).
#[derive(Debug, Clone, Serialize)]
pub struct LeftoverItem {
    pub kind: LeftoverKind,
    pub path: String,
    pub confidence: ConfidenceLevel,
    pub reason: String,
}

/// Жёсткий чёрный список системных и общих веток реестра, которые нельзя трогать.
const REGISTRY_BLACKLIST: &[&str] = &[
    "microsoft",
    "windows",
    "classes",
    "policies",
    "amd",
    "nvidia",
    "intel",
    "wow6432node",
    "registeredapplications",
    "mozilla",
];

struct RegRoot {
    hive: HKEY,
    hive_name: &'static str,
    subkey_path: &'static str,
}

const REG_ROOTS: &[RegRoot] = &[
    RegRoot {
        hive: HKEY_CURRENT_USER,
        hive_name: "HKCU",
        subkey_path: "Software",
    },
    RegRoot {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey_path: "SOFTWARE",
    },
    RegRoot {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey_path: r"SOFTWARE\Wow6432Node",
    },
];

/// Очищает название программы от скобок вроде `(x64)`, `(64-bit)` и номеров версий в конце.
/// Например: `"7-Zip 26.06 (x64 edition)"` -> `"7-zip"`.
pub fn clean_app_name(raw: &str) -> String {
    // 1. Убираем всё в круглых скобках (...)
    let mut no_parens = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => no_parens.push(ch),
            _ => {}
        }
    }

    // 2. Убираем слова-версии с конца (например: `26.06`, `v1.2.3`, `x64`, `x86`)
    let mut parts: Vec<&str> = no_parens.split_whitespace().collect();
    while let Some(last) = parts.last() {
        let lower = last.to_lowercase();
        let looks_like_version = lower == "x64"
            || lower == "x86"
            || lower == "edition"
            || (lower.starts_with('v')
                && lower.len() > 1
                && lower[1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit()))
            || lower.chars().all(|c| c.is_ascii_digit() || c == '.');
        if looks_like_version {
            parts.pop();
        } else {
            break;
        }
    }

    parts.join(" ").trim().to_lowercase()
}

/// Проверяет, запрещён ли ключ реестра (системные ветки и слишком короткие имена).
fn is_registry_blacklisted(key_name: &str) -> bool {
    let lower = key_name.trim().to_lowercase();
    if lower.len() < 3 {
        return true;
    }
    REGISTRY_BLACKLIST.iter().any(|blocked| lower == *blocked)
}

/// Оценивает уровень уверенности для имени папки или ключа реестра.
fn evaluate_match(
    item_name: &str,
    app_clean: &str,
    pub_clean: Option<&str>,
) -> Option<(ConfidenceLevel, String)> {
    let name_lower = item_name.trim().to_lowercase();
    if name_lower.is_empty() {
        return None;
    }

    // High: точное совпадение с очищенным названием, длина >= 4
    if app_clean.len() >= 4 && name_lower == app_clean {
        return Some((
            ConfidenceLevel::High,
            crate::i18n::tr("точное совпадение с названием программы"),
        ));
    }

    // Medium: имя содержит название программы (длина >= 4)
    if app_clean.len() >= 4 && name_lower.contains(app_clean) {
        return Some((
            ConfidenceLevel::Medium,
            crate::i18n::tr("имя содержит название программы"),
        ));
    }

    // Low: совпадение только по издателю
    if let Some(p) = pub_clean
        && p.len() >= 3
        && name_lower == p
    {
        return Some((
            ConfidenceLevel::Low,
            crate::i18n::tr("совпадение только по издателю — внутри могут быть другие программы!"),
        ));
    }

    None
}

/// Ищет остатки на диске: %LOCALAPPDATA%, %APPDATA%, %PROGRAMDATA%
/// (верхний уровень и 1 уровень вложенности для папок вида `Издатель\Программа`).
fn scan_disk(
    app_clean: &str,
    pub_clean: Option<&str>,
    seen: &mut HashSet<String>,
) -> Vec<LeftoverItem> {
    let mut found = Vec::new();
    let env_vars = ["LOCALAPPDATA", "APPDATA", "PROGRAMDATA"];

    for var in env_vars {
        let Ok(base_str) = env::var(var) else {
            continue;
        };
        let base_path = PathBuf::from(&base_str);
        if !base_path.is_dir() {
            continue;
        }

        let Ok(entries) = fs::read_dir(&base_path) else {
            continue;
        };

        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(folder_name) = path.file_name().map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            let path_str = path.to_string_lossy().into_owned();

            if is_blacklisted(&path_str) {
                continue;
            }

            if let Some((conf, reason)) = evaluate_match(&folder_name, app_clean, pub_clean)
                && seen.insert(path_str.to_lowercase())
            {
                found.push(LeftoverItem {
                    kind: LeftoverKind::Directory,
                    path: path_str,
                    confidence: conf,
                    reason: reason.to_string(),
                });
            }

            // Если это папка издателя (или просто верхняя папка), проверяем 1 уровень внутрь
            // на совпадение формата `Издатель\Программа`.
            let is_pub_folder =
                pub_clean.is_some_and(|p| p.len() >= 3 && folder_name.to_lowercase().contains(p));
            if is_pub_folder && let Ok(sub_entries) = fs::read_dir(&path) {
                for sub in sub_entries.filter_map(|e| e.ok()) {
                    let sub_path = sub.path();
                    if !sub_path.is_dir() {
                        continue;
                    }
                    let Some(sub_name) = sub_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                    else {
                        continue;
                    };
                    let sub_str = sub_path.to_string_lossy().into_owned();
                    if is_blacklisted(&sub_str) {
                        continue;
                    }
                    if app_clean.len() >= 4
                        && sub_name.to_lowercase().contains(app_clean)
                        && seen.insert(sub_str.to_lowercase())
                    {
                        found.push(LeftoverItem {
                            kind: LeftoverKind::Directory,
                            path: sub_str,
                            confidence: ConfidenceLevel::Medium,
                            reason: crate::i18n::tr("совпадение в папке Издатель\\Программа")
                                .to_string(),
                        });
                    }
                }
            }
        }
    }

    found
}

/// Ищет остатки в реестре: HKCU\Software, HKLM\SOFTWARE, HKLM\SOFTWARE\Wow6432Node.
fn scan_registry(
    app_clean: &str,
    pub_clean: Option<&str>,
    seen: &mut HashSet<String>,
) -> Vec<LeftoverItem> {
    let mut found = Vec::new();

    for root_def in REG_ROOTS {
        let root = RegKey::predef(root_def.hive);
        let Ok(base_key) = root.open_subkey_with_flags(root_def.subkey_path, KEY_READ) else {
            continue;
        };

        for subkey_name in base_key.enum_keys().filter_map(|k| k.ok()) {
            if is_registry_blacklisted(&subkey_name) {
                continue;
            }

            let full_path = format!(
                "{}\\{}\\{}",
                root_def.hive_name, root_def.subkey_path, subkey_name
            );

            if let Some((conf, reason)) = evaluate_match(&subkey_name, app_clean, pub_clean)
                && seen.insert(full_path.to_lowercase())
            {
                found.push(LeftoverItem {
                    kind: LeftoverKind::RegistryKey,
                    path: full_path.clone(),
                    confidence: conf,
                    reason: reason.to_string(),
                });
            }

            // Проверяем 1 уровень внутрь для формата `Издатель\Программа`
            let is_pub_key =
                pub_clean.is_some_and(|p| p.len() >= 3 && subkey_name.to_lowercase().contains(p));
            if is_pub_key
                && let Ok(vendor_key) = base_key.open_subkey_with_flags(&subkey_name, KEY_READ)
            {
                for child_name in vendor_key.enum_keys().filter_map(|k| k.ok()) {
                    if is_registry_blacklisted(&child_name) {
                        continue;
                    }
                    if app_clean.len() >= 4 && child_name.to_lowercase().contains(app_clean) {
                        let child_full = format!("{full_path}\\{child_name}");
                        if seen.insert(child_full.to_lowercase()) {
                            found.push(LeftoverItem {
                                kind: LeftoverKind::RegistryKey,
                                path: child_full,
                                confidence: ConfidenceLevel::Medium,
                                reason: crate::i18n::tr("совпадение в ветке Издатель\\Программа")
                                    .to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    found
}

/// Делает безопасное имя файла для `.reg`-бэкапа.
fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Проверяет, можно ли реально писать файлы в указанную папку.
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".scrub-write-test-{}", std::process::id()));
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Надёжно определяет папку для `.reg`-бэкапов:
/// 1) `backups` рядом с `.exe`, если туда можно писать;
/// 2) иначе `%LOCALAPPDATA%\Scrub\backups`;
/// 3) иначе `backups` в текущей папке.
pub fn backups_dir() -> PathBuf {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join("backups");
        if fs::create_dir_all(&candidate).is_ok() && is_dir_writable(&candidate) {
            return candidate;
        }
    }

    if let Ok(local) = env::var("LOCALAPPDATA") {
        let candidate = PathBuf::from(local).join("Scrub").join("backups");
        if fs::create_dir_all(&candidate).is_ok() && is_dir_writable(&candidate) {
            return candidate;
        }
    }

    let fallback = PathBuf::from("backups");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

/// Папка данных программы (рядом с `backups`: папка `.exe` или `%LOCALAPPDATA%\Scrub`).
pub fn data_dir() -> PathBuf {
    let backups = backups_dir();
    match backups.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Разбирает полный путь вида `HKCU\Software\Foo` или `HKLM\SOFTWARE\Bar`
/// на корневую ветку и относительный путь ключа.
/// Разбирает полный путь ветки реестра (`HKCU\...` / `HKLM\...`) на корень и подраздел.
pub fn parse_reg_path(full_key_path: &str) -> Result<(HKEY, String), String> {
    let trimmed = full_key_path.trim().trim_start_matches('\\');
    let (hive_part, subkey) = trimmed
        .split_once('\\')
        .ok_or_else(|| crate::trf!("Некорректный путь реестра: '{full_key_path}'"))?;
    let hive = match hive_part.to_ascii_uppercase().as_str() {
        "HKLM" | "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKCU" | "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        other => return Err(crate::trf!("Неподдерживаемая ветка реестра: '{other}'")),
    };
    Ok((hive, subkey.trim_end_matches('\\').to_string()))
}

/// Экспортирует ветку реестра в `<backups>\<safe_name>_<timestamp>.reg`.
/// Если бэкап не удался — возвращает `Err`, и удаление ОТМЕНЯЕТСЯ.
pub fn backup_registry_key(full_key_path: &str) -> Result<PathBuf, String> {
    let backups = backups_dir();
    fs::create_dir_all(&backups).map_err(|e| {
        crate::trf!(
            "Не удалось создать папку бэкапов '{}': {e}",
            backups.display()
        )
    })?;

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let safe_name = sanitize_filename(full_key_path);
    let backup_path = backups.join(format!("{safe_name}_{timestamp}.reg"));

    // Используем полные имена веток — их понимает reg.exe в любой версии Windows.
    let canonical_key = if let Ok((hive, sub)) = parse_reg_path(full_key_path) {
        let hive_name = if hive == HKEY_LOCAL_MACHINE {
            "HKEY_LOCAL_MACHINE"
        } else {
            "HKEY_CURRENT_USER"
        };
        format!("{hive_name}\\{sub}")
    } else {
        full_key_path.to_string()
    };

    let output = Command::new("reg")
        .args([
            "export",
            &canonical_key,
            &backup_path.to_string_lossy(),
            "/y",
        ])
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить `reg export`: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(crate::trf!(
            "`reg export` вернул ошибку ({}){} — удаление ветки ОТМЕНЕНО!",
            output.status,
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ));
    }

    // Дополнительная проверка: файл действительно создан и не пустой
    let size = fs::metadata(&backup_path).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return Err(
            crate::i18n::tr("Файл бэкапа пустой или не создан — удаление ветки ОТМЕНЕНО!")
                .to_string(),
        );
    }

    Ok(backup_path)
}

/// Делает `.reg`-бэкап ветки, а если ветки ещё нет — корректный `.reg`-файл-заглушку
/// (UTF-16LE с BOM). Используется перед изменением/созданием ключей вроде `StartupApproved`.
/// Любая ошибка означает отмену изменения.
pub fn backup_registry_key_or_placeholder(
    full_key_path: &str,
    prefix: &str,
) -> Result<PathBuf, String> {
    if registry_key_exists(full_key_path) {
        return backup_registry_key(full_key_path);
    }

    let backups = backups_dir();
    fs::create_dir_all(&backups).map_err(|e| {
        crate::trf!(
            "Не удалось создать папку бэкапов '{}': {e}",
            backups.display()
        )
    })?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = backups.join(format!(
        "{}_{}_{}.reg",
        sanitize_filename(prefix),
        sanitize_filename(full_key_path),
        timestamp
    ));

    let text = "Windows Registry Editor Version 5.00\r\n\r\n; Scrub: this registry key did not exist before the change.\r\n";
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&path, &bytes)
        .map_err(|e| crate::trf!("Не удалось сохранить бэкап '{}': {e}", path.display()))?;
    if fs::metadata(&path).map(|m| m.len()).unwrap_or(0) == 0 {
        return Err(
            crate::i18n::tr("Файл бэкапа получился пустым — изменение ОТМЕНЕНО!").to_string(),
        );
    }
    Ok(path)
}

/// Проверяет, существует ли ещё ветка реестра (например, запись `Uninstall` программы).
pub fn registry_key_exists(full_key_path: &str) -> bool {
    let Ok((hive, subkey)) = parse_reg_path(full_key_path) else {
        return false;
    };
    RegKey::predef(hive).open_subkey(&subkey).is_ok()
}

/// Возвращает список `.reg`-бэкапов из папки `backups` (сначала новые).
pub fn list_backups() -> Vec<PathBuf> {
    let dir = backups_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("reg"))
        })
        .collect();
    files.sort_by(|a, b| {
        let ma = fs::metadata(a).and_then(|m| m.modified()).ok();
        let mb = fs::metadata(b).and_then(|m| m.modified()).ok();
        mb.cmp(&ma)
    });
    files
}

/// Восстанавливает реестр из `.reg`-бэкапа через `reg import`.
pub fn restore_registry_backup(backup_path: &Path) -> Result<String, String> {
    if !backup_path.is_file() {
        return Err(crate::trf!(
            "Файл бэкапа не найден: {}",
            backup_path.display()
        ));
    }
    let output = Command::new("reg")
        .args(["import", &backup_path.to_string_lossy()])
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить `reg import`: {e}"))?;
    if output.status.success() {
        Ok(crate::trf!(
            "Реестр восстановлен из {}",
            backup_path.display()
        ))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(crate::trf!(
            "`reg import` вернул ошибку ({}): {}",
            output.status,
            stderr.trim()
        ))
    }
}

/// Удаляет старые `.reg`-бэкапы, оставляя `keep` самых свежих.
/// Возвращает количество удалённых файлов.
pub fn prune_backups(keep: usize) -> Result<usize, String> {
    let files = list_backups();
    if files.len() <= keep {
        return Ok(0);
    }
    let mut removed = 0usize;
    for path in files.into_iter().skip(keep) {
        trash::delete(&path).map_err(|e| {
            crate::trf!(
                "Не удалось отправить старый бэкап в Корзину '{}': {e}",
                path.display()
            )
        })?;
        removed += 1;
    }
    Ok(removed)
}

/// Удаляет ветку реестра штатным API Windows (winreg), без запуска `reg.exe`.
/// Если ключ уже отсутствует — считается успешным результатом.
pub fn delete_registry_key(full_key_path: &str) -> Result<(), String> {
    let (hive, subkey) = parse_reg_path(full_key_path)?;
    let root = RegKey::predef(hive);
    match root.delete_subkey_all(&subkey) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(crate::trf!(
            "Не удалось удалить ветку реестра '{full_key_path}': {err}"
        )),
    }
}

/// Удаляет значение реестра штатным API Windows (winreg), без запуска `reg.exe`.
/// Если значения уже нет — считается успешным результатом.
pub fn delete_registry_value(full_key_path: &str, value_name: &str) -> Result<(), String> {
    let (hive, subkey) = parse_reg_path(full_key_path)?;
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(&subkey, KEY_READ | KEY_WRITE) {
        Ok(k) => k,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(crate::trf!(
                "Не удалось открыть ветку реестра '{full_key_path}': {err}"
            ));
        }
    };
    match key.delete_value(value_name) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(crate::trf!(
            "Не удалось удалить значение '{value_name}' из '{full_key_path}': {err}"
        )),
    }
}

// ---------------------------------------------------------------------------
// «Найти все остатки»: общий поиск папок и веток, не привязанных к установленным программам
// ---------------------------------------------------------------------------

/// Фрагменты имён, которые никогда не считаются остатками (система, безопасность, оборудование).
const ALL_SCAN_PROTECTED_FRAGMENTS: &[&str] = &[
    "microsoft",
    "windows",
    "winnt",
    "system32",
    "syswow64",
    "defender",
    "antivirus",
    "firewall",
    "kaspersky",
    "bitdefender",
    "dr.web",
    "drweb",
    "malwarebytes",
    "norton",
    "mcafee",
    "nvidia",
    "realtek",
    "synaptics",
    "khronos",
    "firmware",
    "amd",
    "ati technologies",
    "asus",
    "gigabyte",
    "lenovo",
    "easyanticheat",
    "battleye",
    "palo alto",
    "openssh",
    "dotnet",
    "qtproject",
    "defaultuserenvironment",
];

/// Короткие/служебные имена, защищённые только при точном совпадении слова.
const ALL_SCAN_PROTECTED_TOKENS: &[&str] = &[
    "amd", "ati", "avg", "eset", "avast", "intel", "system", "driver", "drivers", "bios", "uefi",
    "boot", "security", "runtime", "host", "svchost", "kernel", "service", "services", "oem",
    "dotnet", "openssh", "javasoft",
];

/// Служебные папки в AppData/ProgramData, которые нельзя показывать как остатки программ.
const ALL_SCAN_DIR_SKIP: &[&str] = &[
    "microsoft",
    "microsoftedge",
    "packages",
    "programs",
    "temp",
    "tmp",
    "connecteddevicesplatform",
    "crashdumps",
    "d3dscache",
    "placeholdertilelogo",
    "publishercache",
    "virtualstore",
    "coms",
    "comms",
    "application data",
    "inetcaches",
    "history",
    "usoshared",
    "usoprivate",
    "package cache",
    "regidlebackup",
    "windows",
    "desktop",
    "documents",
    "downloads",
    "cache",
    "cef",
    "dbg",
    "elevateddiagnostics",
    "crashreportclient",
    "downloaded installations",
    ".identityservice",
    "softwaredistribution",
    "peerdistrepub",
    "placeholdertilelogofolder",
    "publisherscache",
    "publishers",
    "speech",
    "ssh",
    "sentry",
    "boost_interprocess",
];

/// Служебные ветки HKCU\Software / HKLM\SOFTWARE, которые нельзя показывать как остатки.
const ALL_SCAN_REG_SKIP: &[&str] = &[
    "clients",
    "registeredapplications",
    "classes",
    "policies",
    "wow6432node",
    "microsoft",
    "windows",
    "syncengines",
    "descriptions",
    "appmanagement",
    "control panel",
    "applications",
    "appdatalow",
    "console",
    "colors",
    "fonts",
    "keyboard layout",
    "multimedia",
    "network",
    "odbc",
    "printers",
    "session manager",
    "telephony",
    "users",
    "vb and vba program settings",
    "deviceinfo",
    "changetracker",
    "auep",
    "inextuuid",
    "nfwfp",
    "rtlsetup",
];

/// Разбивает строку на слова из букв/цифр длиной от 3 символов (в нижнем регистре).
fn text_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(|t| t.to_lowercase())
        .filter(|t| t.chars().count() >= 3 && t.chars().any(|c| c.is_alphabetic()))
        .collect()
}

fn is_guid_like(name: &str) -> bool {
    let s = name.trim().trim_matches(|c| c == '{' || c == '}');
    if s.len() != 36 {
        return false;
    }
    s.chars().enumerate().all(|(i, c)| match i {
        8 | 13 | 18 | 23 => c == '-',
        _ => c.is_ascii_hexdigit(),
    })
}

fn is_protected_all_scan_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    if lower.chars().filter(|c| c.is_alphanumeric()).count() < 3 {
        return true;
    }
    if ALL_SCAN_PROTECTED_FRAGMENTS
        .iter()
        .any(|p| lower == *p || lower.contains(p))
    {
        return true;
    }
    if is_guid_like(&lower) {
        return true;
    }
    let toks = text_tokens(&lower);
    ALL_SCAN_PROTECTED_TOKENS
        .iter()
        .any(|p| toks.iter().any(|t| t == p))
}

/// Служебные слова издателей/названий, которые не считаются «установленной программой»
/// (иначе папка «Software» или «Games» считалась бы установленной у всех подряд).
const INSTALLED_STOPWORDS: &[&str] = &[
    "inc",
    "ltd",
    "llc",
    "corp",
    "corporation",
    "gmbh",
    "limited",
    "the",
    "and",
    "for",
    "with",
    "software",
    "technologies",
    "technology",
    "systems",
    "solutions",
    "labs",
    "studio",
    "studios",
    "interactive",
    "entertainment",
    "games",
    "media",
    "digital",
    "group",
    "company",
    "international",
    "team",
    "official",
    "project",
    "app",
    "apps",
    "desktop",
    "client",
    "browser",
    "launcher",
    "update",
    "updater",
    "service",
    "services",
    "tools",
    "utility",
    "utilities",
    "pro",
    "plus",
    "free",
    "version",
    "edition",
    "x64",
    "x86",
    "windows",
    "microsoft",
];

/// Название без пробелов/пунктуации в нижнем регистре: «Epic Games Launcher» -> «epicgameslauncher».
fn compact_name(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Индекс слов и «склеенных» названий установленных программ: записи `Uninstall`
/// плюс папки программ в `%LOCALAPPDATA%\Programs`, `Program Files`, `Program Files (x86)`.
fn installed_index() -> (HashSet<String>, Vec<String>) {
    let mut tokens = HashSet::new();
    let mut clean_names: Vec<String> = Vec::new();

    fn add_name(raw: &str, tokens: &mut HashSet<String>, clean_names: &mut Vec<String>) {
        for t in text_tokens(raw) {
            if !INSTALLED_STOPWORDS.contains(&t.as_str()) {
                tokens.insert(t);
            }
        }
        let compact = compact_name(raw);
        if compact.chars().count() >= 3 {
            clean_names.push(compact);
        }
    }

    for app in apps::list_installed_apps(true) {
        add_name(&app.display_name, &mut tokens, &mut clean_names);
        add_name(&app.publisher, &mut tokens, &mut clean_names);
        let location = app
            .install_location
            .trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/']);
        if let Some(base) = Path::new(location).file_name().and_then(|n| n.to_str()) {
            add_name(base, &mut tokens, &mut clean_names);
            let clean = clean_app_name(base);
            if clean.chars().count() >= 3 {
                let compact = compact_name(&clean);
                if compact.chars().count() >= 3 {
                    clean_names.push(compact);
                }
            }
        }
    }

    // Программы, установленные без записи в Uninstall (per-user и портативные).
    let mut app_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(local) = env::var("LOCALAPPDATA") {
        app_dirs.push(PathBuf::from(local).join("Programs"));
    }
    for var in ["PROGRAMFILES", "PROGRAMFILES(X86)"] {
        if let Ok(pf) = env::var(var) {
            app_dirs.push(PathBuf::from(pf));
        }
    }
    const SKIP_APP_DIRS: &[&str] = &[
        "common files",
        "windowsapps",
        "modifiablewindowsapps",
        "reference assemblies",
        "internet explorer",
        "windows defender",
        "windows nt",
        "windows mail",
        "windows media player",
        "windows multimedia platform",
        "windows portable devices",
        "windows sidebar",
        "windows security",
        "uninstall information",
    ];
    for dir in app_dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if SKIP_APP_DIRS.contains(&name.trim().to_lowercase().as_str()) {
                continue;
            }
            add_name(&name, &mut tokens, &mut clean_names);
        }
    }

    clean_names.sort();
    clean_names.dedup();
    (tokens, clean_names)
}

/// Похоже ли имя папки/ветки на установленную программу (или её издателя).
fn matches_installed(
    candidate: &str,
    installed_tokens: &HashSet<String>,
    clean_names: &[String],
) -> bool {
    let toks = text_tokens(candidate);
    if toks.is_empty() && compact_name(candidate).is_empty() {
        return true;
    }
    if toks.iter().any(|t| installed_tokens.contains(t)) {
        return true;
    }
    let cc = compact_name(candidate);
    cc.chars().count() >= 4
        && clean_names
            .iter()
            .any(|n| n.chars().count() >= 4 && (n.contains(cc.as_str()) || cc.contains(n.as_str())))
}

/// Является ли путь ярлыком/точкой монтирования (junction/symlink) — такие папки
/// (например, локализованные `ProgramData\Документы`) не считаются остатками.
fn is_reparse_dir(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        match fs::symlink_metadata(path) {
            Ok(md) => {
                md.file_type().is_symlink()
                    || (md.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            }
            Err(_) => true,
        }
    }
    #[cfg(not(windows))]
    {
        fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
    }
}

/// Ищет папки-«сироты» верхнего уровня в %LOCALAPPDATA%, %APPDATA%, %PROGRAMDATA%,
/// которые не соответствуют ни одной установленной программе.
fn scan_disk_all(seen: &mut HashSet<String>) -> Vec<LeftoverItem> {
    let (installed_tokens, clean_names) = installed_index();
    let mut found = Vec::new();

    for var in ["LOCALAPPDATA", "APPDATA", "PROGRAMDATA"] {
        let Ok(base_str) = env::var(var) else {
            continue;
        };
        let base_path = PathBuf::from(&base_str);
        if !base_path.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&base_path) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !is_reparse_dir(p))
            .collect();
        dirs.sort();

        for path in dirs {
            let Some(folder_name) = path.file_name().map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            let lower = folder_name.trim().to_lowercase();
            let path_str = path.to_string_lossy().into_owned();
            if is_blacklisted(&path_str)
                || is_protected_all_scan_name(&folder_name)
                || ALL_SCAN_DIR_SKIP.contains(&lower.as_str())
                || matches_installed(&folder_name, &installed_tokens, &clean_names)
            {
                continue;
            }
            if seen.insert(path_str.to_lowercase()) {
                found.push(LeftoverItem {
                    kind: LeftoverKind::Directory,
                    path: path_str,
                    confidence: ConfidenceLevel::High,
                    reason: crate::trf!(
                        "папка «{folder_name}» не соответствует ни одной установленной программе"
                    ),
                });
            }
        }
    }

    found
}

/// Ищет ветки-«сироты» верхнего уровня в HKCU\Software, HKLM\SOFTWARE,
/// HKLM\SOFTWARE\Wow6432Node, не соответствующие установленным программам.
fn scan_registry_all(seen: &mut HashSet<String>) -> Vec<LeftoverItem> {
    let (installed_tokens, clean_names) = installed_index();
    let mut found = Vec::new();

    for root_def in REG_ROOTS {
        let root = RegKey::predef(root_def.hive);
        let Ok(base_key) = root.open_subkey_with_flags(root_def.subkey_path, KEY_READ) else {
            continue;
        };
        let mut names: Vec<String> = base_key.enum_keys().filter_map(|k| k.ok()).collect();
        names.sort();

        for subkey_name in names {
            let lower = subkey_name.trim().to_lowercase();
            if is_registry_blacklisted(&subkey_name)
                || is_protected_all_scan_name(&subkey_name)
                || ALL_SCAN_REG_SKIP.contains(&lower.as_str())
                || is_guid_like(&subkey_name)
                || matches_installed(&subkey_name, &installed_tokens, &clean_names)
            {
                continue;
            }
            let full_path = format!(
                "{}\\{}\\{}",
                root_def.hive_name, root_def.subkey_path, subkey_name
            );
            if seen.insert(full_path.to_lowercase()) {
                found.push(LeftoverItem {
                    kind: LeftoverKind::RegistryKey,
                    path: full_path,
                    confidence: ConfidenceLevel::High,
                    reason: crate::trf!(
                        "ветка «{subkey_name}» не соответствует ни одной установленной программе"
                    ),
                });
            }
        }
    }

    found
}

/// Ищет остатки ВСЕХ программ: папки в AppData/ProgramData и ветки реестра,
/// которые не соответствуют ни одной установленной программе (из списка Uninstall).
/// Системные, защищённые и служебные пути исключаются. Ничего не удаляет.
pub fn find_all_leftovers(min_confidence: ConfidenceLevel) -> Vec<LeftoverItem> {
    let mut seen = HashSet::new();
    let mut items = scan_disk_all(&mut seen);
    items.extend(scan_registry_all(&mut seen));
    items.retain(|i| i.confidence >= min_confidence);
    items.sort_by(|a, b| b.confidence.cmp(&a.confidence).then(a.path.cmp(&b.path)));
    items
}

/// Ищет остатки: если не заданы ни название, ни издатель — запускает общий поиск
/// по всем программам (`find_all_leftovers`), иначе ищет по названию/издателю.
pub fn find_leftovers_auto(
    name: &str,
    publisher: Option<&str>,
    min_confidence: ConfidenceLevel,
) -> Vec<LeftoverItem> {
    let has_name = !name.trim().is_empty();
    let has_publisher = publisher.is_some_and(|p| !p.trim().is_empty());
    if !has_name && !has_publisher {
        find_all_leftovers(min_confidence)
    } else {
        find_leftovers(name, publisher, min_confidence)
    }
}

/// Ищет остатки на диске и в реестре (возвращает отсортированный список для CLI и GUI).
pub fn find_leftovers(
    name: &str,
    publisher: Option<&str>,
    min_confidence: ConfidenceLevel,
) -> Vec<LeftoverItem> {
    let app_clean = clean_app_name(name);
    let pub_clean = publisher
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty());

    if app_clean.len() < 4 && pub_clean.is_none() {
        return Vec::new();
    }

    let mut seen = HashSet::new();
    let mut items = scan_disk(&app_clean, pub_clean.as_deref(), &mut seen);
    items.extend(scan_registry(&app_clean, pub_clean.as_deref(), &mut seen));

    items.retain(|i| i.confidence >= min_confidence);
    items.sort_by(|a, b| b.confidence.cmp(&a.confidence).then(a.path.cmp(&b.path)));
    items
}

/// Безопасно удаляет ОДИН остаток уровня `HIGH`:
/// папку — строго в Корзину (`trash::delete`), ветку реестра — только после `.reg`-бэкапа.
pub fn remove_high_leftover(item: &LeftoverItem) -> Result<String, String> {
    if item.confidence != ConfidenceLevel::High {
        return Err(
            crate::i18n::tr("Пропущено: автоматически удаляются только позиции HIGH").to_string(),
        );
    }

    match item.kind {
        LeftoverKind::Directory => {
            let leaf = Path::new(&item.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if is_blacklisted(&item.path)
                || is_protected_all_scan_name(leaf)
                || is_reparse_dir(Path::new(&item.path))
            {
                return Err(crate::trf!(
                    "Пропущено: путь '{}' защищён (системный/чёрный список)",
                    item.path
                ));
            }
            trash::delete(&item.path)
                .map(|()| crate::trf!("В Корзину: {}", item.path))
                .map_err(|e| crate::trf!("Ошибка удаления '{}': {e}", item.path))
        }
        LeftoverKind::RegistryKey => {
            let leaf = item.path.rsplit('\\').next().unwrap_or("");
            if is_protected_all_scan_name(leaf) || is_registry_blacklisted(leaf) {
                return Err(crate::trf!(
                    "Пропущено: ветка реестра '{}' защищена",
                    item.path
                ));
            }
            let backup_file = backup_registry_key(&item.path)?;
            match delete_registry_key(&item.path) {
                Ok(()) => Ok(crate::trf!(
                    "Удалена ветка (бэкап: {})",
                    backup_file.display()
                )),
                Err(err) => Err(crate::trf!(
                    "{err}. Бэкап сохранён: {}",
                    backup_file.display()
                )),
            }
        }
    }
}

/// Главная функция поиска (и опционального безопасного удаления) остатков.
pub fn run_leftovers(
    name: &str,
    publisher: Option<&str>,
    apply: bool,
    min_confidence: ConfidenceLevel,
) {
    let app_clean = clean_app_name(name);
    let pub_clean = publisher
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty());
    let all_mode = name.trim().is_empty() && pub_clean.is_none();

    println!("{}", crate::trf!("\n=== Поиск остатков ==="));
    if all_mode {
        println!(
            "{}",
            crate::trf!("Запрос:    все остатки (без названия программы)")
        );
        println!(
            "{}",
            crate::trf!(
                "Сканируются: %LOCALAPPDATA%, %APPDATA%, %PROGRAMDATA% и HKCU\\Software, HKLM\\SOFTWARE, Wow6432Node"
            )
        );
    } else {
        println!(
            "{}",
            crate::trf!("Запрос:    \"{name}\" -> нормализовано: \"{app_clean}\"")
        );
        if let Some(p) = &pub_clean {
            println!("{}", crate::trf!("Издатель:  \"{p}\""));
        }
    }
    println!(
        "{}",
        crate::trf!(
            "Режим:     {}",
            if apply {
                crate::i18n::tr("ПРИМЕНЕНИЕ (--apply, удаляются ТОЛЬКО HIGH)")
            } else {
                crate::i18n::tr("ТОЛЬКО ПРОСМОТР (--dry-run, ничего не удаляется)")
            }
        )
    );

    if !all_mode && app_clean.len() < 4 && pub_clean.is_none() {
        println!(
            "{}",
            crate::trf!(
                "Предупреждение: очищенное название \"{app_clean}\" короче 4 символов — это слишком опасно для поиска."
            )
        );
        return;
    }

    let items = find_leftovers_auto(name, publisher, min_confidence);

    if items.is_empty() {
        println!("{}", crate::trf!("\nОстатки не найдены."));
        return;
    }

    println!("{}", crate::trf!("\nНайдено позиций: {}\n", items.len()));
    for (idx, item) in items.iter().enumerate() {
        let kind_label = match item.kind {
            LeftoverKind::Directory => crate::i18n::tr("ПАПКА  "),
            LeftoverKind::RegistryKey => crate::i18n::tr("РЕЕСТР "),
        };
        println!(
            "{:>2}. [{}] [{}] {}",
            idx + 1,
            item.confidence.label(),
            kind_label,
            item.path
        );
        println!("{}", crate::trf!("    Причина: {}", item.reason));

        if !apply {
            continue;
        }

        // При --apply удаляем автоматически ТОЛЬКО High!
        match remove_high_leftover(item) {
            Ok(msg) => println!("    -> {msg}"),
            Err(err) => eprintln!("    -> {err}"),
        }
    }

    if !apply {
        println!(
            "{}",
            crate::trf!(
                "\nЧтобы применить безопасное удаление (только HIGH), добавь флаг --apply."
            )
        );
    }
}
