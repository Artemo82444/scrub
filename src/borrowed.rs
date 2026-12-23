//! Возможности, «позаимствованные» у BCUninstaller и Kudu Cleaner:
//! заметки и оценки программ, свойства приложения, проверка подписи,
//! чистка контекстного меню, аудит среды разработки, сетевые кэши,
//! монитор производительности, накопители, S.M.A.R.T., WinRE,
//! анализ кэшей приложений, аудит реестра, локальный HTML-отчёт и перезапуск от админа.
//!
//! Всё, что меняет систему (контекстное меню, сброс ARP-кэша), выполняется только
//! после подтверждения в GUI, с `.reg`-бэкапом; остальные функции — только чтение.

use crate::apps::{self, InstalledApp};
use crate::extras;
use crate::leftovers;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
static BORROWED_TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct FileTime {
        pub low: u32,
        pub high: u32,
    }

    #[repr(C)]
    pub struct MemoryStatusEx {
        pub dw_length: u32,
        pub dw_memory_load: u32,
        pub ull_total_phys: u64,
        pub ull_avail_phys: u64,
        pub ull_total_page_file: u64,
        pub ull_avail_page_file: u64,
        pub ull_total_virtual: u64,
        pub ull_avail_virtual: u64,
        pub ull_avail_extended_virtual: u64,
    }

    #[repr(C)]
    pub struct ProcessEntry32W {
        pub dw_size: u32,
        pub cnt_usage: u32,
        pub th32_process_id: u32,
        pub th32_default_heap_id: usize,
        pub th32_module_id: u32,
        pub cnt_threads: u32,
        pub th32_parent_process_id: u32,
        pub pc_pri_class_base: i32,
        pub dw_flags: u32,
        pub sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetSystemTimes(
            lp_idle_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> i32;
        pub fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        pub fn GetTickCount64() -> u64;
        pub fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        pub fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        pub fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        pub fn CloseHandle(h_object: *mut c_void) -> i32;
        pub fn GetLogicalDriveStringsW(n_buffer_length: u32, lp_buffer: *mut u16) -> u32;
        pub fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        pub fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
        pub fn GetVolumeInformationW(
            lp_root_path_name: *const u16,
            lp_volume_name_buffer: *mut u16,
            n_volume_name_size: u32,
            lp_volume_serial_number: *mut u32,
            lp_maximum_component_length: *mut u32,
            lp_file_system_flags: *mut u32,
            lp_file_system_name_buffer: *mut u16,
            n_file_system_name_size: u32,
        ) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        pub fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
}

// ---------------------------------------------------------------------------
// Вспомогательные функции: скрытый запуск команд и PowerShell
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn run_hidden_capture(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    use std::process::Stdio;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = BORROWED_TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let base = format!("scrub-borrowed-{}-{stamp}-{counter}", std::process::id());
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
    run_hidden_capture(
        "powershell",
        &[
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            full_script,
        ],
        timeout,
    )
}

/// Запускает консольную программу через PowerShell с правильной OEM-кодировкой
/// (чтобы русские названия Wi-Fi сетей и профилей не превращались в «кракозябры»),
/// а результат возвращает уже в UTF-8.
#[cfg(windows)]
fn run_native_ps(
    program: &str,
    arguments: &str,
    timeout: Duration,
) -> Result<(bool, String, String), String> {
    let ps_prog = format!("'{}'", program.replace('\'', "''"));
    let ps_args = format!("'{}'", arguments.replace('\'', "''"));
    let mut script = String::new();
    script.push_str("$enc = [System.Text.Encoding]::GetEncoding([System.Globalization.CultureInfo]::CurrentCulture.TextInfo.OEMCodePage); ");
    script.push_str("$psi = New-Object System.Diagnostics.ProcessStartInfo; ");
    script.push_str("$psi.FileName = ");
    script.push_str(&ps_prog);
    script.push_str("; $psi.Arguments = ");
    script.push_str(&ps_args);
    script.push_str("; $psi.UseShellExecute = $false; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true; $psi.CreateNoWindow = $true; ");
    script.push_str("$psi.StandardOutputEncoding = $enc; $psi.StandardErrorEncoding = $enc; ");
    script.push_str("$p = [System.Diagnostics.Process]::Start($psi); $out = $p.StandardOutput.ReadToEnd(); $err = $p.StandardError.ReadToEnd(); $p.WaitForExit(); ");
    script.push_str(
        "Write-Output $out; if ($p.ExitCode -ne 0) { [Console]::Error.WriteLine($err); exit 1 }",
    );
    run_powershell(&script, timeout)
}

#[cfg(windows)]
fn system32_exe(name: &str) -> String {
    let root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{}\System32\{name}", root.trim_end_matches('\\'))
}

#[cfg(windows)]
fn to_wide_nul(input: &str) -> Vec<u16> {
    input.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Читает строковое значение реестра (REG_SZ / REG_EXPAND_SZ) из сырых байтов UTF-16LE.
fn read_reg_string(key: &RegKey, name: &str) -> Option<String> {
    let raw = key.get_raw_value(name).ok()?;
    if raw.bytes.len() < 2 || raw.bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = raw
        .bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    Some(text.trim_end_matches('\0').to_string())
}

fn now_unix() -> u64 {
    extras::now_unix()
}

#[cfg(test)]
fn unique_temp_path(stem: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    env::temp_dir().join(format!(
        "scrub_test_{stem}_{}_{stamp}.json",
        std::process::id()
    ))
}

// ---------------------------------------------------------------------------
// 1–2. Заметки и оценки программ (BCUninstaller)
// ---------------------------------------------------------------------------

/// Стабильный ключ программы для заметок, оценок и подписи: ветка реестра,
/// а если её нет — название и издатель.
pub fn app_key(app: &InstalledApp) -> String {
    let reg = app.registry_key.trim().to_lowercase();
    if !reg.is_empty() {
        return reg;
    }
    format!(
        "{}|{}",
        app.display_name.trim().to_lowercase(),
        app.publisher.trim().to_lowercase()
    )
}

fn app_notes_path() -> PathBuf {
    leftovers::data_dir().join("app_notes.json")
}

fn app_ratings_path() -> PathBuf {
    leftovers::data_dir().join("app_ratings.json")
}

/// Загружает заметки пользователя к программам из указанного файла.
pub fn load_app_notes_from(path: &Path) -> HashMap<String, String> {
    let Ok(text) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&text) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        .collect()
}

/// Загружает заметки к программам (`app_notes.json` в папке данных Scrub или `%LOCALAPPDATA%\Scrub`).
pub fn load_app_notes() -> HashMap<String, String> {
    load_app_notes_from(&app_notes_path())
}

/// Сохраняет заметки к программам.
pub fn save_app_notes(notes: &HashMap<String, String>) -> Result<(), String> {
    save_json_file(&app_notes_path(), notes)
}

/// Загружает оценки программ (1–5) из указанного файла.
pub fn load_app_ratings_from(path: &Path) -> HashMap<String, u8> {
    let Ok(text) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, u8>>(&text) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter(|(k, v)| !k.trim().is_empty() && (1..=5).contains(v))
        .collect()
}

/// Загружает оценки программ (`app_ratings.json`).
pub fn load_app_ratings() -> HashMap<String, u8> {
    load_app_ratings_from(&app_ratings_path())
}

/// Сохраняет оценки программ.
pub fn save_app_ratings(ratings: &HashMap<String, u8>) -> Result<(), String> {
    let clean: HashMap<String, u8> = ratings
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && (1..=5).contains(*v))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    save_json_file(&app_ratings_path(), &clean)
}

fn save_json_file<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            crate::trf!(
                "Не удалось создать папку данных '{}': {e}",
                parent.display()
            )
        })?;
    }
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| crate::trf!("Ошибка сериализации JSON: {e}"))?;
    fs::write(path, json.as_bytes())
        .map_err(|e| crate::trf!("Не удалось записать '{}': {e}", path.display()))
}

// ---------------------------------------------------------------------------
// 3 и 7. Свойства приложения: значения реестра, файл деинсталлятора, подпись
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct FileDetails {
    pub exists: bool,
    pub size_bytes: u64,
    pub modified_unix: u64,
}

/// Сведения о файле (размер и время изменения) без запуска файла.
pub fn file_details(path: &Path) -> FileDetails {
    let Ok(meta) = fs::metadata(path) else {
        return FileDetails::default();
    };
    let modified_unix = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    FileDetails {
        exists: meta.is_file(),
        size_bytes: meta.len(),
        modified_unix,
    }
}

