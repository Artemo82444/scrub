use crate::leftovers;
use std::env;
use std::fs;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
#[cfg(windows)]
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winreg::RegValue;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_BINARY};
use winreg::{HKEY, RegKey};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Источник записи автозагрузки — от него зависит способ отключения/удаления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupKind {
    /// Значение в ветке реестра `Run` / `RunOnce` (HKCU, HKLM или Wow6432Node).
    RegistryValue,
    /// Файл (обычно ярлык `.lnk`) в папке `Startup` пользователя или всех пользователей.
    StartupFolder,
    /// Задача планировщика с триггером «При входе в систему».
    ScheduledTask,
    /// Расширение браузера (Browser Helper Object, BHO) из реестра.
    BrowserHelper,
}

impl StartupKind {
    fn sort_rank(self) -> u8 {
        match self {
            StartupKind::RegistryValue => 0,
            StartupKind::StartupFolder => 1,
            StartupKind::ScheduledTask => 2,
            StartupKind::BrowserHelper => 3,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StartupItem {
    pub name: String,
    pub command: String,
    pub source: String,
    pub kind: StartupKind,
    /// Полный путь ветки реестра:
    /// - для `Run`/`RunOnce` — ветка, в которой лежит значение;
    /// - для BHO — текущий ключ CLSID (в основной ветке или в `AutorunsDisabled`).
    pub reg_key_full: String,
    /// Ветка `StartupApproved\...`, где Windows хранит статус «включено/отключено»
    /// (только для `RegistryValue` и `StartupFolder`).
    pub approved_key_full: String,
    /// Имя значения в `StartupApproved` (совпадает с именем записи/файла).
    pub approved_value_name: String,
    /// Запись снята с автозагрузки (отключена, но не удалена).
    pub is_disabled: bool,
    /// Для задач планировщика — папка задачи (например, `\` или `\Мои задачи\`).
    pub task_path: String,
    /// Для BHO — CLSID расширения и корневая ветка `...\Browser Helper Objects`.
    pub clsid: String,
    pub bho_root: String,
}

struct RunSource {
    hive: HKEY,
    hive_name: &'static str,
    subkey: &'static str,
    approved_branch: &'static str,
    label: &'static str,
}

const RUN_SOURCES: &[RunSource] = &[
    RunSource {
        hive: HKEY_CURRENT_USER,
        hive_name: "HKCU",
        subkey: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        approved_branch: "Run",
        label: "Реестр (HKCU, Run)",
    },
    RunSource {
        hive: HKEY_CURRENT_USER,
        hive_name: "HKCU",
        subkey: r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        approved_branch: "RunOnce",
        label: "Реестр (HKCU, RunOnce)",
    },
    RunSource {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        approved_branch: "Run",
        label: "Реестр (HKLM, Run)",
    },
    RunSource {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey: r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        approved_branch: "RunOnce",
        label: "Реестр (HKLM, RunOnce)",
    },
    RunSource {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey: r"SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Run",
        approved_branch: "Run32",
        label: "Реестр (HKLM, Run 32-бит)",
    },
    RunSource {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey: r"SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\RunOnce",
        approved_branch: "RunOnce32",
        label: "Реестр (HKLM, RunOnce 32-бит)",
    },
];

/// Корневые ветки BHO: 64-битная и 32-битная. Второй элемент — признак Wow6432Node.
const BHO_ROOTS: &[(&str, bool)] = &[
    (
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Browser Helper Objects",
        false,
    ),
    (
        r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Explorer\Browser Helper Objects",
        true,
    ),
];

fn approved_key_for(hive_name: &str, branch: &str) -> String {
    format!(
        "{hive_name}\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\{branch}"
    )
}

/// Читает бинарное значение `StartupApproved` и определяет, отключена ли запись.
/// `02 00 00 00 ...` — включено, `03/05/06/07 ...` — отключено.
fn approved_disabled(approved_key_full: &str, value_name: &str) -> bool {
    let Ok((hive, subkey)) = leftovers::parse_reg_path(approved_key_full) else {
        return false;
    };
    let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ) else {
        return false;
    };
    let Ok(raw) = key.get_raw_value(value_name) else {
        return false;
    };
    raw.bytes.len() >= 4 && matches!(raw.bytes[0], 3 | 5 | 6 | 7)
}

fn empty_item(
    name: String,
    command: String,
    source: String,
    kind: StartupKind,
    is_disabled: bool,
) -> StartupItem {
    StartupItem {
        name,
        command,
        source,
        kind,
        reg_key_full: String::new(),
        approved_key_full: String::new(),
        approved_value_name: String::new(),
        is_disabled,
        task_path: String::new(),
        clsid: String::new(),
        bho_root: String::new(),
    }
}

/// Собирает список программ из всех источников автозагрузки:
/// реестр `Run`/`RunOnce` (HKCU, HKLM, Wow6432Node), папки Startup,
/// задачи планировщика с триггером входа в систему и расширения браузеров (BHO).
pub fn list_startup_items() -> Vec<StartupItem> {
    let mut items = Vec::new();

    // --- Реестр Run / RunOnce ---
    for src in RUN_SOURCES {
        let root = RegKey::predef(src.hive);
        let Ok(key) = root.open_subkey_with_flags(src.subkey, KEY_READ) else {
            continue;
        };
        let full_key = format!("{}\\{}", src.hive_name, src.subkey);
        let approved_key = approved_key_for(src.hive_name, src.approved_branch);
        for (name, val) in key.enum_values().filter_map(|v| v.ok()) {
            let cmd = val.to_string();
            let is_disabled = approved_disabled(&approved_key, &name);
            let mut item = empty_item(
                name.clone(),
                cmd,
                crate::i18n::tr(src.label),
                StartupKind::RegistryValue,
                is_disabled,
            );
            item.reg_key_full = full_key.clone();
            item.approved_key_full = approved_key.clone();
            item.approved_value_name = name;
            items.push(item);
        }
    }

    // --- Папки автозагрузки пользователя и общая ---
    let folders: [Option<(PathBuf, &str, &str)>; 2] = [
        env::var("APPDATA").ok().map(|p| {
            (
                PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs\Startup"),
                "HKCU",
                "Папка Startup (пользователь)",
            )
        }),
        env::var("PROGRAMDATA").ok().map(|p| {
            (
                PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs\StartUp"),
                "HKLM",
                "Папка Startup (все пользователи)",
            )
        }),
    ];

    for folder_opt in folders {
        let Some((folder, hive_name, source)) = folder_opt else {
            continue;
        };
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        let approved_key = approved_key_for(hive_name, "StartupFolder");
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let is_disabled = approved_disabled(&approved_key, &name);
            let mut item = empty_item(
                name.clone(),
                path.to_string_lossy().into_owned(),
                crate::i18n::tr(source),
                StartupKind::StartupFolder,
                is_disabled,
            );
            item.approved_key_full = approved_key.clone();
            item.approved_value_name = name;
            items.push(item);
        }
    }

    // --- Задачи планировщика с триггером входа в систему ---
    items.extend(list_scheduled_tasks());

    // --- Расширения браузеров (BHO) ---
    items.extend(list_browser_helpers());

    items.sort_by(|a, b| {
        a.kind
            .sort_rank()
            .cmp(&b.kind.sort_rank())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    items
}

// ---------------------------------------------------------------------------
// Лёгкие подсказки автозагрузки для пометки установленных программ
// ---------------------------------------------------------------------------

/// Быстро собирает подсказки автозагрузки без PowerShell: значения `Run`/`RunOnce`
/// (имена и команды) и имена файлов в папках `Startup`. Планировщик задач и BHO
/// сюда не входят, чтобы список программ открывался мгновенно.
pub fn run_command_hints() -> Vec<String> {
    let mut hints = Vec::new();
    for src in RUN_SOURCES {
        let root = RegKey::predef(src.hive);
        if let Ok(key) = root.open_subkey_with_flags(src.subkey, KEY_READ) {
            for (name, val) in key.enum_values().filter_map(|v| v.ok()) {
                if !name.trim().is_empty() {
                    hints.push(name);
                }
                let cmd = val.to_string();
                if !cmd.trim().is_empty() {
                    hints.push(crate::extras::expand_env_vars(&cmd));
                    hints.push(cmd);
                }
            }
        }
    }

    let mut folders = Vec::new();
    if let Ok(appdata) = env::var("APPDATA") {
        folders.push(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
    }
    if let Ok(programdata) = env::var("PROGRAMDATA") {
        folders.push(
            PathBuf::from(programdata).join(r"Microsoft\Windows\Start Menu\Programs\StartUp"),
        );
    }
    for folder in folders {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if file_name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            if !file_name.is_empty() {
                hints.push(file_name);
            }
            if let Some(stem) = path.file_stem() {
                hints.push(stem.to_string_lossy().into_owned());
            }
            hints.push(path.to_string_lossy().into_owned());
        }
    }
    hints
}

fn tokenize_lower(input: &str) -> Vec<String> {
    input
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect()
}

fn is_startup_stop_token(token: &str) -> bool {
    const STOP: &[&str] = &[
        "microsoft",
        "windows",
        "program",
        "programs",
        "files",
        "file",
        "update",
        "updates",
        "updater",
        "visual",
        "studio",
        "runtime",
        "redistributable",
        "driver",
        "drivers",
        "service",
        "services",
        "helper",
        "app",
        "apps",
        "application",
        "desktop",
        "software",
        "version",
        "edition",
        "suite",
        "tools",
        "tool",
        "utility",
        "utilities",
        "client",
        "server",
        "launcher",
        "manager",
        "setup",
        "installer",
        "component",
        "components",
        "package",
        "packages",
        "system",
        "security",
        "defender",
        "x64",
        "x86",
        "arm64",
        "bit",
        "the",
        "and",
        "for",
        "with",
        "from",
        "inc",
        "ltd",
        "llc",
        "corp",
        "corporation",
        "gmbh",
        "technologies",
        "technology",
        "company",
        "limited",
        "free",
        "pro",
        "premium",
        "plus",
        "home",
        "personal",
        "professional",
        "enterprise",
        "ultimate",
        "standard",
        "beta",
        "alpha",
        "stable",
        "release",
        "web",
        "online",
        "cloud",
        "support",
        "core",
        "common",
        "shared",
        "local",
        "host",
        "computer",
        "pc",
    ];
    STOP.contains(&token)
}

fn significant_app_tokens(app_name: &str) -> Vec<String> {
    let mut tokens: Vec<String> = tokenize_lower(app_name)
        .into_iter()
        .filter(|t| t.len() >= 3)
        .filter(|t| !t.chars().all(|c| c.is_ascii_digit()))
        .filter(|t| !is_startup_stop_token(t))
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

/// Проверяет, похоже ли, что у установленной программы есть запись автозагрузки:
/// по пути установки в команде запуска или по значимым словам названия.
pub fn matches_startup_app(app_name: &str, install_location: &str, hints: &[String]) -> bool {
    if hints.is_empty() {
        return false;
    }
    let loc_raw = crate::extras::expand_env_vars(install_location.trim().trim_matches('"'));
    let loc = loc_raw
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase();
    let loc_ok = loc.len() >= 4 && loc.as_bytes().get(1) == Some(&b':');

    let name_tokens = significant_app_tokens(app_name);

    for hint in hints {
        let hint_expanded = crate::extras::expand_env_vars(hint);
        let hint_norm = hint_expanded.replace('/', "\\").to_lowercase();
        if loc_ok && hint_norm.contains(&loc) {
            return true;
        }
        if name_tokens.is_empty() {
            continue;
        }
        if let Some(stem) = PathBuf::from(&hint_expanded)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            && name_tokens.contains(&stem)
        {
            return true;
        }
        let hint_tokens = tokenize_lower(&hint_expanded);
        if hint_tokens
            .iter()
            .any(|ht| name_tokens.iter().any(|nt| nt == ht))
        {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Планировщик задач: чтение через PowerShell (только чтение, без сети)
// ---------------------------------------------------------------------------

#[derive(Debug, serde::Deserialize)]
struct RawTask {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    execute: String,
    #[serde(default)]
    arguments: String,
}

/// Скрипт читает задачи через COM-API `Schedule.Service`, а не через модуль
/// `ScheduledTasks`: модуль падает целиком, если в системе есть битая задача
/// (например, без XML-файла). Ошибки отдельных задач/папок пропускаются.
#[cfg(windows)]
const TASK_LIST_SCRIPT: &str = r#"
$result = New-Object System.Collections.ArrayList
try {
  $svc = New-Object -ComObject Schedule.Service
  $svc.Connect()
  function Read-ScrubFolder {
    param([string]$folderPath)
    try { $folder = $svc.GetFolder($folderPath) } catch { return }
    try {
      foreach ($task in $folder.GetTasks(1)) {
        try {
          $name = [string]$task.Name
          $fullPath = [string]$task.Path
          if ([string]::IsNullOrWhiteSpace($name)) { continue }
          if ($name -eq 'KuduStartup') { continue }
          if ($fullPath -like '\Microsoft\*' -or $fullPath -like '\ASUS\*') { continue }
          $definition = $task.Definition
          $hasLogon = $false
          foreach ($trigger in $definition.Triggers) {
            if ([int]$trigger.Type -eq 9) { $hasLogon = $true; break }
          }
          if (-not $hasLogon) { continue }
          $execute = ''
          $arguments = ''
          foreach ($action in $definition.Actions) {
            if ([int]$action.Type -eq 0) {
              $execute = [string]$action.Path
              $arguments = [string]$action.Arguments
              break
            }
          }
          if (-not [string]::IsNullOrWhiteSpace($execute)) {
            [void]$result.Add([pscustomobject]@{
              name = $name
              path = $folderPath
              enabled = [bool]$task.Enabled
              execute = $execute
              arguments = $arguments
            })
          }
        } catch { }
      }
    } catch { }
    try {
      foreach ($sub in $folder.GetFolders(0)) {
        try {
          $subPath = [string]$sub.Path
          if ($subPath -like '\Microsoft\*' -or $subPath -like '\ASUS\*') { continue }
          Read-ScrubFolder $subPath
        } catch { }
      }
    } catch { }
  }
  Read-ScrubFolder '\'
} catch { }
ConvertTo-Json -InputObject $result -Compress -Depth 4
"#;

#[cfg(windows)]
fn list_scheduled_tasks() -> Vec<StartupItem> {
    let Ok((true, stdout, _stderr)) = run_powershell(TASK_LIST_SCRIPT, Duration::from_secs(20))
    else {
        return Vec::new();
    };
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Vec::new();
    };
    let raw_values: Vec<serde_json::Value> = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(_) => vec![value],
        _ => Vec::new(),
    };

    let mut items = Vec::new();
    for raw in raw_values {
        let Ok(task) = serde_json::from_value::<RawTask>(raw) else {
            continue;
        };
        let name = task.name.trim().to_string();
        let execute = task.execute.trim().to_string();
        if name.is_empty() || execute.is_empty() {
            continue;
        }
        let task_path = normalize_task_path(&task.path);
        if task_path_is_protected(&task_path) {
            continue;
        }
        let arguments = task.arguments.trim();
        let exe_display = if execute.contains(' ') && !execute.starts_with('"') {
            format!("\"{execute}\"")
        } else {
            execute
        };
        let command = if arguments.is_empty() {
            exe_display
        } else {
            format!("{exe_display} {arguments}")
        };
        let is_disabled = !task.enabled;
        let mut item = empty_item(
            name,
            command,
            crate::trf!("Планировщик задач ({task_path})"),
            StartupKind::ScheduledTask,
            is_disabled,
        );
        item.task_path = task_path;
        items.push(item);
    }
    items
}

#[cfg(not(windows))]
fn list_scheduled_tasks() -> Vec<StartupItem> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// Расширения браузеров (Browser Helper Objects)
// ---------------------------------------------------------------------------

fn read_reg_string(key: &RegKey, value_name: &str) -> Option<String> {
    let raw = key.get_raw_value(value_name).ok()?;
    if raw.bytes.is_empty() {
        return None;
    }
    let units: Vec<u16> = raw
        .bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    let trimmed = text.trim_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Имя BHO (по умолчанию у CLSID) и путь к DLL (InProcServer32/InProcServer).
fn bho_details(clsid: &str, is_wow: bool) -> (String, String) {
    let mut candidates: Vec<String> = Vec::new();
    if is_wow {
        candidates.push(format!(r"SOFTWARE\Classes\Wow6432Node\CLSID\{clsid}"));
    }
    candidates.push(format!(r"SOFTWARE\Classes\CLSID\{clsid}"));
    if !is_wow {
        candidates.push(format!(r"SOFTWARE\Classes\Wow6432Node\CLSID\{clsid}"));
    }

    let mut name = None;
    let mut command = None;
    for path in &candidates {
        let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ)
        else {
            continue;
        };
        if name.is_none() {
            name = read_reg_string(&key, "");
        }
        if command.is_none() {
            for sub in ["InProcServer32", "InProcServer"] {
                if let Ok(sub_key) = key.open_subkey_with_flags(sub, KEY_READ)
                    && let Some(cmd) = read_reg_string(&sub_key, "")
                {
                    command = Some(cmd);
                    break;
                }
            }
        }
        if name.is_some() && command.is_some() {
            break;
        }
    }

    (
        name.unwrap_or_else(|| format!("BHO {clsid}")),
        command.unwrap_or_default(),
    )
}

fn validate_clsid(clsid: &str) -> Result<(), String> {
    if clsid.is_empty()
        || clsid.len() > 80
        || !clsid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '{' | '}' | '-'))
    {
        return Err(crate::trf!(
            "Некорректный CLSID расширения браузера «{clsid}» — действие отменено."
        ));
    }
    Ok(())
}

fn list_browser_helpers() -> Vec<StartupItem> {
    let mut items = Vec::new();
    for (root_full, is_wow) in BHO_ROOTS {
        let Ok((hive, root_sub)) = leftovers::parse_reg_path(root_full) else {
            continue;
        };
        let root = RegKey::predef(hive);
        let Ok(root_key) = root.open_subkey_with_flags(&root_sub, KEY_READ) else {
            continue;
        };
        let source = if *is_wow {
            crate::i18n::tr("Расширение браузера (BHO, 32-бит)")
        } else {
            crate::i18n::tr("Расширение браузера (BHO, 64-бит)")
        };

        let mut gather = |container: &RegKey, parent_sub: &str, disabled: bool| {
            for clsid in container.enum_keys().filter_map(|k| k.ok()) {
                if clsid.eq_ignore_ascii_case("AutorunsDisabled") || validate_clsid(&clsid).is_err()
                {
                    continue;
                }
                let (name, command) = bho_details(&clsid, *is_wow);
                let mut item = empty_item(
                    name,
                    command,
                    source.clone(),
                    StartupKind::BrowserHelper,
                    disabled,
                );
                item.reg_key_full = format!("{root_full}\\{parent_sub}{clsid}");
                item.clsid = clsid;
                item.bho_root = (*root_full).to_string();
                items.push(item);
            }
        };

        gather(&root_key, "", false);
        let disabled_sub = format!("{root_sub}\\AutorunsDisabled");
        if let Ok(disabled_key) = root.open_subkey_with_flags(&disabled_sub, KEY_READ) {
            gather(&disabled_key, "AutorunsDisabled\\", true);
        }
    }
    items
}

// ---------------------------------------------------------------------------
// Защита системных записей
// ---------------------------------------------------------------------------

fn normalize_task_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "\\".to_string();
    }
    let mut path = trimmed.replace('/', "\\");
    if !path.starts_with('\\') {
        path.insert(0, '\\');
    }
    if !path.ends_with('\\') {
        path.push('\\');
    }
    path
}

fn task_path_is_protected(path: &str) -> bool {
    let lower = normalize_task_path(path).to_lowercase();
    ["\\microsoft\\", "\\asus\\"]
        .iter()
        .any(|protected| lower == *protected || lower.starts_with(protected))
}

/// Возвращает причину защиты, если запись автозагрузки относится к Windows,
/// Microsoft, безопасности, драйверам или обновлениям. `None` — обычная программа.
pub fn protection_reason(item: &StartupItem) -> Option<String> {
    if item.kind == StartupKind::ScheduledTask && task_path_is_protected(&item.task_path) {
        return Some(crate::i18n::tr("системная задача планировщика Windows"));
    }

    let name = item.name.to_lowercase();
    let cmd = item.command.to_lowercase();

    const SECURITY: &[&str] = &[
        "defender",
        "security",
        "antivirus",
        "firewall",
        "kaspersky",
        "eset",
        "avast",
        "avg",
        "bitdefender",
        "dr.web",
        "malwarebytes",
        "norton",
        "mcafee",
    ];
    if SECURITY
        .iter()
        .any(|kw| name.contains(kw) || cmd.contains(kw))
    {
        return Some(crate::i18n::tr("системная безопасность или антивирус"));
    }

    const UPDATES: &[&str] = &[
        "windows update",
        "windowsupdate",
        "wuauclt",
        "usoclient",
        "updateorchestrator",
        "waasmedic",
        "softwaredistribution",
    ];
    if UPDATES
        .iter()
        .any(|kw| name.contains(kw) || cmd.contains(kw))
    {
        return Some(crate::i18n::tr("обновление Windows"));
    }

    const WINDOWS_PATHS: &[&str] = &[
        "\\windows\\system32\\",
        "\\windows\\syswow64\\",
        "\\windows\\system\\",
        "\\windows defender\\",
        "\\windows\\",
        "%systemroot%",
        "%windir%",
    ];
    if WINDOWS_PATHS
        .iter()
        .any(|p| cmd.contains(p) || name.contains(p))
    {
        return Some(crate::i18n::tr("системный компонент Windows"));
    }

    const MICROSOFT: &[&str] = &[
        "microsoft",
        "windows",
        "onedrive",
        "edgeupdate",
        "securityhealth",
    ];
    if MICROSOFT
        .iter()
        .any(|kw| name.contains(kw) || cmd.contains(kw))
    {
        return Some(crate::i18n::tr("компонент Windows / Microsoft"));
    }

    const DRIVERS: &[&str] = &[
        "driver",
        "realtek",
        "nvidia",
        "intel",
        "amd",
        "synaptics",
        "chipset",
        "firmware",
        "bluetooth",
        "touchpad",
        "audio",
    ];
    if DRIVERS
        .iter()
        .any(|kw| name.contains(kw) || cmd.contains(kw))
    {
        return Some(crate::i18n::tr("драйвер или оборудование"));
    }

    None
}

// ---------------------------------------------------------------------------
// Удаление записей автозагрузки
// ---------------------------------------------------------------------------

/// Безопасно удаляет элемент автозагрузки:
/// - запись Run/RunOnce -> `.reg`-бэкап ветки, затем удаление значения;
/// - файл из папки Startup -> в Корзину (`trash::delete`);
/// - задача планировщика -> XML-бэкап, затем удаление через COM (`Schedule.Service`);
/// - BHO -> `.reg`-бэкап ветки `Browser Helper Objects`, затем удаление ключа CLSID.
pub fn remove_startup_item(item: &StartupItem) -> Result<String, String> {
    if let Some(reason) = protection_reason(item) {
        return Err(crate::trf!(
            "Удаление «{}» из автозагрузки заблокировано: {reason}",
            item.name
        ));
    }
    match item.kind {
        StartupKind::RegistryValue => {
            let backup_path = leftovers::backup_registry_key(&item.reg_key_full)?;
            leftovers::delete_registry_value(&item.reg_key_full, &item.name)?;
            Ok(crate::trf!(
                "Удалено из автозагрузки: {} (бэкап: {})",
                item.name,
                backup_path.display()
            ))
        }
        StartupKind::StartupFolder => trash::delete(&item.command)
            .map(|()| crate::trf!("Файл автозагрузки отправлен в Корзину: {}", item.command))
            .map_err(|e| crate::trf!("Не удалось отправить файл в Корзину: {e}")),
        StartupKind::ScheduledTask => remove_scheduled_task(item),
        StartupKind::BrowserHelper => remove_browser_helper(item),
    }
}

fn remove_scheduled_task(item: &StartupItem) -> Result<String, String> {
    validate_task_name(&item.name)?;
    let task_path = validate_task_path(&item.task_path)?;
    let backup = backup_scheduled_task_xml(item, &task_path)?;
    let q_name = ps_quote(&item.name);
    let q_path = ps_quote(&task_path);
    let script = format!(
        "$ErrorActionPreference = 'Stop'; try {{ $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $folder = $svc.GetFolder({q_path}); $folder.DeleteTask({q_name}, 0); exit 0 }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}"
    );
    let (ok, _out, err) = run_powershell(&script, Duration::from_secs(20))?;
    if !ok {
        return Err(crate::trf!(
            "Не удалось удалить задачу планировщика «{}»: {} (XML-бэкап: {})",
            item.name,
            err.trim(),
            backup.display()
        ));
    }
    Ok(crate::trf!(
        "Задача планировщика «{}» удалена (XML-бэкап: {}).",
        item.name,
        backup.display()
    ))
}

fn remove_browser_helper(item: &StartupItem) -> Result<String, String> {
    validate_clsid(&item.clsid)?;
    if item.bho_root.is_empty() {
        return Err(crate::trf!(
            "Для расширения «{}» не указана корневая ветка BHO — удаление отменено.",
            item.name
        ));
    }
    let main_path = format!("{}\\{}", item.bho_root, item.clsid);
    let disabled_path = format!("{}\\AutorunsDisabled\\{}", item.bho_root, item.clsid);
    if !item.reg_key_full.eq_ignore_ascii_case(&main_path)
        && !item.reg_key_full.eq_ignore_ascii_case(&disabled_path)
    {
        return Err(
            crate::i18n::tr("Некорректный путь ветки BHO — удаление отменено.").to_string(),
        );
    }
    let backup = leftovers::backup_registry_key(&item.bho_root)?;
    leftovers::delete_registry_key(&item.reg_key_full)?;
    Ok(crate::trf!(
        "Расширение браузера (BHO) «{}» удалено (бэкап: {}).",
        item.name,
        backup.display()
    ))
}

// ---------------------------------------------------------------------------
// Отключение / включение записей
// ---------------------------------------------------------------------------

/// Текущее время в формате Windows FILETIME (100-нс интервалы с 1601 года).
fn filetime_now() -> u64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (dur.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(dur.subsec_nanos()) / 100
}

/// Снимает запись с автозагрузки (`enabled = false`) или включает её обратно
/// (`enabled = true`). Способ зависит от источника:
/// - `Run`/`RunOnce` и папки Startup — бинарный статус в `StartupApproved`;
/// - задача планировщика — свойство `Enabled` через COM (`Schedule.Service`);
/// - BHO — перенос ключа CLSID в `AutorunsDisabled` и обратно.
///   Перед любым изменением создаётся бэкап (`.reg` или XML задачи).
///   При ошибке бэкапа изменение отменяется. Сами записи/файлы не удаляются.
pub fn set_startup_enabled(item: &StartupItem, enabled: bool) -> Result<String, String> {
    if let Some(reason) = protection_reason(item) {
        return Err(crate::trf!(
            "Изменение «{}» в автозагрузке заблокировано: {reason}",
            item.name
        ));
    }
    match item.kind {
        StartupKind::RegistryValue | StartupKind::StartupFolder => {
            set_approved_enabled(item, enabled)
        }
        StartupKind::ScheduledTask => set_task_enabled(item, enabled),
        StartupKind::BrowserHelper => set_bho_enabled(item, enabled),
    }
}

fn set_approved_enabled(item: &StartupItem, enabled: bool) -> Result<String, String> {
    if item.approved_key_full.is_empty() || item.approved_value_name.is_empty() {
        return Err(crate::trf!(
            "Для «{}» нельзя изменить статус автозагрузки.",
            item.name
        ));
    }

    let backup = leftovers::backup_registry_key_or_placeholder(&item.approved_key_full, "startup")?;
    let (hive, subkey) = leftovers::parse_reg_path(&item.approved_key_full)?;
    let root = RegKey::predef(hive);
    let (key, _) = root.create_subkey(&subkey).map_err(|e| {
        crate::trf!(
            "Не удалось открыть/создать ветку StartupApproved '{}': {e}",
            item.approved_key_full
        )
    })?;

    let mut bytes = [0u8; 12];
    if enabled {
        bytes[0] = 2;
    } else {
        bytes[0] = 3;
        bytes[4..12].copy_from_slice(&filetime_now().to_le_bytes());
    }
    let raw = RegValue {
        bytes: bytes.to_vec(),
        vtype: REG_BINARY,
    };
    key.set_raw_value(&item.approved_value_name, &raw)
        .map_err(|e| {
            crate::trf!(
                "Не удалось записать статус автозагрузки для «{}»: {e}",
                item.name
            )
        })?;

    Ok(crate::trf!(
        "Запись «{}» {} (бэкап: {}).",
        item.name,
        if enabled {
            crate::i18n::tr("включена в автозагрузку")
        } else {
            crate::i18n::tr("снята с автозагрузки (отключена)")
        },
        backup.display()
    ))
}

fn set_task_enabled(item: &StartupItem, enabled: bool) -> Result<String, String> {
    validate_task_name(&item.name)?;
    let task_path = validate_task_path(&item.task_path)?;
    let backup = backup_scheduled_task_xml(item, &task_path)?;
    let enabled_ps = if enabled { "$true" } else { "$false" };
    let script = format!(
        "$ErrorActionPreference = 'Stop'; try {{ $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $task = $svc.GetFolder({}).GetTask({}); $task.Enabled = {}; exit 0 }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}",
        ps_quote(&task_path),
        ps_quote(&item.name),
        enabled_ps
    );
    let (ok, _out, err) = run_powershell(&script, Duration::from_secs(20))?;
    if !ok {
        return Err(crate::trf!(
            "Не удалось изменить состояние задачи «{}»: {} (XML-бэкап: {})",
            item.name,
            err.trim(),
            backup.display()
        ));
    }
    Ok(crate::trf!(
        "Задача планировщика «{}» {} (XML-бэкап: {}).",
        item.name,
        if enabled {
            crate::i18n::tr("включена в автозагрузку")
        } else {
            crate::i18n::tr("отключена (снята с автозагрузки)")
        },
        backup.display()
    ))
}

fn copy_registry_tree(src: &RegKey, dst: &RegKey) -> Result<(), String> {
    for (name, raw) in src.enum_values().filter_map(|v| v.ok()) {
        dst.set_raw_value(&name, &raw)
            .map_err(|e| crate::trf!("Не удалось скопировать значение «{name}»: {e}"))?;
    }
    for name in src.enum_keys().filter_map(|k| k.ok()) {
        let child_src = src
            .open_subkey_with_flags(&name, KEY_READ)
            .map_err(|e| crate::trf!("Не удалось открыть подраздел «{name}»: {e}"))?;
        let (child_dst, _) = dst
            .create_subkey(&name)
            .map_err(|e| crate::trf!("Не удалось создать подраздел «{name}»: {e}"))?;
        copy_registry_tree(&child_src, &child_dst)?;
    }
    Ok(())
}

fn set_bho_enabled(item: &StartupItem, enabled: bool) -> Result<String, String> {
    validate_clsid(&item.clsid)?;
    if item.bho_root.is_empty() {
        return Err(crate::trf!(
            "Для расширения «{}» не указана корневая ветка BHO — изменение отменено.",
            item.name
        ));
    }
    let main_path = format!("{}\\{}", item.bho_root, item.clsid);
    let disabled_path = format!("{}\\AutorunsDisabled\\{}", item.bho_root, item.clsid);
    if !item.reg_key_full.eq_ignore_ascii_case(&main_path)
        && !item.reg_key_full.eq_ignore_ascii_case(&disabled_path)
    {
        return Err(
            crate::i18n::tr("Некорректный путь ветки BHO — изменение отменено.").to_string(),
        );
    }

    // Бэкап всей ветки Browser Helper Objects: в нём сохраняется и исходное, и целевое состояние.
    let backup = leftovers::backup_registry_key(&item.bho_root)?;

    let (src_path, dst_path) = if enabled {
        (disabled_path.as_str(), main_path.as_str())
    } else {
        (main_path.as_str(), disabled_path.as_str())
    };
    let (hive, src_sub) = leftovers::parse_reg_path(src_path)?;
    let (_dst_hive, dst_sub) = leftovers::parse_reg_path(dst_path)?;
    let root = RegKey::predef(hive);

    let src = root
        .open_subkey_with_flags(&src_sub, KEY_READ)
        .map_err(|e| crate::trf!("Не найдена исходная ветка BHO '{}': {e}", src_path))?;
    let (dst_parent_sub, dst_leaf) = dst_sub
        .rsplit_once('\\')
        .ok_or_else(|| crate::i18n::tr("Некорректный путь назначения BHO.").to_string())?;
    let dst_parent = root
        .create_subkey(dst_parent_sub)
        .map_err(|e| crate::trf!("Не удалось открыть ветку '{}': {e}", dst_parent_sub))?
        .0;
    if dst_parent.open_subkey(dst_leaf).is_ok() {
        return Err(crate::trf!(
            "Целевая ветка BHO уже существует: {} — изменение отменено, чтобы не перезаписать её.",
            dst_path
        ));
    }
    let (dst, _) = dst_parent
        .create_subkey(dst_leaf)
        .map_err(|e| crate::trf!("Не удалось создать ветку '{}': {e}", dst_path))?;
    if let Err(err) = copy_registry_tree(&src, &dst) {
        drop(dst);
        drop(dst_parent);
        drop(src);
        let _ = leftovers::delete_registry_key(dst_path);
        return Err(crate::trf!(
            "Не удалось скопировать ветку BHO: {err}; изменение отменено."
        ));
    }
    drop(dst);
    drop(dst_parent);
    drop(src);
    if let Err(err) = leftovers::delete_registry_key(src_path) {
        // Откат: убираем созданную копию, чтобы не оставить два экземпляра BHO.
        let _ = leftovers::delete_registry_key(dst_path);
        return Err(crate::trf!(
            "Не удалось убрать исходную ветку BHO '{}': {err}; изменение отменено.",
            src_path
        ));
    }

    Ok(crate::trf!(
        "BHO «{}» {} (бэкап: {}).",
        item.name,
        if enabled {
            crate::i18n::tr("включено в автозагрузку")
        } else {
            crate::i18n::tr("отключено (перемещено в AutorunsDisabled)")
        },
        backup.display()
    ))
}

// ---------------------------------------------------------------------------
// Вспомогательные функции: валидация, PowerShell без окна консоли, бэкапы
// ---------------------------------------------------------------------------

/// Допускает любые символы, кроме управляющих и запрещённых в именах файлов
/// Windows (задача планировщика хранится как файл). Кавычки экранируются `ps_quote`.
fn is_safe_task_component(value: &str) -> bool {
    !value.is_empty()
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | '*' | '?' | '"' | '<' | '>' | '|' | ':')
        })
}