/// Возвращает путь к исполняемому файлу деинсталлятора (для вкладки «Файл и подпись»).
/// Для `msiexec` и несуществующих путей возвращает `None`.
pub fn uninstaller_exe_path(app: &InstalledApp) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for cmd in [&app.uninstall_string, &app.quiet_uninstall_string] {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (program_raw, _) = apps::split_command_line(trimmed);
        let program = extras::expand_env_vars(program_raw.trim().trim_matches('"'));
        if program.is_empty() {
            continue;
        }
        let lower = program.to_lowercase();
        if lower == "msiexec"
            || lower == "msiexec.exe"
            || lower.ends_with("\\msiexec.exe")
            || lower == "cmd"
            || lower == "cmd.exe"
        {
            continue;
        }
        let path = PathBuf::from(&program);
        if is_drive_path(&program) {
            if path.is_file() {
                return Some(path);
            }
            candidates.push(path);
        } else if !app.install_location.trim().is_empty() {
            let joined = Path::new(app.install_location.trim().trim_matches('"')).join(&program);
            if joined.is_file() {
                return Some(joined);
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Значения ветки реестра программы в виде пар «имя → значение» (для вкладки «Реестр»).
pub fn registry_values(full_key_path: &str) -> Vec<(String, String)> {
    let Ok((hive, subkey)) = leftovers::parse_reg_path(full_key_path) else {
        return Vec::new();
    };
    let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, val) in key.enum_values().filter_map(|v| v.ok()).take(200) {
        let label = if name.is_empty() {
            crate::i18n::tr("(По умолчанию)")
        } else {
            name
        };
        let text = match val.vtype {
            winreg::enums::REG_SZ | winreg::enums::REG_EXPAND_SZ => {
                let units: Vec<u16> = val
                    .bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&units)
                    .trim_end_matches('\0')
                    .to_string()
            }
            winreg::enums::REG_DWORD if val.bytes.len() >= 4 => {
                let v =
                    u32::from_le_bytes([val.bytes[0], val.bytes[1], val.bytes[2], val.bytes[3]]);
                format!("{v} (0x{v:08X})")
            }
            _ => {
                if val.bytes.is_empty() {
                    "—".to_string()
                } else {
                    crate::trf!("двоичные данные, {} байт", val.bytes.len())
                }
            }
        };
        out.push((label, text));
    }
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignatureInfo {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub signer: String,
    #[serde(default)]
    pub thumbprint: String,
    #[serde(default)]
    pub error: String,
}

/// Человекочитаемая подпись статуса Authenticode.
pub fn signature_status_label(status: &str) -> String {
    match status {
        "Valid" => crate::i18n::tr("Подпись действительна"),
        "NotSigned" => crate::i18n::tr("Файл не подписан"),
        "HashMismatch" => crate::i18n::tr("Подпись повреждена (хэш не совпадает)"),
        "NotTrusted" => crate::i18n::tr("Издатель не является доверенным"),
        "UnknownError" => crate::i18n::tr("Не удалось проверить подпись"),
        "FileNotFound" => crate::i18n::tr("Файл деинсталлятора не найден"),
        "Error" => crate::i18n::tr("Ошибка проверки подписи"),
        "Unavailable" => crate::i18n::tr("Проверка подписи недоступна в этой системе"),
        other => other.to_string(),
    }
}

/// Проверяет цифровую подпись файла через PowerShell `Get-AuthenticodeSignature`
/// (только чтение, без сети).
#[cfg(windows)]
pub fn check_authenticode(path: &Path) -> SignatureInfo {
    if !path.is_file() {
        return SignatureInfo {
            status: "FileNotFound".to_string(),
            error: path.display().to_string(),
            ..Default::default()
        };
    }
    let ps_path = format!("'{}'", path.to_string_lossy().replace('\'', "''"));
    let mut script = String::new();
    script.push_str(
        "$ErrorActionPreference='Stop'; try { $s = Get-AuthenticodeSignature -LiteralPath ",
    );
    script.push_str(&ps_path);
    script.push_str("; $cert = $s.SignerCertificate; [pscustomobject]@{ status = [string]$s.Status; signer = if ($cert) { [string]$cert.Subject } else { '' }; thumbprint = if ($cert) { [string]$cert.Thumbprint } else { '' }; error = '' } | ConvertTo-Json -Compress } catch { [pscustomobject]@{ status = 'Error'; signer = ''; thumbprint = ''; error = [string]$_.Exception.Message } | ConvertTo-Json -Compress }");
    match run_powershell(&script, Duration::from_secs(20)) {
        Ok((_, stdout, stderr)) => {
            let trimmed = stdout.trim();
            if let Ok(raw) = serde_json::from_str::<SignatureInfo>(trimmed) {
                let status = if raw.status.trim().is_empty() {
                    "UnknownError".to_string()
                } else {
                    raw.status.trim().to_string()
                };
                SignatureInfo {
                    status,
                    signer: raw.signer.trim().to_string(),
                    thumbprint: raw.thumbprint.trim().to_string(),
                    error: raw.error.trim().to_string(),
                }
            } else {
                let detail = if !stderr.trim().is_empty() {
                    stderr.trim().to_string()
                } else {
                    trimmed.chars().take(300).collect()
                };
                SignatureInfo {
                    status: "Error".to_string(),
                    error: detail,
                    ..Default::default()
                }
            }
        }
        Err(err) => SignatureInfo {
            status: "Error".to_string(),
            error: err,
            ..Default::default()
        },
    }
}

#[cfg(not(windows))]
pub fn check_authenticode(_path: &Path) -> SignatureInfo {
    SignatureInfo {
        status: "Unavailable".to_string(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// 9. Команды контекстного меню Проводника (идея Kudu)
// ---------------------------------------------------------------------------

/// Корни реестра, где перечисляются пользовательские команды контекстного меню.
const CONTEXT_SCOPES: &[(&str, &str)] = &[
    ("HKCU", r"Software\Classes\*\shell"),
    ("HKCU", r"Software\Classes\Directory\shell"),
    ("HKCU", r"Software\Classes\Directory\Background\shell"),
    ("HKCU", r"Software\Classes\Folder\shell"),
    ("HKCU", r"Software\Classes\Drive\shell"),
    ("HKCU", r"Software\Classes\AllFilesystemObjects\shell"),
    ("HKLM", r"SOFTWARE\Classes\*\shell"),
    ("HKLM", r"SOFTWARE\Classes\Directory\shell"),
    ("HKLM", r"SOFTWARE\Classes\Directory\Background\shell"),
    ("HKLM", r"SOFTWARE\Classes\Folder\shell"),
    ("HKLM", r"SOFTWARE\Classes\Drive\shell"),
    ("HKLM", r"SOFTWARE\Classes\AllFilesystemObjects\shell"),
];

#[derive(Debug, Clone, Default)]
pub struct ContextMenuEntry {
    /// Полный путь ветки команды (например, `HKCU\Software\Classes\*\shell\App`).
    pub key_path: String,
    pub scope: String,
    pub verb: String,
    pub title: String,
    pub command: String,
    pub disabled: bool,
    pub protection: Option<String>,
}

/// Системные и служебные команды контекстного меню, которые нельзя отключать.
pub fn context_entry_protection(title: &str, verb: &str, command: &str) -> Option<String> {
    let text = format!("{title} {verb} {command}").to_lowercase();
    if let Some(kw) = [
        "windows",
        "microsoft",
        "defender",
        "security",
        "update",
        "system32",
        "syswow64",
        "winsxs",
        "%systemroot%",
        "\\windows\\",
        "c:\\windows",
        "explorer.exe",
        "powershell",
        "cmd.exe",
        "bitlocker",
        "previous versions",
        "restore previous",
        "give access",
        "grant access",
        "share with",
        "stop sharing",
        "cast to",
        "pin to start",
        "pin to quick access",
        "include in library",
        "scan with",
        "send to",
        "sendto",
        "print",
        "troubleshoot",
        "compatibility",
        "encrypt",
        "offline",
    ]
    .iter()
    .find(|kw| text.contains(**kw))
    {
        return Some(crate::trf!(
            "системная или служебная команда (признак: «{}»)",
            kw.trim()
        ));
    }
    None
}

/// Проверяет, что ветка относится ровно к одной команде в разрешённых областях `shell`.
pub fn is_allowed_context_key(key_path: &str) -> bool {
    let lower = key_path.trim().to_lowercase();
    for (hive, sub) in CONTEXT_SCOPES {
        let prefix = format!("{}\\{}\\", hive.to_lowercase(), sub.to_lowercase());
        if let Some(rest) = lower.strip_prefix(&prefix)
            && !rest.is_empty()
            && !rest.contains('\\')
        {
            return true;
        }
    }
    false
}

/// Перечисляет команды контекстного меню в областях `*`, `Directory`, `Directory\Background`,
/// `Folder`, `Drive`, `AllFilesystemObjects` (HKCU и HKLM). Только чтение.
pub fn list_context_menu_entries() -> Vec<ContextMenuEntry> {
    let mut entries = Vec::new();
    for (hive_name, sub) in CONTEXT_SCOPES {
        let full_scope = format!("{hive_name}\\{sub}");
        let Ok((hive, subkey)) = leftovers::parse_reg_path(&full_scope) else {
            continue;
        };
        let root = RegKey::predef(hive);
        let Ok(shell_key) = root.open_subkey_with_flags(&subkey, KEY_READ) else {
            continue;
        };
        for verb in shell_key.enum_keys().filter_map(|k| k.ok()) {
            let key_path = format!("{full_scope}\\{verb}");
            let Ok(verb_key) = shell_key.open_subkey_with_flags(&verb, KEY_READ) else {
                continue;
            };
            let title = read_reg_string(&verb_key, "MUIVerb")
                .or_else(|| read_reg_string(&verb_key, ""))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| verb.clone());
            let command = verb_key
                .open_subkey_with_flags("command", KEY_READ)
                .ok()
                .and_then(|cmd_key| read_reg_string(&cmd_key, ""))
                .unwrap_or_default()
                .trim()
                .to_string();
            let disabled = verb_key.get_raw_value("LegacyDisable").is_ok();
            let protection = context_entry_protection(&title, &verb, &command);
            entries.push(ContextMenuEntry {
                key_path,
                scope: full_scope.clone(),
                verb,
                title,
                command,
                disabled,
                protection,
            });
        }
    }
    entries.sort_by(|a, b| {
        a.protected_flag()
            .cmp(&b.protected_flag())
            .then_with(|| a.scope.to_lowercase().cmp(&b.scope.to_lowercase()))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    entries
}

impl ContextMenuEntry {
    fn protected_flag(&self) -> u8 {
        if self.protection.is_some() { 1 } else { 0 }
    }
}

/// Отключает или включает команду контекстного меню через значение `LegacyDisable`.
/// Перед изменением обязательно создаётся `.reg`-бэкап ветки команды.
pub fn set_context_menu_disabled(
    entry: &ContextMenuEntry,
    disable: bool,
) -> Result<String, String> {
    if let Some(reason) = context_entry_protection(&entry.title, &entry.verb, &entry.command) {
        return Err(crate::trf!("Команда контекстного меню защищена: {reason}"));
    }
    if !is_allowed_context_key(&entry.key_path) {
        return Err(crate::i18n::tr(
            "Нельзя изменить: ветка не относится к разрешённым командам контекстного меню.",
        )
        .to_string());
    }
    if !leftovers::registry_key_exists(&entry.key_path) {
        return Err(crate::i18n::tr("Ветка команды контекстного меню не найдена.").to_string());
    }
    let backup = leftovers::backup_registry_key(&entry.key_path)?;
    let (hive, subkey) = leftovers::parse_reg_path(&entry.key_path)?;
    let key = RegKey::predef(hive)
        .open_subkey_with_flags(&subkey, KEY_READ | KEY_WRITE)
        .map_err(|e| crate::trf!("Не удалось открыть ветку команды меню: {e}"))?;
    if disable {
        let empty = String::new();
        key.set_value("LegacyDisable", &empty)
            .map_err(|e| crate::trf!("Не удалось записать LegacyDisable: {e}"))?;
    } else {
        match key.delete_value("LegacyDisable") {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(crate::trf!("Не удалось удалить LegacyDisable: {e}")),
        }
    }
    let action = if disable {
        crate::i18n::tr("отключена")
    } else {
        crate::i18n::tr("включена")
    };
    Ok(crate::trf!(
        "Команда контекстного меню «{}» {}; бэкап: {}",
        entry.title,
        action,
        backup.display()
    ))
}

// ---------------------------------------------------------------------------
// 10. Аудит среды разработки (только чтение)
// ---------------------------------------------------------------------------

/// Переменные окружения, которые обычно задают среды разработки.
pub const DEV_ENV_NAMES: &[&str] = &[
    "JAVA_HOME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "DOTNET_ROOT",
    "GOPATH",
    "GOROOT",
    "NODE_PATH",
    "NVM_HOME",
    "PYTHONPATH",
    "NUGET_PACKAGES",
    "GRADLE_USER_HOME",
    "MAVEN_HOME",
    "M2_HOME",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "FLUTTER_ROOT",
    "KOTLIN_HOME",
    "CMAKE_PREFIX_PATH",
    "CC",
    "CXX",
    "VCPKG_ROOT",
    "MSYS2_ROOT",
    "PHP_HOME",
    "RUBY_HOME",
    "PERL5LIB",
    "ELECTRON_CACHE",
    "PLAYWRIGHT_BROWSERS_PATH",
];

const DEV_ENV_COMMAND_VARS: &[&str] = &["CC", "CXX"];
const DEV_ENV_PATH_LIST_VARS: &[&str] =
    &["CMAKE_PREFIX_PATH", "PERL5LIB", "PYTHONPATH", "NODE_PATH"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevEnvStatus {
    Ok,
    Partial,
    MissingPath,
    Empty,
    Command,
}

#[derive(Debug, Clone)]
pub struct DevEnvVar {
    pub name: String,
    pub scope: String,
    pub raw: String,
    pub expanded: String,
    pub status: DevEnvStatus,
}

/// Подпись статуса переменной среды разработки.
pub fn dev_env_status_label(status: DevEnvStatus) -> String {
    match status {
        DevEnvStatus::Ok => crate::i18n::tr("ок"),
        DevEnvStatus::Partial => crate::i18n::tr("часть путей отсутствует"),
        DevEnvStatus::MissingPath => crate::i18n::tr("папка не найдена"),
        DevEnvStatus::Empty => crate::i18n::tr("пусто"),
        DevEnvStatus::Command => crate::i18n::tr("команда"),
    }
}

/// Классифицирует значение переменной среды разработки.
pub fn classify_dev_env_value(name: &str, raw: &str) -> (String, DevEnvStatus) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), DevEnvStatus::Empty);
    }
    if DEV_ENV_COMMAND_VARS.contains(&name) {
        return (trimmed.to_string(), DevEnvStatus::Command);
    }
    let expanded = extras::expand_env_vars(trimmed);
    if DEV_ENV_PATH_LIST_VARS.contains(&name) {
        let parts: Vec<String> = expanded
            .split(';')
            .map(|p| p.trim().trim_matches('"').to_string())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return (expanded, DevEnvStatus::Empty);
        }
        let existing = parts
            .iter()
            .filter(|p| Path::new(p.as_str()).exists())
            .count();
        let status = if existing == 0 {
            DevEnvStatus::MissingPath
        } else if existing == parts.len() {
            DevEnvStatus::Ok
        } else {
            DevEnvStatus::Partial
        };
        return (expanded, status);
    }
    let path = expanded.trim().trim_matches('"');
    let status = if path.is_empty() {
        DevEnvStatus::Empty
    } else if Path::new(path).exists() {
        DevEnvStatus::Ok
    } else {
        DevEnvStatus::MissingPath
    };
    (expanded, status)
}

fn read_env_branch(hive: winreg::HKEY, subkey: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(subkey, KEY_READ) else {
        return out;
    };
    for (name, _) in key.enum_values().filter_map(|v| v.ok()) {
        if let Some(value) = read_reg_string(&key, &name) {
            out.insert(name.to_uppercase(), value);
        }
    }
    out
}

/// Проверяет переменные окружения разработки в реестре пользователя и системы.
/// Ничего не меняет; возвращает только реально заданные переменные.
pub fn audit_dev_environment() -> Vec<DevEnvVar> {
    let user = read_env_branch(HKEY_CURRENT_USER, "Environment");
    let system = read_env_branch(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    );
    let mut out = Vec::new();
    for name in DEV_ENV_NAMES {
        for (scope_key, branch) in [("user", &user), ("system", &system)] {
            if let Some(raw) = branch.get(*name) {
                let (expanded, status) = classify_dev_env_value(name, raw);
                out.push(DevEnvVar {
                    name: (*name).to_string(),
                    scope: scope_key.to_string(),
                    raw: raw.clone(),
                    expanded,
                    status,
                });
            }
        }
    }
    out
}

/// Подпись области переменной среды («Пользователь» / «Система»).
pub fn dev_env_scope_label(scope: &str) -> String {
    match scope {
        "user" => crate::i18n::tr("Пользователь"),
        "system" => crate::i18n::tr("Система"),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 11. Сеть: DNS-кэш, ARP-кэш, профили Wi-Fi, сброс ARP
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct NetworkInfo {
    pub dns_count: Option<usize>,
    pub arp_count: usize,
    pub wifi_profiles: Vec<String>,
    pub error: String,
}

/// Считает записи ARP-кэша в выводе `arp -a`.
pub fn count_arp_entries(output: &str) -> usize {
    output
        .lines()
        .filter(|line| {
            let mut parts = line.split_whitespace();
            let Some(ip) = parts.next() else {
                return false;
            };
            let Some(mac) = parts.next() else {
                return false;
            };
            ip.parse::<std::net::Ipv4Addr>().is_ok()
                && mac.len() >= 11
                && mac.chars().filter(|c| *c == '-' || *c == ':').count() >= 5
                && mac
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || c == '-' || c == ':')
        })
        .count()
}

/// Извлекает имена Wi-Fi профилей из вывода `netsh wlan show profiles` (EN/RU).
pub fn parse_wifi_profiles(output: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((left, right)) = line.split_once(':') else {
            continue;
        };
        let left_trim = left.trim();
        let name = right.trim();
        if left_trim.is_empty() || name.is_empty() {
            continue;
        }
        let left_lower = left_trim.to_lowercase();
        if left_lower.contains("interface") || left_lower.contains("интерфейс") {
            continue;
        }
        if seen.insert(name.to_lowercase()) {
            out.push(name.to_string());
        }
    }
    out
}

fn parse_dns_count(stdout: &str) -> Option<usize> {
    stdout.lines().find_map(|line| {
        line.trim()
            .strip_prefix("SCRUB_DNS=")
            .and_then(|v| v.trim().parse::<usize>().ok())
    })
}

/// Читает состояние сетевых кэшей: количество записей DNS и ARP, имена Wi-Fi профилей.
/// Только чтение, без сети.
#[cfg(windows)]
pub fn network_info() -> NetworkInfo {
    let mut info = NetworkInfo::default();
    let mut errors: Vec<String> = Vec::new();

    let dns_script = "$ErrorActionPreference='Stop'; try { $c = @(Get-DnsClientCache).Count; Write-Output \"SCRUB_DNS=$c\" } catch { [Console]::Error.WriteLine([string]$_.Exception.Message); exit 1 }";
    match run_powershell(dns_script, Duration::from_secs(15)) {
        Ok((_, stdout, stderr)) => {
            info.dns_count = parse_dns_count(&stdout);
            if info.dns_count.is_none() {
                let detail = stderr.trim();
                errors.push(if detail.is_empty() {
                    crate::i18n::tr("не удалось прочитать DNS-кэш").to_string()
                } else {
                    detail.to_string()
                });
            }
        }
        Err(err) => errors.push(err),
    }

    match run_native_ps(&system32_exe("arp.exe"), "-a", Duration::from_secs(10)) {
        Ok((_, stdout, stderr)) => {
            info.arp_count = count_arp_entries(&stdout);
            if info.arp_count == 0 && !stderr.trim().is_empty() {
                errors.push(stderr.trim().to_string());
            }
        }
        Err(err) => errors.push(err),
    }

    match run_native_ps(
        &system32_exe("netsh.exe"),
        "wlan show profiles",
        Duration::from_secs(10),
    ) {
        Ok((_, stdout, _stderr)) => {
            info.wifi_profiles = parse_wifi_profiles(&stdout);
        }
        Err(err) => errors.push(err),
    }

    info.error = errors.join("; ");
    info
}

#[cfg(not(windows))]
pub fn network_info() -> NetworkInfo {
    NetworkInfo::default()
}

/// Сбрасывает ARP-кэш через `netsh interface ip delete arpcache` (после подтверждения).
pub fn flush_arp_cache() -> Result<String, String> {
    #[cfg(windows)]
    {
        let netsh = system32_exe("netsh.exe");
        let result = run_hidden_capture(
            &netsh,
            &[
                "interface".to_string(),
                "ip".to_string(),
                "delete".to_string(),
                "arpcache".to_string(),
            ],
            Duration::from_secs(15),
        );
        match result {
            Ok((true, _, _)) => Ok(crate::i18n::tr("ARP-кэш очищен.").to_string()),
            Ok((false, stdout, stderr)) => {
                let detail = if !stderr.trim().is_empty() {
                    stderr.trim().to_string()
                } else {
                    stdout.trim().to_string()
                };
                Err(crate::trf!("Не удалось очистить ARP-кэш: {detail}"))
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(windows))]
    {
        Err(crate::i18n::tr("Сброс ARP-кэша поддерживается только в Windows.").to_string())
    }
}

// ---------------------------------------------------------------------------
// 12. Программы, которые могут мешать очистке (только обнаружение)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RunningBlocker {
    pub process: String,
    pub label: String,
    pub pids: Vec<u32>,
}

/// Сопоставляет имя процесса известной программе (каноническая подпись).
pub fn blocker_label_key(exe_lower: &str) -> Option<&'static str> {
    match exe_lower {
        "chrome.exe" => Some("Google Chrome"),
        "msedge.exe" => Some("Microsoft Edge"),
        "firefox.exe" => Some("Mozilla Firefox"),
        "opera.exe" => Some("Opera"),
        "brave.exe" => Some("Brave"),
        "vivaldi.exe" => Some("Vivaldi"),
        "browser.exe" => Some("Yandex Browser"),
        "onedrive.exe" => Some("Microsoft OneDrive"),
        "dropbox.exe" => Some("Dropbox"),
        "googledrivefs.exe" => Some("Google Drive"),
        "telegram.exe" => Some("Telegram"),
        "discord.exe" => Some("Discord"),
        "slack.exe" => Some("Slack"),
        "ms-teams.exe" | "teams.exe" => Some("Microsoft Teams"),
        "steam.exe" => Some("Steam"),
        "spotify.exe" => Some("Spotify"),
        "code.exe" => Some("Visual Studio Code"),
        "devenv.exe" => Some("Visual Studio"),
        "idea64.exe" => Some("IntelliJ IDEA"),
        "qbittorrent.exe" => Some("qBittorrent"),
        "utorrent.exe" => Some("µTorrent"),
        _ => None,
    }
}

/// Локализованная подпись известной программы-блокера.
pub fn blocker_display_label(key: &str) -> String {
    match key {
        "Yandex Browser" => crate::i18n::tr("Яндекс Браузер"),
        "Google Drive" => crate::i18n::tr("Google Диск"),
        other => other.to_string(),
    }
}

/// Находит запущенные браузеры и программы, которые часто держат файлы открытыми.
/// Только чтение снимка процессов, без завершения процессов.
#[cfg(windows)]
pub fn detect_cleaner_blockers() -> Vec<RunningBlocker> {
    use win::*;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let invalid_handle = (-1isize) as *mut std::ffi::c_void;
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot == invalid_handle {
        return Vec::new();
    }
    let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
    let mut grouped: BTreeMap<String, (String, &'static str, Vec<u32>)> = BTreeMap::new();
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while ok {
        let end = entry
            .sz_exe_file
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.sz_exe_file.len());
        let exe = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
        let lower = exe.to_lowercase();
        if let Some(label_key) = blocker_label_key(&lower) {
            let item = grouped
                .entry(lower)
                .or_insert_with(|| (exe.clone(), label_key, Vec::new()));
            item.2.push(entry.th32_process_id);
        }
        ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe {
        CloseHandle(snapshot);
    }
    let mut out: Vec<RunningBlocker> = grouped
        .into_values()
        .map(|(exe, label_key, mut pids)| {
            pids.sort_unstable();
            pids.dedup();
            RunningBlocker {
                process: exe,
                label: blocker_display_label(label_key),
                pids,
            }
        })
        .collect();
    out.sort_by_key(|a| a.label.to_lowercase());
    out
}

#[cfg(not(windows))]
pub fn detect_cleaner_blockers() -> Vec<RunningBlocker> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// 13. Живой монитор производительности
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct PerfSample {
    pub cpu_pct: f32,
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub ram_pct: u32,
    pub uptime_secs: u64,
}

/// Вычисляет загрузку CPU в процентах по дельтам `GetSystemTimes`.
/// В Windows `kernel` уже включает время простоя (`idle`).
pub fn cpu_percent_from_deltas(idle_delta: u64, kernel_delta: u64, user_delta: u64) -> f32 {
    let total = kernel_delta.saturating_add(user_delta);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(idle_delta);
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

/// Форматирует аптайм в компактный вид (`1 д 2 ч 3 мин` / `2 ч 3 мин` / `3 мин`).
pub fn format_uptime(secs: u64) -> String {
    let total_min = secs / 60;
    let days = total_min / 1440;
    let hours = (total_min % 1440) / 60;
    let mins = total_min % 60;
    if days > 0 {
        crate::trf!("{days} д {hours} ч {mins} мин")
    } else if hours > 0 {
        crate::trf!("{hours} ч {mins} мин")
    } else {
        crate::trf!("{mins} мин")
    }
}

/// Снимает текущие показатели CPU/RAM/аптайма. Первый вызов CPU возвращает 0 %,
/// потому что для расчёта нужны два замера `GetSystemTimes`.
#[cfg(windows)]
pub fn perf_sample() -> PerfSample {
    use win::*;
    static CPU_SAMPLE: Mutex<Option<(u64, u64, u64)>> = Mutex::new(None);

    let mut idle = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let times_ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0;
    let ft = |t: FileTime| -> u64 { ((t.high as u64) << 32) | t.low as u64 };
    let mut cpu_pct = 0.0f32;
    if times_ok {
        let cur = (ft(idle), ft(kernel), ft(user));
        if let Ok(mut guard) = CPU_SAMPLE.lock() {
            if let Some((prev_idle, prev_kernel, prev_user)) = *guard {
                cpu_pct = cpu_percent_from_deltas(
                    cur.0.saturating_sub(prev_idle),
                    cur.1.saturating_sub(prev_kernel),
                    cur.2.saturating_sub(prev_user),
                );
            }
            *guard = Some(cur);
        }
    }

    let mut mem: MemoryStatusEx = unsafe { std::mem::zeroed() };
    mem.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
    let (total, avail, load) = if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
        (mem.ull_total_phys, mem.ull_avail_phys, mem.dw_memory_load)
    } else {
        (0, 0, 0)
    };
    let used = total.saturating_sub(avail);
    let ram_pct = if total > 0 {
        ((used as u128 * 100 / total as u128) as u32).min(100)
    } else {
        load
    };
    let uptime_secs = unsafe { GetTickCount64() } / 1000;
    PerfSample {
        cpu_pct,
        ram_used_bytes: used,
        ram_total_bytes: total,
        ram_pct,
        uptime_secs,
    }
}

#[cfg(not(windows))]
pub fn perf_sample() -> PerfSample {
    PerfSample::default()
}

// ---------------------------------------------------------------------------
// 14. Обзор накопителей
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct DriveInfo {
    pub letter: String,
    pub root: String,
    pub drive_type: String,
    pub label: String,
    pub filesystem: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
}

/// Код типа накопителя по значению `GetDriveTypeW`.
pub fn drive_type_code(raw: u32) -> &'static str {
    match raw {
        2 => "removable",
        3 => "fixed",
        4 => "network",
        5 => "cdrom",
        6 => "ramdisk",
        _ => "unknown",
    }
}

/// Локализованная подпись типа накопителя.
pub fn drive_type_label(code: &str) -> String {
    match code {
        "fixed" => crate::i18n::tr("Локальный диск"),
        "removable" => crate::i18n::tr("Съёмный носитель"),
        "network" => crate::i18n::tr("Сетевой диск"),
        "cdrom" => crate::i18n::tr("Оптический привод"),
        "ramdisk" => crate::i18n::tr("Виртуальный диск"),
        _ => crate::i18n::tr("Неизвестно"),
    }
}

/// Разбирает список строк, разделённых NUL (`GetLogicalDriveStringsW`).
pub fn parse_multi_sz(buf: &[u16]) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for &unit in buf {
        if unit == 0 {
            if current.is_empty() {
                if !out.is_empty() {
                    break;
                }
            } else {
                out.push(String::from_utf16_lossy(&current));
                current.clear();
            }
        } else {
            current.push(unit);
        }
    }
    if !current.is_empty() {
        out.push(String::from_utf16_lossy(&current));
    }
    out
}

/// Перечисляет логические диски с типом, меткой, файловой системой и свободным местом.
#[cfg(windows)]
pub fn list_drives() -> Vec<DriveInfo> {
    use win::*;
    let mut buf = [0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };
    if len == 0 || len as usize >= buf.len() {
        return Vec::new();
    }
    let roots = parse_multi_sz(&buf[..len as usize]);
    let mut drives = Vec::new();
    for root in roots {
        let wide = to_wide_nul(&root);
        let raw_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
        let drive_type = drive_type_code(raw_type).to_string();

        let mut free_to_caller = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        let free_ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_to_caller,
                &mut total,
                &mut total_free,
            )
        } != 0;
        let free_bytes = if free_ok { free_to_caller } else { 0 };
        let total_bytes = if free_ok { total } else { 0 };

        let mut label_buf = [0u16; 261];
        let mut fs_buf = [0u16; 261];
        let mut serial = 0u32;
        let mut max_component = 0u32;
        let mut flags = 0u32;
        let vol_ok = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                &mut serial,
                &mut max_component,
                &mut flags,
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        } != 0;
        let take_str = |buf: &[u16]| -> String {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end]).trim().to_string()
        };
        let (label, filesystem) = if vol_ok {
            (take_str(&label_buf), take_str(&fs_buf))
        } else {
            (String::new(), String::new())
        };

        drives.push(DriveInfo {
            letter: root.trim_end_matches('\\').to_string(),
            root,
            drive_type,
            label,
            filesystem,
            total_bytes,
            free_bytes,
            used_bytes: total_bytes.saturating_sub(free_bytes),
        });
    }
    drives.sort_by(|a, b| a.root.cmp(&b.root));
    drives
}