fn validate_task_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty()
        || name == "."
        || name == ".."
        || name.chars().count() > 260
        || !is_safe_task_component(name)
    {
        return Err(crate::trf!(
            "Некорректное имя задачи планировщика «{name}» — действие отменено."
        ));
    }
    Ok(())
}

/// Проверяет путь задачи и возвращает его нормализованный вид (`\Папка\`).
fn validate_task_path(path: &str) -> Result<String, String> {
    let normalized = normalize_task_path(path);
    if normalized.len() > 512 || task_path_is_protected(&normalized) {
        return Err(crate::i18n::tr(
            "Системная папка задач планировщика защищена — действие отменено.",
        )
        .to_string());
    }
    for segment in normalized.split('\\').filter(|s| !s.is_empty()) {
        if segment == "." || segment == ".." || !is_safe_task_component(segment) {
            return Err(crate::trf!(
                "Некорректный путь задачи планировщика «{path}» — действие отменено."
            ));
        }
    }
    Ok(normalized)
}

fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn sanitize_file_component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "task".to_string()
    } else {
        sanitized
    }
}

#[cfg(windows)]
fn run_hidden_capture(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = format!("scrub-cmd-{}-{stamp}-{counter}", std::process::id());
    let out_path = env::temp_dir().join(format!("{base}.out"));
    let err_path = env::temp_dir().join(format!("{base}.err"));

    let out_file = fs::File::create(&out_path)
        .map_err(|e| crate::trf!("Не удалось создать временный файл для вывода команды: {e}"))?;
    let err_file = match fs::File::create(&err_path) {
        Ok(file) => file,
        Err(e) => {
            let _ = fs::remove_file(&out_path);
            return Err(crate::trf!(
                "Не удалось создать временный файл для ошибок команды: {e}"
            ));
        }
    };

    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let _ = fs::remove_file(&out_path);
            let _ = fs::remove_file(&err_path);
            return Err(crate::trf!("Не удалось запустить `{program}`: {e}"));
        }
    };

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout = fs::read(&out_path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let stderr = fs::read(&err_path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    let _ = fs::remove_file(&out_path);
    let _ = fs::remove_file(&err_path);

    match status {
        Some(status) => Ok((status.success(), stdout, stderr)),
        None => Err(crate::trf!(
            "Команда `{program}` не завершилась за {} с и была остановлена.",
            timeout.as_secs()
        )),
    }
}

#[cfg(windows)]
fn run_powershell(script: &str, timeout: Duration) -> Result<(bool, String, String), String> {
    let full_script = format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}");
    let args = vec![
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-Command".to_string(),
        full_script,
    ];
    run_hidden_capture("powershell", &args, timeout)
}

#[cfg(not(windows))]
fn run_powershell(_script: &str, _timeout: Duration) -> Result<(bool, String, String), String> {
    Err(
        crate::i18n::tr("Управление задачами планировщика поддерживается только в Windows.")
            .to_string(),
    )
}

/// Сохраняет XML-определение задачи в `backups\tasks\<имя>_<время>.xml`.
/// XML берётся из COM-свойства `RegisteredTask.Xml`. Для UTF-16 XML пишет
/// UTF-16LE с BOM, чтобы файл можно было восстановить через `schtasks /Create /XML`.
fn backup_scheduled_task_xml(item: &StartupItem, task_path: &str) -> Result<PathBuf, String> {
    let script = format!(
        "$ErrorActionPreference = 'Stop'; try {{ $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $task = $svc.GetFolder({}).GetTask({}); [Console]::Out.Write($task.Xml); exit 0 }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}",
        ps_quote(task_path),
        ps_quote(&item.name)
    );
    let (ok, stdout, stderr) = run_powershell(&script, Duration::from_secs(20))?;
    if !ok {
        return Err(crate::trf!(
            "Не удалось сохранить XML задачи «{}»: {} — изменение ОТМЕНЕНО!",
            item.name,
            stderr.trim()
        ));
    }
    let xml = stdout.trim();
    if xml.is_empty() || !xml.contains("<Task") {
        return Err(crate::trf!(
            "Экспорт задачи «{}» вернул пустой или некорректный XML — изменение ОТМЕНЕНО!",
            item.name
        ));
    }

    let dir = leftovers::backups_dir().join("tasks");
    fs::create_dir_all(&dir).map_err(|e| {
        crate::trf!(
            "Не удалось создать папку бэкапов задач '{}': {e} — изменение ОТМЕНЕНО!",
            dir.display()
        )
    })?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!(
        "{}_{}.xml",
        sanitize_file_component(&item.name),
        timestamp
    ));

    let header_is_utf16 = xml
        .split_once("?>")
        .map(|(decl, _)| decl.to_lowercase().contains("utf-16"))
        .unwrap_or(false);
    if header_is_utf16 {
        let mut bytes = vec![0xFFu8, 0xFEu8];
        for unit in xml.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, &bytes)
    } else {
        fs::write(&path, xml.as_bytes())
    }
    .map_err(|e| crate::trf!("Не удалось записать XML-бэкап '{}': {e}", path.display()))?;

    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return Err(
            crate::i18n::tr("XML-бэкап задачи получился пустым — изменение ОТМЕНЕНО!").to_string(),
        );
    }
    Ok(path)
}