#[cfg(not(windows))]
pub fn list_drives() -> Vec<DriveInfo> {
    Vec::new()
}

// ---------------------------------------------------------------------------
// 15. Здоровье дисков (S.M.A.R.T.) через PowerShell, только чтение
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmartDisk {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub media: String,
    #[serde(default)]
    pub health: String,
    #[serde(default)]
    pub operational: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub wear: Option<i64>,
    #[serde(default)]
    pub temperature: Option<i64>,
    #[serde(default)]
    pub read_errors: Option<i64>,
    #[serde(default)]
    pub write_errors: Option<i64>,
    #[serde(default)]
    pub power_on_hours: Option<i64>,
}

#[cfg(windows)]
const SMART_SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$disks = @(Get-PhysicalDisk | ForEach-Object {
  $d = $_
  $r = $d | Get-StorageReliabilityCounter -ErrorAction SilentlyContinue
  [pscustomobject]@{
    name = [string]$d.FriendlyName
    media = [string]$d.MediaType
    health = [string]$d.HealthStatus
    operational = [string]$d.OperationalStatus
    size_bytes = [uint64]$d.Size
    wear = if ($r) { $r.Wear } else { $null }
    temperature = if ($r) { $r.Temperature } else { $null }
    read_errors = if ($r) { $r.ReadErrorsTotal } else { $null }
    write_errors = if ($r) { $r.WriteErrorsTotal } else { $null }
    power_on_hours = if ($r) { $r.PowerOnHours } else { $null }
  }
})
ConvertTo-Json -InputObject $disks -Compress -Depth 4
"#;

/// Разбирает JSON от PowerShell (`Get-PhysicalDisk` + `Get-StorageReliabilityCounter`).
pub fn parse_smart_json(text: &str) -> Result<Vec<SmartDisk>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| crate::trf!("Не удалось разобрать ответ о состоянии дисков: {e}"))?;
    let items: Vec<serde_json::Value> = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(_) => vec![value],
        serde_json::Value::Null => Vec::new(),
        _ => Vec::new(),
    };
    let mut disks = Vec::new();
    for item in items {
        if let Ok(disk) = serde_json::from_value::<SmartDisk>(item) {
            disks.push(disk);
        }
    }
    Ok(disks)
}

/// Читает состояние накопителей и атрибуты надёжности (S.M.A.R.T.) через PowerShell.
#[cfg(windows)]
pub fn disk_health() -> Result<Vec<SmartDisk>, String> {
    let (success, stdout, stderr) = run_powershell(SMART_SCRIPT, Duration::from_secs(30))?;
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            crate::i18n::tr("Windows не вернул сведения о накопителях (Get-PhysicalDisk).")
                .to_string()
        } else {
            detail.to_string()
        });
    }
    if !success && !trimmed.starts_with('[') && !trimmed.starts_with('{') {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            trimmed.chars().take(300).collect()
        };
        return Err(detail);
    }
    parse_smart_json(trimmed)
}

#[cfg(not(windows))]
pub fn disk_health() -> Result<Vec<SmartDisk>, String> {
    Err(crate::i18n::tr("Проверка S.M.A.R.T. поддерживается только в Windows.").to_string())
}

// ---------------------------------------------------------------------------
// 16. Среда восстановления Windows (WinRE) через `reagentc /info`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct WinReInfo {
    pub available: bool,
    pub enabled: Option<bool>,
    pub location: String,
    pub status_line: String,
    pub raw: String,
    pub error: String,
}

/// Разбирает вывод `reagentc /info` (английский и русский).
pub fn parse_winre_output(output: &str) -> WinReInfo {
    let mut info = WinReInfo {
        raw: output.trim().to_string(),
        ..Default::default()
    };
    info.available = !info.raw.is_empty();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        let has_state_word = lower.contains("enabled")
            || lower.contains("disabled")
            || lower.contains("включ")
            || lower.contains("отключ");
        let looks_like_status = lower.contains("windows re status")
            || lower.contains("состояние windows re")
            || lower.contains("состояние среды восстановления windows")
            || (lower.contains("windows recovery environment") && has_state_word)
            || (lower.contains("среды восстановления windows") && has_state_word);
        if looks_like_status && has_state_word {
            if lower.contains("disabled") || lower.contains("отключ") {
                info.enabled = Some(false);
                info.status_line = trimmed.to_string();
            } else if lower.contains("enabled") || lower.contains("включ") {
                info.enabled = Some(true);
                info.status_line = trimmed.to_string();
            }
        }
        let looks_like_location = lower.contains("windows re location")
            || lower.contains("расположение среды восстановления windows")
            || lower.contains("расположение windows re")
            || lower.contains("recovery image location")
            || lower.contains("расположение образа восстановления");
        if looks_like_location && let Some((_, right)) = trimmed.split_once(':') {
            let value = right.trim();
            if !value.is_empty() {
                info.location = value.to_string();
            }
        }
    }
    info
}

#[cfg(windows)]
const WINRE_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
try {
  $enc = [System.Text.Encoding]::GetEncoding([System.Globalization.CultureInfo]::CurrentCulture.TextInfo.OEMCodePage)
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = (Join-Path $env:SystemRoot 'System32\reagentc.exe')
  $psi.Arguments = '/info'
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true
  $psi.StandardOutputEncoding = $enc
  $psi.StandardErrorEncoding = $enc
  $p = [System.Diagnostics.Process]::Start($psi)
  $out = $p.StandardOutput.ReadToEnd()
  $err = $p.StandardError.ReadToEnd()
  $p.WaitForExit()
  Write-Output $out
  if ($p.ExitCode -ne 0) { [Console]::Error.WriteLine($err); exit 1 }
} catch {
  [Console]::Error.WriteLine([string]$_.Exception.Message)
  exit 1
}
"#;

/// Читает состояние среды восстановления Windows (WinRE). Только чтение.
#[cfg(windows)]
pub fn winre_info() -> WinReInfo {
    match run_powershell(WINRE_SCRIPT, Duration::from_secs(15)) {
        Ok((success, stdout, stderr)) => {
            let mut info = parse_winre_output(&stdout);
            if info.raw.is_empty() {
                info.available = false;
                let detail = stderr.trim();
                info.error = if detail.is_empty() {
                    crate::i18n::tr("reagentc не вернул сведений о среде восстановления.")
                        .to_string()
                } else {
                    detail.to_string()
                };
            } else if !success && info.enabled.is_none() && !stderr.trim().is_empty() {
                info.error = stderr.trim().to_string();
            }
            info
        }
        Err(err) => WinReInfo {
            error: err,
            ..Default::default()
        },
    }
}

#[cfg(not(windows))]
pub fn winre_info() -> WinReInfo {
    WinReInfo {
        error: crate::i18n::tr("Сведения WinRE доступны только в Windows.").to_string(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// 18. Анализ кэшей браузеров и приложений (только чтение, без удаления)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CacheFolderSize {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone)]
pub struct AppSpaceEntry {
    pub app: String,
    pub category: String,
    pub bytes: u64,
    pub files: u64,
    pub folders: Vec<CacheFolderSize>,
}

struct CacheGroup {
    app: &'static str,
    category: &'static str,
    env_var: &'static str,
    base_rel: &'static str,
    subpaths: &'static [&'static str],
}

const CACHE_GROUPS: &[CacheGroup] = &[
    CacheGroup {
        app: "Google Chrome",
        category: "browser",
        env_var: "LOCALAPPDATA",
        base_rel: r"Google\Chrome\User Data\Default",
        subpaths: &[
            "Cache",
            "Code Cache",
            "GPUCache",
            "Service Worker\\CacheStorage",
        ],
    },
    CacheGroup {
        app: "Microsoft Edge",
        category: "browser",
        env_var: "LOCALAPPDATA",
        base_rel: r"Microsoft\Edge\User Data\Default",
        subpaths: &[
            "Cache",
            "Code Cache",
            "GPUCache",
            "Service Worker\\CacheStorage",
        ],
    },
    CacheGroup {
        app: "Yandex Browser",
        category: "browser",
        env_var: "LOCALAPPDATA",
        base_rel: r"Yandex\YandexBrowser\User Data\Default",
        subpaths: &[
            "Cache",
            "Code Cache",
            "GPUCache",
            "Service Worker\\CacheStorage",
        ],
    },
    CacheGroup {
        app: "Opera",
        category: "browser",
        env_var: "LOCALAPPDATA",
        base_rel: r"Opera Software\Opera Stable",
        subpaths: &["Cache", "Code Cache", "GPUCache"],
    },
    CacheGroup {
        app: "Brave",
        category: "browser",
        env_var: "LOCALAPPDATA",
        base_rel: r"BraveSoftware\Brave-Browser\User Data\Default",
        subpaths: &[
            "Cache",
            "Code Cache",
            "GPUCache",
            "Service Worker\\CacheStorage",
        ],
    },
    CacheGroup {
        app: "Vivaldi",
        category: "browser",
        env_var: "LOCALAPPDATA",
        base_rel: r"Vivaldi\User Data\Default",
        subpaths: &["Cache", "Code Cache", "GPUCache"],
    },
    CacheGroup {
        app: "Discord",
        category: "app",
        env_var: "APPDATA",
        base_rel: "discord",
        subpaths: &["Cache", "Code Cache", "GPUCache"],
    },
    CacheGroup {
        app: "Slack",
        category: "app",
        env_var: "APPDATA",
        base_rel: "Slack",
        subpaths: &["Cache", "Code Cache", "GPUCache"],
    },
    CacheGroup {
        app: "Microsoft Teams",
        category: "app",
        env_var: "APPDATA",
        base_rel: r"Microsoft\Teams",
        subpaths: &["Cache", "Code Cache", "GPUCache"],
    },
    CacheGroup {
        app: "npm",
        category: "package",
        env_var: "LOCALAPPDATA",
        base_rel: "npm-cache",
        subpaths: &[""],
    },
    CacheGroup {
        app: "pip",
        category: "package",
        env_var: "LOCALAPPDATA",
        base_rel: r"pip\Cache",
        subpaths: &[""],
    },
    CacheGroup {
        app: "Yarn",
        category: "package",
        env_var: "LOCALAPPDATA",
        base_rel: r"Yarn\Cache",
        subpaths: &[""],
    },
];

/// Локализованная подпись категории кэша приложения.
pub fn app_space_category_label(category: &str) -> String {
    match category {
        "browser" => crate::i18n::tr("Браузеры"),
        "app" => crate::i18n::tr("Приложения"),
        "package" => crate::i18n::tr("Пакетные менеджеры"),
        other => other.to_string(),
    }
}

/// Суммирует размер и количество файлов в папке (без перехода по ссылкам).
fn dir_size(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    for entry in walkdir::WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_file()
            && let Ok(meta) = entry.metadata()
        {
            bytes = bytes.saturating_add(meta.len());
            files += 1;
        }
    }
    (bytes, files)
}

fn firefox_cache_folders() -> Vec<CacheFolderSize> {
    let mut folders = Vec::new();
    let Ok(local) = env::var("LOCALAPPDATA") else {
        return folders;
    };
    let profiles = PathBuf::from(local).join(r"Mozilla\Firefox\Profiles");
    let Ok(entries) = fs::read_dir(&profiles) else {
        return folders;
    };
    let mut profile_dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    profile_dirs.sort();
    for profile in profile_dirs {
        for sub in ["cache2", "startupCache", "thumbnails"] {
            let path = profile.join(sub);
            if path.is_dir() {
                let (bytes, files) = dir_size(&path);
                if bytes > 0 {
                    folders.push(CacheFolderSize {
                        path: path.to_string_lossy().into_owned(),
                        bytes,
                        files,
                    });
                }
            }
        }
    }
    folders
}

/// Оценивает размеры кэшей известных браузеров, приложений и пакетных менеджеров
/// (только каталоги кэша, без профилей и пользовательских данных). Ничего не удаляет.
pub fn app_space_analysis() -> Vec<AppSpaceEntry> {
    let mut entries = Vec::new();
    for group in CACHE_GROUPS {
        let Ok(base_env) = env::var(group.env_var) else {
            continue;
        };
        if base_env.trim().is_empty() {
            continue;
        }
        let base = PathBuf::from(base_env).join(group.base_rel);
        let mut folders = Vec::new();
        for sub in group.subpaths {
            let path = if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            };
            if path.is_dir() {
                let (bytes, files) = dir_size(&path);
                if bytes > 0 {
                    folders.push(CacheFolderSize {
                        path: path.to_string_lossy().into_owned(),
                        bytes,
                        files,
                    });
                }
            }
        }
        let total_bytes: u64 = folders.iter().map(|f| f.bytes).sum();
        let total_files: u64 = folders.iter().map(|f| f.files).sum();
        if total_bytes > 0 {
            entries.push(AppSpaceEntry {
                app: group.app.to_string(),
                category: group.category.to_string(),
                bytes: total_bytes,
                files: total_files,
                folders,
            });
        }
    }

    let ff_folders = firefox_cache_folders();
    if !ff_folders.is_empty() {
        let total_bytes: u64 = ff_folders.iter().map(|f| f.bytes).sum();
        let total_files: u64 = ff_folders.iter().map(|f| f.files).sum();
        entries.push(AppSpaceEntry {
            app: "Mozilla Firefox".to_string(),
            category: "browser".to_string(),
            bytes: total_bytes,
            files: total_files,
            folders: ff_folders,
        });
    }

    entries.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.app.cmp(&b.app)));
    entries
}

// ---------------------------------------------------------------------------
// 19. Аудит реестра (только чтение)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RegistryIssue {
    /// Код типа: `broken_app_path`, `missing_shared_dll`, `stale_run`.
    pub kind: String,
    pub location: String,
    pub target: String,
    pub detail: String,
}

/// Локализованная подпись типа находки аудита реестра.
pub fn registry_issue_kind_label(kind: &str) -> String {
    match kind {
        "broken_app_path" => crate::i18n::tr("Битый путь App Paths"),
        "missing_shared_dll" => crate::i18n::tr("Отсутствующий файл в SharedDLLs"),
        "stale_run" => crate::i18n::tr("Устаревшая запись автозагрузки"),
        other => other.to_string(),
    }
}

/// Проверяет, содержит ли строка пути аргументы командной строки после расширения файла.
fn has_command_line_args(path: &str) -> bool {
    const EXTS: &[&str] = &[
        ".exe", ".dll", ".com", ".bat", ".cmd", ".msi", ".sys", ".ocx", ".cpl", ".scr", ".ps1",
        ".vbs", ".js",
    ];
    let lower = path.to_lowercase();
    for ext in EXTS {
        if let Some(pos) = lower.rfind(ext) {
            let after = &path[pos + ext.len()..];
            if !after.trim().is_empty()
                && after
                    .chars()
                    .next()
                    .map(|c| c.is_whitespace())
                    .unwrap_or(false)
            {
                return true;
            }
        }
    }
    false
}

/// Проверяет, выглядит ли путь как отсутствующий абсолютный путь на диске.
/// Относительные команды, командные строки с аргументами, URL и нераскрытые
/// `%ПЕРЕМЕННЫЕ%` пропускаются.
pub fn path_looks_missing(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut plain = trimmed.to_string();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            if !rest[end + 1..].trim().is_empty() {
                return false;
            }
            plain = rest[..end].to_string();
        } else {
            plain = rest.trim_end_matches('"').to_string();
        }
    }
    if has_command_line_args(&plain) {
        return false;
    }
    let expanded = extras::expand_env_vars(&plain);
    let path = expanded.trim().trim_matches('"');
    if path.is_empty() || !is_drive_path(path) || path.contains('%') {
        return false;
    }
    let lower = path.to_lowercase();
    if lower.contains("steam://") || lower.contains("://") {
        return false;
    }
    !Path::new(path).exists()
}