// ---------------------------------------------------------------------------
// «Снять задачу»: завершение запущенного процесса автозагрузки
// ---------------------------------------------------------------------------

/// Служебные процессы, которые нельзя завершать по записи автозагрузки
/// (чтобы не убить систему, оболочку или сам Scrub).
const PROTECTED_HOST_EXES: &[&str] = &[
    "rundll32.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "wscript.exe",
    "cscript.exe",
    "mshta.exe",
    "explorer.exe",
    "svchost.exe",
    "dllhost.exe",
    "conhost.exe",
    "scrub.exe",
    "regsvr32.exe",
    "msiexec.exe",
    "taskhostw.exe",
    "runtimebroker.exe",
    "searchhost.exe",
    "sihost.exe",
    "ctfmon.exe",
    "lsass.exe",
    "winlogon.exe",
    "services.exe",
    "csrss.exe",
    "smss.exe",
    "wininit.exe",
    "taskmgr.exe",
    "backgroundtaskhost.exe",
];

fn validate_task_image(image: &str) -> Result<(), String> {
    let lower = image.trim().to_lowercase();
    if lower.is_empty() || !lower.ends_with(".exe") || lower.contains(['\\', '/', '"', '\r', '\n'])
    {
        return Err(crate::trf!(
            "Некорректное имя процесса «{image}» — снятие задачи отменено."
        ));
    }
    if PROTECTED_HOST_EXES.contains(&lower.as_str()) {
        return Err(crate::trf!(
            "«{image}» — системный или служебный процесс (или сам Scrub); завершать его нельзя. Можно отключить или удалить саму запись автозагрузки."
        ));
    }
    Ok(())
}

/// Достаёт имя exe из командной строки автозагрузки (поддерживает кавычки и аргументы).
fn extract_exe_name(command_line: &str) -> Option<String> {
    let trimmed = command_line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        let lower = trimmed.to_lowercase();
        if let Some(pos) = lower.find(".exe") {
            let end = pos + 4;
            match trimmed[end..].chars().next() {
                None | Some(' ') | Some('\t') | Some('"') | Some(',') => &trimmed[..end],
                _ => trimmed.split_whitespace().next().unwrap_or(""),
            }
        } else {
            trimmed.split_whitespace().next().unwrap_or("")
        }
    };
    let name = candidate
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(candidate)
        .trim()
        .trim_matches('"')
        .to_string();
    if name.to_lowercase().ends_with(".exe") {
        Some(name)
    } else {
        None
    }
}

#[cfg(windows)]
fn resolve_lnk_target(path: &str) -> Result<String, String> {
    let escaped = path.replace('\'', "''");
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{escaped}'); if($s.TargetPath){{[Console]::Out.Write($s.TargetPath)}}"
    );
    let (ok, stdout, _stderr) = run_powershell(&script, Duration::from_secs(15))
        .map_err(|e| crate::trf!("Не удалось разобрать ярлык автозагрузки: {e}"))?;
    let target = stdout.trim().to_string();
    if ok && !target.is_empty() {
        Ok(target)
    } else {
        Err(
            crate::i18n::tr("Не удалось определить программу из ярлыка автозагрузки (.lnk).")
                .to_string(),
        )
    }
}