const AUDIT_CAP_PER_KIND: usize = 60;

const APP_PATHS_ROOTS: &[&str] = &[
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
    r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\App Paths",
    r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
];

const SHARED_DLLS_ROOTS: &[&str] = &[
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs",
    r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\SharedDLLs",
];

const RUN_AUDIT_ROOTS: &[&str] = &[
    r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
    r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
    r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Run",
    r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\RunOnce",
];

fn audit_broken_app_paths(issues: &mut Vec<RegistryIssue>) {
    let mut count = 0usize;
    for root_path in APP_PATHS_ROOTS {
        let Ok((hive, subkey)) = leftovers::parse_reg_path(root_path) else {
            continue;
        };
        let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ) else {
            continue;
        };
        for name in root.enum_keys().filter_map(|k| k.ok()) {
            if count >= AUDIT_CAP_PER_KIND {
                return;
            }
            let Ok(key) = root.open_subkey_with_flags(&name, KEY_READ) else {
                continue;
            };
            let Some(value) = read_reg_string(&key, "") else {
                continue;
            };
            let trimmed = value.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (program, _) = apps::split_command_line(trimmed);
            if path_looks_missing(&program) {
                issues.push(RegistryIssue {
                    kind: "broken_app_path".to_string(),
                    location: format!("{root_path}\\{name}"),
                    target: trimmed.to_string(),
                    detail: program.to_string(),
                });
                count += 1;
            }
        }
    }
}

fn audit_missing_shared_dlls(issues: &mut Vec<RegistryIssue>) {
    let mut count = 0usize;
    for root_path in SHARED_DLLS_ROOTS {
        let Ok((hive, subkey)) = leftovers::parse_reg_path(root_path) else {
            continue;
        };
        let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ) else {
            continue;
        };
        for (name, _) in key.enum_values().filter_map(|v| v.ok()) {
            if count >= AUDIT_CAP_PER_KIND {
                return;
            }
            if path_looks_missing(&name) {
                issues.push(RegistryIssue {
                    kind: "missing_shared_dll".to_string(),
                    location: root_path.to_string(),
                    target: name.clone(),
                    detail: String::new(),
                });
                count += 1;
            }
        }
    }
}

fn audit_stale_run_entries(issues: &mut Vec<RegistryIssue>) {
    let mut count = 0usize;
    for root_path in RUN_AUDIT_ROOTS {
        let Ok((hive, subkey)) = leftovers::parse_reg_path(root_path) else {
            continue;
        };
        let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ) else {
            continue;
        };
        for name in key.enum_keys().filter_map(|k| k.ok()) {
            if count >= AUDIT_CAP_PER_KIND {
                return;
            }
            let Some(cmd) = read_reg_string(&key, &name) else {
                continue;
            };
            let cmd = cmd.trim();
            if cmd.is_empty() {
                continue;
            }
            let expanded_cmd = extras::expand_env_vars(cmd);
            let (program_raw, _) = apps::split_command_line(&expanded_cmd);
            let program = program_raw.trim().trim_matches('"');
            if program.is_empty() {
                continue;
            }
            let lower = program.to_lowercase();
            let base = Path::new(&lower)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| lower.clone());
            const SKIP: &[&str] = &[
                "msiexec",
                "msiexec.exe",
                "rundll32",
                "rundll32.exe",
                "cmd",
                "cmd.exe",
                "powershell",
                "powershell.exe",
                "pwsh",
                "pwsh.exe",
                "wscript",
                "wscript.exe",
                "cscript",
                "cscript.exe",
                "mshta",
                "mshta.exe",
                "regsvr32",
                "regsvr32.exe",
                "explorer",
                "explorer.exe",
            ];
            if SKIP.contains(&base.as_str()) {
                continue;
            }
            if lower == "c:\\program" || lower == "c:\\program files" {
                continue;
            }
            if lower.contains("\\windows\\") {
                continue;
            }
            if path_looks_missing(program) {
                issues.push(RegistryIssue {
                    kind: "stale_run".to_string(),
                    location: root_path.to_string(),
                    target: format!("{name}: {cmd}"),
                    detail: program.to_string(),
                });
                count += 1;
            }
        }
    }
}

/// Выполняет только чтение: ищет битые App Paths, отсутствующие файлы в SharedDLLs
/// и устаревшие записи Run/RunOnce. Ничего не удаляет и не меняет.
pub fn audit_registry_issues() -> Vec<RegistryIssue> {
    let mut issues = Vec::new();
    audit_broken_app_paths(&mut issues);
    audit_missing_shared_dlls(&mut issues);
    audit_stale_run_entries(&mut issues);
    issues
}

// ---------------------------------------------------------------------------
// 17. Локальный HTML-отчёт диагностики
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct DiagnosticsBundle {
    pub generated_unix: u64,
    pub is_admin: bool,
    pub system: extras::SystemInfo,
    pub perf: PerfSample,
    pub drives: Vec<DriveInfo>,
    pub smart: Result<Vec<SmartDisk>, String>,
    pub winre: WinReInfo,
    pub network: NetworkInfo,
    pub blockers: Vec<RunningBlocker>,
    pub dev_env: Vec<DevEnvVar>,
    pub context_menu: Vec<ContextMenuEntry>,
    pub registry_issues: Vec<RegistryIssue>,
}

#[derive(Debug, Clone)]
pub struct DiagnosticsSummary {
    pub path: PathBuf,
    pub drives: usize,
    pub smart_disks: usize,
    pub blockers: usize,
    pub dev_vars: usize,
    pub context_entries: usize,
    pub registry_issues: usize,
}