#[cfg(not(windows))]
fn resolve_lnk_target(_path: &str) -> Result<String, String> {
    Err(crate::i18n::tr("Ярлыки автозагрузки поддерживаются только в Windows.").to_string())
}

/// Определяет имя процесса (exe), который запускает запись автозагрузки.
/// Для ярлыков в папке Startup цель читается через WScript.Shell (только чтение).
/// Для BHO возвращает понятную ошибку: это DLL-расширение браузера, а не процесс.
pub fn resolve_task_image(item: &StartupItem) -> Result<String, String> {
    if let Some(reason) = protection_reason(item) {
        return Err(crate::trf!(
            "Снятие задачи «{}» заблокировано: {reason}",
            item.name
        ));
    }
    if item.kind == StartupKind::BrowserHelper {
        return Err(crate::trf!(
            "«{}» — расширение браузера (BHO, DLL-надстройка), а не отдельный процесс: снимать задачу нечего. Используй «Отключить» или «Удалить».",
            item.name
        ));
    }
    let mut command_line = item.command.trim().to_string();
    if item.kind == StartupKind::StartupFolder && command_line.to_lowercase().ends_with(".lnk") {
        command_line = resolve_lnk_target(&command_line)?;
    }
    let image = extract_exe_name(&command_line).ok_or_else(|| {
        crate::trf!(
            "Не удалось определить программу (exe) из команды «{}».",
            item.command
        )
    })?;
    validate_task_image(&image)?;
    Ok(image)
}

#[cfg(windows)]
fn list_task_pids(image: &str) -> Vec<u32> {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut pids = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('"') {
            continue;
        }
        let cols: Vec<&str> = line.split("\",\"").collect();
        if cols.len() < 2 {
            continue;
        }
        let name = cols[0].trim_matches('"');
        let pid_str = cols[1].trim_matches('"');
        if name.eq_ignore_ascii_case(image)
            && let Ok(pid) = pid_str.parse::<u32>()
        {
            pids.push(pid);
        }
    }
    pids
}

#[cfg(not(windows))]
fn list_task_pids(_image: &str) -> Vec<u32> {
    Vec::new()
}

/// Принудительно завершает все запущенные сейчас процессы `image` («Снять задачу»,
/// как в Диспетчере задач). Автозагрузка и файлы не изменяются.
pub fn end_task(image: &str) -> Result<String, String> {
    validate_task_image(image)?;
    let pids = list_task_pids(image);
    if pids.is_empty() {
        return Ok(crate::trf!(
            "Процесс {image} сейчас не запущен — снимать нечего."
        ));
    }

    let mut ended = Vec::new();
    let mut errors = Vec::new();
    for pid in &pids {
        #[cfg(windows)]
        let result = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        #[cfg(not(windows))]
        let result: std::io::Result<std::process::Output> = Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            crate::i18n::tr("завершение процессов поддерживается только в Windows"),
        ));
        match result {
            Ok(out) if out.status.success() => ended.push(*pid),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                errors.push(format!("PID {pid}: {}", stderr.trim()));
            }
            Err(e) => errors.push(format!("PID {pid}: {e}")),
        }
    }

    if ended.is_empty() {
        Err(crate::trf!(
            "Не удалось снять задачу {image}: {}",
            errors.join("; ")
        ))
    } else if errors.is_empty() {
        let pid_list = ended
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Ok(crate::trf!(
            "Задача снята: завершён процесс {image} (PID: {pid_list})."
        ))
    } else {
        let pid_list = ended
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Ok(crate::trf!(
            "Задача снята частично: завершены PID {pid_list}; ошибки: {}",
            errors.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_matching_uses_install_location_and_tokens() {
        let hints = vec![
            r#""C:\Program Files\7-Zip\7zFM.exe" /autostart"#.to_string(),
            r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --no-startup-window"#.to_string(),
            r#"C:\Users\Test\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup\Steam.lnk"#.to_string(),
            "OneDrive".to_string(),
        ];

        assert!(matches_startup_app(
            "7-Zip 24.08 (x64)",
            r"C:\Program Files\7-Zip",
            &hints
        ));
        assert!(matches_startup_app(
            "Google Chrome",
            r"C:\Program Files\Google\Chrome\Application",
            &hints
        ));
        assert!(matches_startup_app("Steam", r"D:\Games\Steam", &hints));
        assert!(matches_startup_app(
            "Microsoft OneDrive",
            r"C:\Users\Test\AppData\Local\Microsoft\OneDrive",
            &hints
        ));
        assert!(!matches_startup_app(
            "Microsoft Visual C++ 2015 Redistributable",
            r"C:\Program Files (x86)\Microsoft Visual Studio",
            &hints
        ));
        assert!(!matches_startup_app(
            "Notepad++",
            r"C:\Program Files\Notepad++",
            &hints
        ));
        assert!(!matches_startup_app("Firefox", "", &[]));
    }

    #[test]
    fn stop_tokens_are_filtered() {
        let tokens = significant_app_tokens("Microsoft Windows Update Tools 2024");
        assert!(tokens.is_empty(), "unexpected tokens: {tokens:?}");
        let tokens = significant_app_tokens("Mozilla Firefox 130.0");
        assert!(tokens.contains(&"mozilla".to_string()));
        assert!(tokens.contains(&"firefox".to_string()));
        assert!(!tokens.iter().any(|t| t.chars().all(|c| c.is_ascii_digit())));
    }
}