fn opt_num(value: Option<i64>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn html_muted(text: &str) -> String {
    format!("<p class=\"muted\">{}</p>", extras::html_escape(text))
}

/// Собирает все данные для локального отчёта диагностики (без сети).
pub fn collect_diagnostics_bundle() -> DiagnosticsBundle {
    DiagnosticsBundle {
        generated_unix: now_unix(),
        is_admin: crate::system::is_admin(),
        system: extras::system_info(),
        perf: perf_sample(),
        drives: list_drives(),
        smart: disk_health(),
        winre: winre_info(),
        network: network_info(),
        blockers: detect_cleaner_blockers(),
        dev_env: audit_dev_environment(),
        context_menu: list_context_menu_entries(),
        registry_issues: audit_registry_issues(),
    }
}

/// Формирует автономный HTML-отчёт (тёмная тема, без скриптов и внешних ресурсов).
pub fn render_diagnostics_html(bundle: &DiagnosticsBundle) -> String {
    let e = extras::html_escape;
    let t = |s: &str| extras::html_escape(&crate::i18n::tr(s));
    let mut html = String::new();
    html.push_str(
        "<!DOCTYPE html>\n<html lang=\"ru\">\n<head>\n<meta charset=\"utf-8\">\n<title>Scrub — ",
    );
    html.push_str(&t("Локальная диагностика"));
    html.push_str("</title>\n<style>\n");
    html.push_str(
        "body{font-family:'Segoe UI',Arial,sans-serif;background:#0d1420;color:#e8eef7;margin:0;padding:32px;}\
         .wrap{max-width:1020px;margin:0 auto;}\
         h1{font-size:26px;margin:0 0 4px;}h2{font-size:17px;margin:28px 0 10px;color:#8ab4ff;}\
         .muted{color:#8a97ab;font-size:13px;}\
         table{width:100%;border-collapse:collapse;background:#161f2e;border-radius:10px;overflow:hidden;margin:8px 0 4px;}\
         th,td{padding:7px 10px;border-bottom:1px solid #243247;text-align:left;font-size:13px;vertical-align:top;}\
         th{background:#1b283b;color:#9fb6d9;font-weight:600;}\
         td.num{text-align:right;white-space:nowrap;}\
         .ok{color:#5fd38d;}.warn{color:#f0b45a;}.bad{color:#ff7b7b;}\
         pre{background:#161f2e;border:1px solid #243247;border-radius:8px;padding:10px;font-size:12px;white-space:pre-wrap;}\
         footer{margin-top:24px;color:#6d7b90;font-size:12px;}\
         </style>\n</head>\n<body><div class=\"wrap\">\n",
    );
    let _ = writeln!(html, "<h1>Scrub — {}</h1>", t("Локальная диагностика"));
    let _ = writeln!(
        html,
        "<div class=\"muted\">{}: {} &nbsp;•&nbsp; {}: {} / {} &nbsp;•&nbsp; {}: {} &nbsp;•&nbsp; Scrub v{}</div>",
        t("Сформирован"),
        e(&extras::format_unix_local_full(bundle.generated_unix)),
        t("Компьютер / пользователь"),
        e(&bundle.system.computer_name),
        e(&bundle.system.user_name),
        t("Права администратора"),
        if bundle.is_admin {
            t("да")
        } else {
            t("нет")
        },
        env!("CARGO_PKG_VERSION")
    );

    // --- Система ---
    let _ = writeln!(html, "<h2>{}</h2>\n<table>", t("Система"));
    let os_text = if bundle.system.version.is_empty() {
        bundle.system.os_name.clone()
    } else {
        format!("{} ({})", bundle.system.os_name, bundle.system.version)
    };
    let ram_text = if bundle.perf.ram_total_bytes > 0 {
        format!(
            "{:.1} / {:.1} GB ({}%)",
            bundle.perf.ram_used_bytes as f64 / 1_073_741_824.0,
            bundle.perf.ram_total_bytes as f64 / 1_073_741_824.0,
            bundle.perf.ram_pct
        )
    } else if bundle.system.ram_total_mb > 0 {
        format!(
            "{}% / {} MB",
            bundle.system.ram_used_pct, bundle.system.ram_total_mb
        )
    } else {
        "—".to_string()
    };
    for (label, value) in [
        (t("Операционная система"), os_text),
        (
            t("Сборка Windows"),
            if bundle.system.build.is_empty() {
                "—".to_string()
            } else {
                bundle.system.build.clone()
            },
        ),
        (
            t("Процессор (нагрузка)"),
            format!("{:.0}%", bundle.perf.cpu_pct),
        ),
        (t("Оперативная память"), ram_text),
        (t("Время работы"), format_uptime(bundle.perf.uptime_secs)),
    ] {
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td>{}</td></tr>",
            e(&label),
            e(&value)
        );
    }
    html.push_str("</table>\n");

    // --- Накопители ---
    let _ = writeln!(html, "<h2>{}</h2>", t("Накопители"));
    if bundle.drives.is_empty() {
        html.push_str(&html_muted(&crate::i18n::tr(
            "Логические диски не найдены.",
        )));
    } else {
        let _ = writeln!(
            html,
            "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            t("Диск"),
            t("Тип"),
            t("Метка"),
            t("Файловая система"),
            t("Всего"),
            t("Свободно"),
            t("Занято"),
            t("Использовано")
        );
        for d in &bundle.drives {
            let pct = if d.total_bytes > 0 {
                (d.used_bytes as u128 * 100 / d.total_bytes as u128).min(100)
            } else {
                0
            };
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num ok\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}%</td></tr>",
                e(&d.letter),
                e(&drive_type_label(&d.drive_type)),
                e(&d.label),
                e(&d.filesystem),
                e(&crate::cleaner::format_bytes(d.total_bytes)),
                e(&crate::cleaner::format_bytes(d.free_bytes)),
                e(&crate::cleaner::format_bytes(d.used_bytes)),
                pct
            );
        }
        html.push_str("</tbody></table>\n");
    }

    // --- S.M.A.R.T. ---
    let _ = writeln!(html, "<h2>{}</h2>", t("Здоровье дисков (S.M.A.R.T.)"));
    match &bundle.smart {
        Ok(disks) if disks.is_empty() => {
            html.push_str(&html_muted(&crate::i18n::tr(
                "Накопители не найдены или S.M.A.R.T. недоступен.",
            )));
        }
        Ok(disks) => {
            let _ = writeln!(
                html,
                "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
                t("Модель"),
                t("Носитель"),
                t("Здоровье"),
                t("Размер"),
                t("Износ"),
                t("Температура"),
                t("Часы работы"),
                t("Ошибки чтения"),
                t("Ошибки записи")
            );
            for disk in disks {
                let _ = writeln!(
                    html,
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                    e(&disk.name),
                    e(&disk.media),
                    e(&disk.health),
                    e(&crate::cleaner::format_bytes(disk.size_bytes)),
                    e(&opt_num(disk.wear)),
                    e(&opt_num(disk.temperature)),
                    e(&opt_num(disk.power_on_hours)),
                    e(&opt_num(disk.read_errors)),
                    e(&opt_num(disk.write_errors))
                );
            }
            html.push_str("</tbody></table>\n");
        }
        Err(err) => {
            html.push_str(&html_muted(err));
        }
    }

    // --- WinRE ---
    let _ = writeln!(
        html,
        "<h2>{}</h2>",
        t("Среда восстановления Windows (WinRE)")
    );
    let _ = writeln!(html, "<table><tbody>");
    if !bundle.winre.available && !bundle.winre.error.is_empty() {
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td class=\"warn\">{}</td></tr>",
            t("Ошибка"),
            e(&bundle.winre.error)
        );
    } else {
        let state = match bundle.winre.enabled {
            Some(true) => t("Включено"),
            Some(false) => t("Отключено"),
            None => t("неизвестно"),
        };
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td>{}</td></tr>",
            t("Состояние"),
            e(&state)
        );
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td>{}</td></tr>",
            t("Расположение"),
            e(if bundle.winre.location.is_empty() {
                "—"
            } else {
                &bundle.winre.location
            })
        );
        if !bundle.winre.error.is_empty() {
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td class=\"warn\">{}</td></tr>",
                t("Ошибка"),
                e(&bundle.winre.error)
            );
        }
    }
    html.push_str("</tbody></table>\n");
    if !bundle.winre.raw.is_empty() {
        let _ = writeln!(html, "<pre>{}</pre>", e(&bundle.winre.raw));
    }

    // --- Сеть ---
    let _ = writeln!(html, "<h2>{}</h2>\n<table><tbody>", t("Сеть и кэши"));
    let dns_text = bundle
        .network
        .dns_count
        .map(|n| n.to_string())
        .unwrap_or_else(|| "—".to_string());
    let wifi_text = if bundle.network.wifi_profiles.is_empty() {
        "—".to_string()
    } else {
        bundle.network.wifi_profiles.join(", ")
    };
    let _ = writeln!(
        html,
        "<tr><td>{}</td><td>{}</td></tr>",
        t("DNS-кэш (записей)"),
        e(&dns_text)
    );
    let _ = writeln!(
        html,
        "<tr><td>{}</td><td>{}</td></tr>",
        t("ARP-кэш (записей)"),
        bundle.network.arp_count
    );
    let _ = writeln!(
        html,
        "<tr><td>{}</td><td>{}</td></tr>",
        t("Wi-Fi профили"),
        e(&wifi_text)
    );
    if !bundle.network.error.is_empty() {
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td class=\"warn\">{}</td></tr>",
            t("Ошибка"),
            e(&bundle.network.error)
        );
    }
    html.push_str("</tbody></table>\n");

    // --- Блокеры ---
    let _ = writeln!(
        html,
        "<h2>{}</h2>",
        t("Программы, которые могут мешать очистке")
    );
    if bundle.blockers.is_empty() {
        html.push_str(&html_muted(&crate::i18n::tr(
            "Запущенных браузеров и известных программ-блокеров не найдено.",
        )));
    } else {
        let _ = writeln!(
            html,
            "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            t("Программа"),
            t("Процесс"),
            t("PID")
        );
        for b in &bundle.blockers {
            let pids = b
                .pids
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                e(&b.label),
                e(&b.process),
                e(&pids)
            );
        }
        html.push_str("</tbody></table>\n");
    }

    // --- Среда разработки ---
    let _ = writeln!(html, "<h2>{}</h2>", t("Среда разработки"));
    if bundle.dev_env.is_empty() {
        html.push_str(&html_muted(&crate::i18n::tr(
            "Переменные окружения разработки не найдены.",
        )));
    } else {
        let _ = writeln!(
            html,
            "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            t("Область"),
            t("Переменная"),
            t("Статус"),
            t("Значение"),
            t("Раскрытое значение")
        );
        for v in &bundle.dev_env {
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                e(&dev_env_scope_label(&v.scope)),
                e(&v.name),
                e(&dev_env_status_label(v.status)),
                e(&v.raw),
                e(&v.expanded)
            );
        }
        html.push_str("</tbody></table>\n");
    }

    // --- Контекстное меню ---
    let _ = writeln!(html, "<h2>{}</h2>", t("Контекстное меню"));
    if bundle.context_menu.is_empty() {
        html.push_str(&html_muted(&crate::i18n::tr(
            "Команды контекстного меню не найдены.",
        )));
    } else {
        let _ = writeln!(
            html,
            "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            t("Область"),
            t("Команда"),
            t("Глагол"),
            t("Команда запуска"),
            t("Состояние")
        );
        for c in &bundle.context_menu {
            let state = if let Some(reason) = &c.protection {
                format!("{}: {reason}", crate::i18n::tr("защищена"))
            } else if c.disabled {
                crate::i18n::tr("отключена")
            } else {
                crate::i18n::tr("активна")
            };
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                e(&c.scope),
                e(&c.title),
                e(&c.verb),
                e(&c.command),
                e(&state)
            );
        }
        html.push_str("</tbody></table>\n");
    }

    // --- Аудит реестра ---
    let _ = writeln!(html, "<h2>{}</h2>", t("Аудит реестра"));
    if bundle.registry_issues.is_empty() {
        html.push_str(&html_muted(&crate::i18n::tr("Проблем не найдено.")));
    } else {
        let _ = writeln!(
            html,
            "<table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead><tbody>",
            t("Тип"),
            t("Расположение"),
            t("Цель"),
            t("Подробности")
        );
        for issue in &bundle.registry_issues {
            let _ = writeln!(
                html,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                e(&registry_issue_kind_label(&issue.kind)),
                e(&issue.location),
                e(&issue.target),
                e(&issue.detail)
            );
        }
        html.push_str("</tbody></table>\n");
    }

    let _ = writeln!(
        html,
        "<footer>{} • {}</footer>\n</div></body></html>",
        t("Отчёт сформирован локально, без передачи данных в сеть."),
        t("Файлы удаляются только в Корзину Windows и только после подтверждения.")
    );
    html
}

/// Собирает данные и сохраняет HTML-отчёт в `<data_dir>/reports/diagnostics_<время>.html`.
/// Может занять несколько секунд — вызывать из фонового потока.
pub fn generate_diagnostics_report() -> Result<(PathBuf, DiagnosticsSummary), String> {
    let bundle = collect_diagnostics_bundle();
    let html = render_diagnostics_html(&bundle);
    let reports_dir = leftovers::data_dir().join("reports");
    fs::create_dir_all(&reports_dir)
        .map_err(|e| crate::trf!("Не удалось создать папку отчётов: {e}"))?;
    let path = reports_dir.join(format!(
        "diagnostics_{}.html",
        extras::timestamp_compact(now_unix())
    ));
    fs::write(&path, html.as_bytes())
        .map_err(|e| crate::trf!("Не удалось сохранить отчёт '{}': {e}", path.display()))?;
    let summary = DiagnosticsSummary {
        path: path.clone(),
        drives: bundle.drives.len(),
        smart_disks: bundle.smart.as_ref().map(|d| d.len()).unwrap_or(0),
        blockers: bundle.blockers.len(),
        dev_vars: bundle.dev_env.len(),
        context_entries: bundle.context_menu.len(),
        registry_issues: bundle.registry_issues.len(),
    };
    Ok((path, summary))
}

// ---------------------------------------------------------------------------
// 20. Перезапуск с правами администратора (ShellExecuteW «runas»)
// ---------------------------------------------------------------------------

/// Запускает новую копию Scrub с запросом UAC (`runas`). Используется только
/// в «Параметрах», если программа почему-то запущена без прав администратора.
#[cfg(windows)]
pub fn relaunch_elevated() -> Result<(), String> {
    use win::ShellExecuteW;
    let exe =
        env::current_exe().map_err(|e| crate::trf!("Не удалось определить путь к Scrub: {e}"))?;
    let verb = to_wide_nul("runas");
    let file = to_wide_nul(&exe.to_string_lossy());
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if result > 32 {
        Ok(())
    } else {
        Err(crate::trf!(
            "Не удалось запросить права администратора (код {}). Возможно, запуск отменён в окне UAC.",
            result
        ))
    }
}

#[cfg(not(windows))]
pub fn relaunch_elevated() -> Result<(), String> {
    Err(
        crate::i18n::tr("Перезапуск с правами администратора поддерживается только в Windows.")
            .to_string(),
    )
}

// ---------------------------------------------------------------------------
// Тесты
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_app() -> InstalledApp {
        InstalledApp {
            display_name: "Sample App".to_string(),
            display_version: "1.0".to_string(),
            publisher: "Sample".to_string(),
            install_location: String::new(),
            uninstall_string: String::new(),
            registry_key: r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Sample"
                .to_string(),
            is_system_component: false,
            estimated_size_kb: 0,
            install_date: String::new(),
            installer_kind: "other".to_string(),
            orphan_reason: String::new(),
            quiet_uninstall_string: String::new(),
            architecture: "unknown".to_string(),
            has_startup: false,
        }
    }

    #[test]
    fn app_notes_and_ratings_roundtrip() {
        let notes_path = unique_temp_path("notes");
        let ratings_path = unique_temp_path("ratings");
        let mut notes = HashMap::new();
        notes.insert(
            "hklm\\app".to_string(),
            "Не удалять — нужна для работы".to_string(),
        );
        notes.insert("empty".to_string(), "   ".to_string());
        save_json_file(&notes_path, &notes).unwrap();
        let loaded = load_app_notes_from(&notes_path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded.get("hklm\\app").map(String::as_str),
            Some("Не удалять — нужна для работы")
        );

        let mut ratings = HashMap::new();
        ratings.insert("hklm\\app".to_string(), 5u8);
        ratings.insert("bad".to_string(), 9u8);
        save_json_file(&ratings_path, &ratings).unwrap();
        let loaded = load_app_ratings_from(&ratings_path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get("hklm\\app"), Some(&5));

        let _ = fs::remove_file(&notes_path);
        let _ = fs::remove_file(&ratings_path);
    }

    #[test]
    fn app_key_uses_registry_key_or_name_fallback() {
        let app = sample_app();
        assert_eq!(
            app_key(&app),
            r"hkcu\software\microsoft\windows\currentversion\uninstall\sample"
        );
        let mut app2 = sample_app();
        app2.registry_key.clear();
        app2.display_name = " Sample App ".to_string();
        app2.publisher = "Sample".to_string();
        assert_eq!(app_key(&app2), "sample app|sample");
    }

    #[test]
    fn context_menu_protection_and_allowed_keys() {
        assert!(is_allowed_context_key(
            r"HKCU\Software\Classes\*\shell\OpenWithApp"
        ));
        assert!(is_allowed_context_key(
            r"HKLM\SOFTWARE\Classes\Directory\Background\shell\MyVerb"
        ));
        assert!(!is_allowed_context_key(
            r"HKCU\Software\Classes\*\shell\OpenWithApp\command"
        ));
        assert!(!is_allowed_context_key(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run\App"
        ));
        assert!(!is_allowed_context_key(r"HKCU\Software\Classes\*\shell"));

        assert!(
            context_entry_protection(
                "Open in Windows Terminal",
                "WindowsTerminal",
                r"C:\Windows\System32\wt.exe"
            )
            .is_some()
        );
        assert!(context_entry_protection("Restore previous versions", "Restore", "").is_some());
        assert!(
            context_entry_protection(
                "Open with Notepad++",
                "Notepad++",
                r#""C:\Program Files\Notepad++\notepad++.exe" "%1""#
            )
            .is_none()
        );
    }

    #[test]
    fn dev_env_classification_works() {
        let (expanded, status) = classify_dev_env_value("CC", "clang");
        assert_eq!(expanded, "clang");
        assert_eq!(status, DevEnvStatus::Command);

        let (_, status) = classify_dev_env_value("JAVA_HOME", "   ");
        assert_eq!(status, DevEnvStatus::Empty);

        let missing = r"C:\__scrub_missing_dev_env_12345__";
        let (_, status) = classify_dev_env_value("JAVA_HOME", missing);
        assert_eq!(status, DevEnvStatus::MissingPath);

        let temp_dir = env::temp_dir();
        let (_, status) = classify_dev_env_value("CARGO_HOME", &temp_dir.to_string_lossy());
        assert_eq!(status, DevEnvStatus::Ok);

        let list = format!("{};{}", temp_dir.to_string_lossy(), missing);
        let (_, status) = classify_dev_env_value("CMAKE_PREFIX_PATH", &list);
        assert_eq!(status, DevEnvStatus::Partial);

        let (_, status) = classify_dev_env_value("CMAKE_PREFIX_PATH", missing);
        assert_eq!(status, DevEnvStatus::MissingPath);
    }

    #[test]
    fn network_parsers_count_entries_and_profiles() {
        let arp = "Interface: 192.168.1.2 --- 0x4\n  Internet Address      Physical Address      Type\n  192.168.1.1           aa-bb-cc-dd-ee-ff     dynamic\n  192.168.1.255         ff-ff-ff-ff-ff-ff     static\n  224.0.0.22            01-00-5e-00-00-16     static\n";
        assert_eq!(count_arp_entries(arp), 3);
        assert_eq!(count_arp_entries("No ARP Entries Found"), 0);

        let wifi_en = "Profiles on interface Wi-Fi:\n\nGroup policy profiles (read only)\n---------------------------------\n    <None>\n\nUser profiles\n--------------\n    All User Profile     : HomeWiFi\n    All User Profile     : Office 5G\n";
        assert_eq!(parse_wifi_profiles(wifi_en), vec!["HomeWiFi", "Office 5G"]);

        let wifi_ru = "Профили на интерфейсе \"Беспроводная сеть\":\n\nПрофили групповой политики (только чтение)\n---------------------------------\n    <Нет>\n\nПрофили пользователей\n--------------\n    Все профили пользователей     : Домашняя сеть\n";
        assert_eq!(parse_wifi_profiles(wifi_ru), vec!["Домашняя сеть"]);
    }

    #[test]
    fn perf_cpu_delta_and_uptime_formatting() {
        assert_eq!(cpu_percent_from_deltas(50, 80, 20), 50.0);
        assert_eq!(cpu_percent_from_deltas(0, 0, 0), 0.0);
        assert_eq!(cpu_percent_from_deltas(90, 90, 10), 10.0);
        assert_eq!(cpu_percent_from_deltas(200, 100, 0), 0.0);
        assert!(format_uptime(0).contains('0'));
        assert!(format_uptime(90060).contains('1'));
    }

    #[test]
    fn drive_strings_and_types_parse() {
        let wide: Vec<u16> = "C:\\\0D:\\\0\0".encode_utf16().collect();
        assert_eq!(parse_multi_sz(&wide), vec!["C:\\", "D:\\"]);
        assert_eq!(drive_type_code(3), "fixed");
        assert_eq!(drive_type_code(2), "removable");
        assert_eq!(drive_type_code(4), "network");
        assert_eq!(drive_type_code(99), "unknown");
        assert_eq!(parse_multi_sz(&[0, 0]), Vec::<String>::new());
    }

    #[test]
    fn smart_json_parses_array_and_single_object() {
        let json = r#"[{"name":"Samsung SSD","media":"SSD","health":"Healthy","operational":"OK","size_bytes":512110190592,"wear":3,"temperature":34,"read_errors":0,"write_errors":null,"power_on_hours":1200}]"#;
        let disks = parse_smart_json(json).unwrap();
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].name, "Samsung SSD");
        assert_eq!(disks[0].wear, Some(3));
        assert_eq!(disks[0].write_errors, None);
        assert_eq!(disks[0].size_bytes, 512110190592);

        let single = r#"{"name":"HDD","media":"HDD","health":"Warning","operational":"OK","size_bytes":1000,"wear":null}"#;
        let disks = parse_smart_json(single).unwrap();
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].name, "HDD");
        assert!(parse_smart_json("").unwrap().is_empty());
        assert!(parse_smart_json("[]").unwrap().is_empty());
    }

    #[test]
    fn winre_output_parses_english_and_russian() {
        let en = "Windows Recovery Environment (Windows RE) and system reset configuration\n    Windows RE status: Enabled\n    Windows RE location: \\\\?\\GLOBALROOT\\device\\harddisk0\\partition4\\Recovery\\WindowsRE\n    Recovery image location: \n";
        let info = parse_winre_output(en);
        assert!(info.available);
        assert_eq!(info.enabled, Some(true));
        assert!(info.location.contains("Recovery\\WindowsRE"));

        let ru = "Сведения о конфигурации среды восстановления Windows (Windows RE) и сбросе системы\n    Состояние среды восстановления Windows: Отключено\n    Расположение среды восстановления Windows: \\\\?\\GLOBALROOT\\device\\harddisk0\\partition5\\Recovery\\WindowsRE\n";
        let info = parse_winre_output(ru);
        assert_eq!(info.enabled, Some(false));
        assert!(info.location.contains("partition5"));

        let off_en = "    Windows RE status: Disabled\n";
        assert_eq!(parse_winre_output(off_en).enabled, Some(false));
        assert!(!parse_winre_output("").available);
    }

    #[test]
    fn dir_size_sums_files_only() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = env::temp_dir().join(format!("scrub_test_dirs_{}_{stamp}", std::process::id()));
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::write(root.join("sub").join("b.bin"), vec![0u8; 250]).unwrap();
        let (bytes, files) = dir_size(&root);
        assert_eq!(bytes, 350);
        assert_eq!(files, 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_path_detection_skips_commands_and_unresolved_vars() {
        assert!(path_looks_missing(
            r"C:\__scrub_missing_path_12345__\app.exe"
        ));
        assert!(!path_looks_missing(""));
        assert!(!path_looks_missing("notepad.exe"));
        assert!(!path_looks_missing(r"C:\Program Files\App\app.exe --arg"));
        assert!(!path_looks_missing("%SCRUB_UNKNOWN_VAR_12345%\\app.exe"));
        assert!(!path_looks_missing("steam://run/123"));
        let existing = env::temp_dir();
        assert!(!path_looks_missing(&existing.to_string_lossy()));
    }

    #[test]
    fn diagnostics_html_escapes_dynamic_data() {
        let system = extras::SystemInfo {
            os_name: "<script>alert(1)</script>".to_string(),
            computer_name: "<b>PC</b>".to_string(),
            ..Default::default()
        };
        let bundle = DiagnosticsBundle {
            generated_unix: 1_700_000_000,
            is_admin: false,
            system,
            perf: PerfSample::default(),
            drives: vec![DriveInfo {
                letter: "C:".to_string(),
                root: "C:\\".to_string(),
                drive_type: "fixed".to_string(),
                label: "<img src=x onerror=alert(1)>".to_string(),
                filesystem: "NTFS".to_string(),
                total_bytes: 1000,
                free_bytes: 400,
                used_bytes: 600,
            }],
            smart: Ok(Vec::new()),
            winre: WinReInfo {
                available: true,
                enabled: Some(true),
                location: "<b>loc</b>".to_string(),
                ..Default::default()
            },
            network: NetworkInfo {
                dns_count: Some(2),
                arp_count: 3,
                wifi_profiles: vec!["<i>wifi</i>".to_string()],
                error: String::new(),
            },
            blockers: vec![RunningBlocker {
                process: "chrome.exe".to_string(),
                label: "Google Chrome".to_string(),
                pids: vec![1234],
            }],
            dev_env: vec![DevEnvVar {
                name: "JAVA_HOME".to_string(),
                scope: "user".to_string(),
                raw: "<x>".to_string(),
                expanded: "<x>".to_string(),
                status: DevEnvStatus::MissingPath,
            }],
            context_menu: vec![ContextMenuEntry {
                key_path: r"HKCU\Software\Classes\*\shell\X".to_string(),
                scope: r"HKCU\Software\Classes\*\shell".to_string(),
                verb: "X".to_string(),
                title: "<b>Title</b>".to_string(),
                command: "<script>cmd</script>".to_string(),
                disabled: false,
                protection: None,
            }],
            registry_issues: vec![RegistryIssue {
                kind: "stale_run".to_string(),
                location: r"HKCU\...\Run".to_string(),
                target: "Old: <bad>".to_string(),
                detail: r"C:\missing.exe".to_string(),
            }],
        };
        let html = render_diagnostics_html(&bundle);
        assert!(html.contains("Scrub"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<img src=x"));
        assert!(html.contains("&lt;b&gt;loc&lt;/b&gt;"));
        assert!(html.contains("chrome.exe"));
        assert!(html.contains("diagnostics") || html.contains("S.M.A.R.T."));
    }
}
