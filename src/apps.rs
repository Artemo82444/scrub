use serde::Serialize;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::{Child, Command};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::{HKEY, RegKey};

/// Одна найденная программа из реестра Windows (`Uninstall`).
#[derive(Debug, Clone, Serialize)]
pub struct InstalledApp {
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub install_location: String,
    pub uninstall_string: String,
    /// Полный путь к ветке реестра (пригодится позже в `leftovers.rs`).
    pub registry_key: String,
    /// Отметка, является ли запись скрытым системным компонентом (`SystemComponent == 1`).
    pub is_system_component: bool,
    /// Ориентировочный размер программы в КБ (реестровое значение `EstimatedSize`).
    pub estimated_size_kb: u64,
    /// Дата установки `ГГГГ-ММ-ДД` (из реестрового `InstallDate`, если указана).
    pub install_date: String,
    /// Тип установщика (канонический код: `msi`, `inno`, `nsis`, `installshield`,
    /// `squirrel`, `store`, `steam`, `other`).
    pub installer_kind: String,
    /// Признак «брошенной» записи: пустая строка или код причины
    /// (`install_dir_missing`, `uninstaller_missing`).
    pub orphan_reason: String,
    /// Команда тихого удаления (`QuietUninstallString`), если указана в реестре.
    pub quiet_uninstall_string: String,
    /// Архитектура программы: `x64`, `x86` или `unknown` (идея из BCUninstaller).
    pub architecture: String,
    /// Есть ли у программы запись автозагрузки (Run/RunOnce или папка Startup).
    pub has_startup: bool,
}

/// Четыре стандартных места в реестре Windows, где хранятся установленные программы
/// (та же схема, что в `RegistryFactory.cs` из BCUninstaller).
struct UninstallSource {
    hive: HKEY,
    hive_name: &'static str,
    subkey_path: &'static str,
}

const UNINSTALL_SOURCES: &[UninstallSource] = &[
    UninstallSource {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey_path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    },
    UninstallSource {
        hive: HKEY_LOCAL_MACHINE,
        hive_name: "HKLM",
        subkey_path: r"SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    },
    UninstallSource {
        hive: HKEY_CURRENT_USER,
        hive_name: "HKCU",
        subkey_path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    },
    UninstallSource {
        hive: HKEY_CURRENT_USER,
        hive_name: "HKCU",
        subkey_path: r"SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    },
];

/// Экранирует поле для CSV (запятые, кавычки, переводы строк).
fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Расширенные столбцы CSV: метаданные, тип установщика, признак «брошенной» записи,
/// архитектура, команда тихого удаления и признак автозагрузки.
const APPS_CSV_HEADER: &str = "\u{feff}DisplayName,DisplayVersion,Publisher,InstallLocation,UninstallString,RegistryKey,IsSystemComponent,EstimatedSizeKB,InstallDate,InstallerKind,OrphanReason,Architecture,QuietUninstallString,HasStartup\n";

/// Экспортирует список установленных программ в `apps.csv` (UTF-8 с BOM для Excel).
pub fn export_apps_csv(apps: &[InstalledApp], path: &Path) -> Result<usize, String> {
    let mut out = String::from(APPS_CSV_HEADER);
    for app in apps {
        writeln!(
            &mut out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            csv_escape(&app.display_name),
            csv_escape(&app.display_version),
            csv_escape(&app.publisher),
            csv_escape(&app.install_location),
            csv_escape(&app.uninstall_string),
            csv_escape(&app.registry_key),
            if app.is_system_component { 1 } else { 0 },
            app.estimated_size_kb,
            csv_escape(&app.install_date),
            csv_escape(&app.installer_kind),
            csv_escape(&app.orphan_reason),
            csv_escape(&app.architecture),
            csv_escape(&app.quiet_uninstall_string),
            if app.has_startup { 1 } else { 0 }
        )
        .map_err(|e| crate::trf!("Ошибка формирования CSV: {e}"))?;
    }
    fs::write(path, out.as_bytes())
        .map_err(|e| crate::trf!("Не удалось записать '{}': {e}", path.display()))?;
    Ok(apps.len())
}

/// Экспортирует список установленных программ в JSON (`apps.json`).
pub fn export_apps_json(apps: &[InstalledApp], path: &Path) -> Result<usize, String> {
    let json = serde_json::to_string_pretty(apps).map_err(|e| crate::trf!("Ошибка JSON: {e}"))?;
    fs::write(path, json.as_bytes())
        .map_err(|e| crate::trf!("Не удалось записать '{}': {e}", path.display()))?;
    Ok(apps.len())
}

/// Приводит `InstallDate` из реестра (`ГГГГММДД`) к виду `ГГГГ-ММ-ДД`.
pub fn format_install_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 8
        && trimmed.chars().all(|c| c.is_ascii_digit())
        && let (Ok(y), Ok(m), Ok(d)) = (
            trimmed[0..4].parse::<u32>(),
            trimmed[4..6].parse::<u32>(),
            trimmed[6..8].parse::<u32>(),
        )
        && (1..=12).contains(&m)
        && (1..=31).contains(&d)
    {
        return format!("{y:04}-{m:02}-{d:02}");
    }
    trimmed.to_string()
}

/// Определяет тип установщика по команде удаления, пути установки и ветке реестра.
/// Возвращает канонический код (`msi`, `inno`, `nsis`, `installshield`,
/// `squirrel`, `store`, `steam`, `other`).
pub fn detect_installer_kind(
    uninstall_string: &str,
    registry_key: &str,
    install_location: &str,
) -> &'static str {
    let uninstall = uninstall_string.to_lowercase();
    let location = install_location.to_lowercase();
    let reg = registry_key.to_lowercase();

    if uninstall.contains("msiexec") || reg.contains("\\windows\\installer") {
        return "msi";
    }
    if location.contains("steamapps")
        || uninstall.contains("steamapps")
        || uninstall.contains("steam://")
    {
        return "steam";
    }
    if uninstall.contains("windowstore")
        || uninstall.contains("ms-windows-store")
        || reg.contains("windowsstore")
        || uninstall.contains("\\appx")
    {
        return "store";
    }
    if uninstall.contains("unins000")
        || uninstall.contains("inno setup")
        || uninstall.contains("innosetup")
    {
        return "inno";
    }
    if uninstall.contains("installshield")
        || location.contains("installshield installation information")
        || reg.contains("installshield")
    {
        return "installshield";
    }
    if uninstall.contains("squirrel")
        || location.contains("\\app-")
        || uninstall.contains("update.exe")
    {
        return "squirrel";
    }
    if uninstall.contains("nsis") || uninstall.contains("uninstall.exe") || reg.contains("nsis") {
        return "nsis";
    }
    "other"
}

/// Человекочитаемое название типа установщика для текущего языка.
pub fn installer_kind_label(kind: &str) -> String {
    match kind {
        "msi" => "MSI".to_string(),
        "inno" => "Inno Setup".to_string(),
        "nsis" => "NSIS".to_string(),
        "installshield" => "InstallShield".to_string(),
        "squirrel" => "Squirrel".to_string(),
        "store" => crate::i18n::tr("Магазин Microsoft"),
        "steam" => "Steam".to_string(),
        _ => crate::i18n::tr("Другое"),
    }
}

/// Читает архитектуру PE-файла (машинное слово в заголовке): `x64` или `x86`.
/// Возвращает `None`, если файл недоступен или это не PE.
fn pe_header_architecture(path: &Path) -> Option<&'static str> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos).ok()?;
    if &dos[0..2] != b"MZ" {
        return None;
    }
    let pe_offset = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as u64;
    file.seek(SeekFrom::Start(pe_offset)).ok()?;
    let mut header = [0u8; 6];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"PE\0\0" {
        return None;
    }
    let machine = u16::from_le_bytes([header[4], header[5]]);
    match machine {
        0x8664 => Some("x64"),
        0x014c => Some("x86"),
        _ => None,
    }
}

/// Определяет архитектуру программы (`x64`, `x86` или `unknown`) по ветке реестра,
/// пути установки, команде удаления и PE-заголовку деинсталлятора.
pub fn detect_architecture(
    registry_key: &str,
    install_location: &str,
    uninstall_string: &str,
) -> &'static str {
    let reg = registry_key.to_lowercase();
    let location = install_location.to_lowercase();
    let uninstall = uninstall_string.to_lowercase();

    if reg.contains("\\wow6432node\\")
        || location.contains("(x86)")
        || uninstall.contains("(x86)")
        || location.contains("\\syswow64\\")
        || uninstall.contains("\\syswow64\\")
    {
        return "x86";
    }

    // Если деинсталлятор — обычный exe, его PE-заголовок точнее любых эвристик.
    let cmd = uninstall_string.trim();
    if !cmd.is_empty() {
        let (program, _) = split_command_line(cmd);
        let prog_lower = program.to_lowercase();
        if is_drive_path(&program)
            && !prog_lower.contains("msiexec")
            && Path::new(&program).is_file()
            && let Some(arch) = pe_header_architecture(Path::new(&program))
        {
            return arch;
        }
    }

    // Нативная ветка HKLM\SOFTWARE\...\Uninstall (без Wow6432Node) — 64-битная.
    if reg.starts_with("hklm\\software\\microsoft\\windows\\currentversion\\uninstall\\") {
        return "x64";
    }
    if location.contains("\\program files\\") || location.starts_with("c:\\program files\\") {
        return "x64";
    }
    "unknown"
}

/// Подпись архитектуры для интерфейса.
pub fn architecture_label(arch: &str) -> String {
    match arch {
        "x64" => "x64".to_string(),
        "x86" => "x86".to_string(),
        _ => crate::i18n::tr("неизвестно"),
    }
}

/// Проверяет, относится ли ветка реестра к списку установленных программ
/// (только такие «брошенные» записи разрешено удалять).
pub fn is_uninstall_registry_key(full_key_path: &str) -> bool {
    let lower = full_key_path.trim().to_lowercase();
    const PREFIXES: &[&str] = &[
        "hklm\\software\\microsoft\\windows\\currentversion\\uninstall\\",
        "hklm\\software\\wow6432node\\microsoft\\windows\\currentversion\\uninstall\\",
        "hkcu\\software\\microsoft\\windows\\currentversion\\uninstall\\",
        "hkcu\\software\\wow6432node\\microsoft\\windows\\currentversion\\uninstall\\",
    ];
    PREFIXES.iter().any(|prefix| {
        lower.starts_with(prefix)
            && lower.len() > prefix.len()
            && !lower[prefix.len()..].contains('\\')
    })
}

/// Удаляет «брошенную» запись из списка установленных программ: только для
/// незащищённых приложений, только ветку Uninstall и только после `.reg`-бэкапа.
pub fn remove_orphan_registry_entry(app: &InstalledApp) -> Result<String, String> {
    if let Some(reason) = protection_reason(app) {
        return Err(crate::trf!("Удаление записи заблокировано: {reason}"));
    }
    if app.orphan_reason.is_empty() {
        return Err(crate::i18n::tr("Запись не помечена как «брошенная».").to_string());
    }
    if !is_uninstall_registry_key(&app.registry_key) {
        return Err(crate::i18n::tr(
            "Нельзя удалить: ветка реестра не относится к списку установленных программ.",
        )
        .to_string());
    }
    if !crate::leftovers::registry_key_exists(&app.registry_key) {
        return Ok(crate::i18n::tr("Запись уже отсутствует в реестре.").to_string());
    }
    let backup = crate::leftovers::backup_registry_key(&app.registry_key)?;
    crate::leftovers::delete_registry_key(&app.registry_key)?;
    Ok(crate::trf!(
        "Запись «{}» удалена из реестра. Бэкап: {}",
        app.display_name,
        backup.display()
    ))
}

/// Проверяет, выглядит ли путь как абсолютный локальный путь диска (`C:\...`).
fn is_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

/// Определяет, является ли запись «брошенной»: папка установки или деинсталлятор
/// отсутствуют на диске. Возвращает код причины или пустую строку.
pub fn detect_orphan_reason(
    install_location: &str,
    uninstall_string: &str,
    is_system_component: bool,
) -> &'static str {
    if is_system_component {
        return "";
    }
    let location = install_location.trim().trim_matches('"');
    if is_drive_path(location) && !Path::new(location).exists() {
        return "install_dir_missing";
    }
    let cmd = uninstall_string.trim();
    if !cmd.is_empty() {
        let (program, _) = split_command_line(cmd);
        let prog_lower = program.to_lowercase();
        let is_special = prog_lower.is_empty()
            || prog_lower == "msiexec"
            || prog_lower.ends_with("\\msiexec.exe")
            || prog_lower == "cmd"
            || prog_lower == "cmd.exe"
            || prog_lower.contains("rundll32")
            || prog_lower.contains("powershell");
        if !is_special
            && is_drive_path(&program)
            && !program.to_lowercase().contains("steam://")
            && !Path::new(&program).exists()
        {
            return "uninstaller_missing";
        }
    }
    ""
}

/// Подпись причины «брошенной» записи для текущего языка.
pub fn orphan_reason_label(code: &str) -> String {
    match code {
        "install_dir_missing" => crate::i18n::tr("папка установки не найдена"),
        "uninstaller_missing" => crate::i18n::tr("деинсталлятор не найден"),
        _ => String::new(),
    }
}

/// Безопасно читает строковое значение из ключа реестра (если его нет — возвращает пустую строку).
fn read_string(key: &RegKey, name: &str) -> String {
    key.get_value::<String, _>(name)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Читает числовое значение реестра, поддерживая и DWORD, и строку `"1"`.
fn read_u32(key: &RegKey, name: &str) -> u32 {
    if let Ok(v) = key.get_value::<u32, _>(name) {
        return v;
    }
    key.get_value::<String, _>(name)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// Собирает список установленных программ из всех веток `Uninstall`.
pub fn list_installed_apps(include_system: bool) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    let mut seen_keys = HashSet::new();
    // Лёгкие подсказки автозагрузки (Run/RunOnce и папки Startup, без планировщика).
    let startup_hints = crate::startup::run_command_hints();

    for source in UNINSTALL_SOURCES {
        let root = RegKey::predef(source.hive);
        // Если ветки нет (например, Wow6432Node в HKCU) — просто идём дальше.
        let Ok(uninstall_root) = root.open_subkey_with_flags(source.subkey_path, KEY_READ) else {
            continue;
        };

        for subkey_name in uninstall_root.enum_keys().filter_map(|k| k.ok()) {
            let full_key_path = format!(
                "{}\\{}\\{}",
                source.hive_name, source.subkey_path, subkey_name
            );

            // Защита от дублей, если один и тот же путь встретится дважды.
            if !seen_keys.insert(full_key_path.to_lowercase()) {
                continue;
            }

            let Ok(entry_key) = uninstall_root.open_subkey_with_flags(&subkey_name, KEY_READ)
            else {
                continue;
            };

            let display_name = read_string(&entry_key, "DisplayName");
            if display_name.is_empty() {
                continue;
            }

            let sys_comp = read_u32(&entry_key, "SystemComponent");
            let is_system_component = sys_comp == 1;
            if is_system_component && !include_system {
                continue;
            }

            // Если основной UninstallString отсутствует, берём QuietUninstallString.
            let quiet_uninstall_string = read_string(&entry_key, "QuietUninstallString");
            let mut uninstall_string = read_string(&entry_key, "UninstallString");
            if uninstall_string.is_empty() {
                uninstall_string = quiet_uninstall_string.clone();
            }

            let install_location = read_string(&entry_key, "InstallLocation");
            let install_date = format_install_date(&read_string(&entry_key, "InstallDate"));
            let estimated_size_kb = read_u32(&entry_key, "EstimatedSize") as u64;
            let installer_kind =
                detect_installer_kind(&uninstall_string, &full_key_path, &install_location)
                    .to_string();
            let orphan_reason =
                detect_orphan_reason(&install_location, &uninstall_string, is_system_component)
                    .to_string();
            let architecture =
                detect_architecture(&full_key_path, &install_location, &uninstall_string)
                    .to_string();
            let has_startup = crate::startup::matches_startup_app(
                &display_name,
                &install_location,
                &startup_hints,
            );

            apps.push(InstalledApp {
                display_name,
                display_version: read_string(&entry_key, "DisplayVersion"),
                publisher: read_string(&entry_key, "Publisher"),
                install_location,
                uninstall_string,
                registry_key: full_key_path,
                is_system_component,
                estimated_size_kb,
                install_date,
                installer_kind,
                orphan_reason,
                quiet_uninstall_string,
                architecture,
                has_startup,
            });
        }
    }

    // Сортируем по названию (без учёта регистра).
    apps.sort_by_key(|a| a.display_name.to_lowercase());
    apps
}

/// Проверяет, встречается ли слово целиком (по границам букв/цифр).
fn contains_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|token| token == word)
}

/// Возвращает причину, по которой программу нельзя удалять через очиститель:
/// системные компоненты Windows, среды выполнения, драйверы, средства безопасности
/// и приложения Microsoft/производителей оборудования.
/// `None` означает обычное пользовательское приложение.
pub fn protection_reason(app: &InstalledApp) -> Option<String> {
    if app.is_system_component {
        return Some(
            crate::i18n::tr("системный компонент Windows (SystemComponent = 1)").to_string(),
        );
    }

    let name = app.display_name.to_lowercase();
    let publisher = app.publisher.to_lowercase();
    let uninstall = app.uninstall_string.to_lowercase();
    let location = app.install_location.to_lowercase();

    const PROTECTED_PUBLISHERS: &[&str] = &[
        "microsoft",
        "intel",
        "nvidia",
        "advanced micro devices",
        "realtek",
        "qualcomm",
        "broadcom",
        "mediatek",
        "synaptics",
        "elan microelectronics",
        "asmedia",
    ];
    if let Some(pub_kw) = PROTECTED_PUBLISHERS
        .iter()
        .find(|kw| publisher.contains(**kw))
    {
        return Some(crate::trf!(
            "важный издатель (Windows/оборудование): {}",
            pub_kw.trim()
        ));
    }
    if contains_word(&publisher, "amd") || contains_word(&name, "amd") {
        return Some(crate::i18n::tr("оборудование и драйверы AMD").to_string());
    }

    const PROTECTED_NAME_KEYWORDS: &[&str] = &[
        "windows",
        "microsoft",
        "directx",
        "visual c++",
        "vc++",
        "redistributable",
        "runtime",
        ".net",
        "dotnet",
        "driver",
        "firmware",
        "chipset",
        "defender",
        "security essentials",
        "antivirus",
        "firewall",
        "kaspersky",
        "eset",
        "avast",
        "avg ",
        "bitdefender",
        "dr.web",
        "malwarebytes",
        "norton",
        "mcafee",
        "audio driver",
        "graphics driver",
        "network adapter",
        "wireless adapter",
        "touchpad",
        "card reader",
        "management engine",
    ];
    if let Some(kw) = PROTECTED_NAME_KEYWORDS
        .iter()
        .find(|kw| name.contains(**kw))
    {
        return Some(crate::trf!(
            "системное или важное ПО (признак: «{}»)",
            kw.trim()
        ));
    }

    // Установка или деинсталлятор внутри системных папок Windows — точно не трогаем.
    let system_path = |s: &str| {
        s.contains("\\windows\\system32\\")
            || s.contains("\\windows\\syswow64\\")
            || s.contains("\\windows\\system\\")
    };
    if system_path(&location) || system_path(&uninstall) {
        return Some(crate::i18n::tr("файлы находятся в системной папке Windows").to_string());
    }

    const HARDWARE_NAMES: &[&str] = &["nvidia", "realtek", "intel", "broadcom", "qualcomm"];
    if let Some(kw) = HARDWARE_NAMES.iter().find(|kw| contains_word(&name, kw)) {
        return Some(crate::trf!("драйвер или оборудование ({kw})"));
    }

    None
}

/// Выводит список программ в консоль в читаемом виде.
pub fn print_apps(apps: &[InstalledApp]) {
    println!(
        "{}",
        crate::trf!("\n=== Найдено установленных программ: {} ===\n", apps.len())
    );

    for (i, app) in apps.iter().enumerate() {
        let ver = if app.display_version.is_empty() {
            "-"
        } else {
            &app.display_version
        };
        let pub_name = if app.publisher.is_empty() {
            "-"
        } else {
            &app.publisher
        };
        let loc = if app.install_location.is_empty() {
            "-"
        } else {
            &app.install_location
        };
        let uninst = if app.uninstall_string.is_empty() {
            "-"
        } else {
            &app.uninstall_string
        };

        println!("{:>3}. {} (v{})", i + 1, app.display_name, ver);
        println!("{}", crate::trf!("     Издатель:        {pub_name}"));
        println!("{}", crate::trf!("     Папка установки: {loc}"));
        println!("     UninstallString: {uninst}");
        println!(
            "{}",
            crate::trf!("     Ветка реестра:   {}", app.registry_key)
        );
    }
}

/// Меняет MSI-режим установки `/I` на удаление `/X`.
fn normalize_msi_command(cmd: &str) -> String {
    if !cmd.to_lowercase().contains("msiexec") {
        return cmd.to_string();
    }
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i + 1 < chars.len() {
        let flag = chars[i];
        let letter = chars[i + 1];
        if (flag == '/' || flag == '-') && (letter == 'i' || letter == 'I') {
            let prev_ok = i == 0 || chars[i - 1].is_whitespace();
            let next_ok = match chars.get(i + 2).copied() {
                None => true,
                Some(c) => c.is_whitespace() || c == '{' || c == '"' || c == '=',
            };
            if prev_ok && next_ok {
                let mut out: String = chars[..i].iter().collect();
                out.push_str("/X");
                out.extend(chars[i + 2..].iter());
                return out;
            }
        }
        i += 1;
    }
    cmd.to_string()
}

/// Делит командную строку на программу и необработанные аргументы,
/// корректно учитывая кавычки вокруг пути с пробелами.
pub fn split_command_line(cmd: &str) -> (String, String) {
    let s = cmd.trim();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let program = rest[..end].to_string();
            let args = rest[end + 1..].trim().to_string();
            return (program, args);
        }
        return (rest.trim_end_matches('"').to_string(), String::new());
    }
    if let Some(pos) = s.find(char::is_whitespace) {
        // Некоторые установщики пишут путь без кавычек: `C:\Program Files\App\unins.exe /S`.
        // Ищем самый длинный существующий префикс-файл, чтобы не обрезать путь по первому пробелу.
        for (idx, ch) in s.char_indices() {
            if ch.is_whitespace() && idx > 0 {
                let candidate = &s[..idx];
                if Path::new(candidate).is_file() {
                    return (candidate.to_string(), s[idx..].trim().to_string());
                }
            }
        }
        (s[..pos].to_string(), s[pos..].trim().to_string())
    } else {
        (s.to_string(), String::new())
    }
}

/// Разбирает аргументы без запуска оболочки.
fn windows_command_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut slashes = 0usize;
    for ch in input.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                current.extend(std::iter::repeat_n('\\', slashes / 2));
                if slashes % 2 == 1 {
                    current.push('"');
                } else {
                    quoted = !quoted;
                }
                slashes = 0;
            }
            c if c.is_whitespace() && !quoted => {
                current.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => {
                current.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
                current.push(c);
            }
        }
    }
    current.extend(std::iter::repeat_n('\\', slashes));
    if !current.is_empty() {
        args.push(current);
    }
    args
}
/// Запускает штатный деинсталлятор программы из `UninstallString`.
/// Возвращает `Child` уже запущенного процесса деинсталлятора,
/// чтобы GUI мог дождаться его завершения перед поиском остатков.
pub fn launch_uninstaller(uninstall_string: &str) -> Result<Child, String> {
    let cmd = uninstall_string.trim();
    if cmd.is_empty() {
        return Err(crate::i18n::tr(
            "У этой программы не указана команда удаления (UninstallString).",
        )
        .to_string());
    }

    let normalized = normalize_msi_command(cmd);
    let (program, args) = split_command_line(&normalized);
    if program.is_empty() {
        return Err(crate::i18n::tr("Не удалось разобрать UninstallString программы.").to_string());
    }

    let prog_lower = program.to_lowercase();
    let parsed_args = windows_command_args(&args);

    // MSI-пакет: запускаем msiexec.exe напрямую с /X.
    if prog_lower.ends_with("msiexec.exe") || prog_lower == "msiexec" {
        let mut command = Command::new("msiexec.exe");
        command.args(&parsed_args);
        return command
            .spawn()
            .map_err(|e| crate::trf!("Не удалось запустить msiexec.exe: {e}"));
    }

    // Обычный деинсталлятор: запускаем напрямую, без прослойки cmd.exe,
    // чтобы кавычки в пути не ломали команду и мы дождались именно его.
    if prog_lower != "cmd" && prog_lower != "cmd.exe" {
        let mut command = Command::new(&program);
        command.args(&parsed_args);
        return command
            .spawn()
            .map_err(|e| crate::trf!("Не удалось запустить деинсталлятор: {e}"));
    }
    Command::new("cmd.exe")
        .args(parsed_args)
        .spawn()
        .map_err(|e| crate::trf!("Не удалось запустить cmd.exe: {e}"))
}

/// Проверяет, запущена ли программа с правами администратора.
pub fn is_admin() -> bool {
    crate::system::is_admin()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_install_flag_becomes_uninstall() {
        assert_eq!(
            normalize_msi_command("MsiExec.exe /I{1234-5678}"),
            "MsiExec.exe /X{1234-5678}"
        );
        assert_eq!(
            normalize_msi_command(r#"C:\Windows\System32\msiexec.exe /i "C:\pkg.msi""#),
            r#"C:\Windows\System32\msiexec.exe /X "C:\pkg.msi""#
        );
        assert_eq!(
            normalize_msi_command("MsiExec.exe /X{1234}"),
            "MsiExec.exe /X{1234}"
        );
    }

    #[test]
    fn quoted_uninstaller_path_is_split_correctly() {
        let (program, args) =
            split_command_line(r#""C:\Program Files\My App\unins000.exe" /SILENT /NORESTART"#);
        assert_eq!(program, r"C:\Program Files\My App\unins000.exe");
        assert_eq!(args, "/SILENT /NORESTART");
    }

    #[test]
    fn unquoted_uninstaller_path_is_split_correctly() {
        let (program, args) = split_command_line("MsiExec.exe /X{ABC}");
        assert_eq!(program, "MsiExec.exe");
        assert_eq!(args, "/X{ABC}");
    }

    #[test]
    fn installer_kinds_are_detected() {
        assert_eq!(
            detect_installer_kind("MsiExec.exe /X{1234}", "HKLM\\...\\Uninstall\\{1234}", ""),
            "msi"
        );
        assert_eq!(
            detect_installer_kind(
                r#""C:\Program Files\App\unins000.exe""#,
                "HKLM\\...\\Uninstall\\App",
                r"C:\Program Files\App"
            ),
            "inno"
        );
        assert_eq!(
            detect_installer_kind(
                r#""C:\Program Files\App\uninstall.exe""#,
                "HKLM\\...\\Uninstall\\App",
                r"C:\Program Files\App"
            ),
            "nsis"
        );
        assert_eq!(
            detect_installer_kind(
                r#""C:\Program Files\App\unins000.exe""#,
                "HKLM\\...\\Uninstall\\App",
                r"D:\SteamLibrary\steamapps\common\App"
            ),
            "steam"
        );
        assert_eq!(
            detect_installer_kind("", "HKCU\\...\\Uninstall\\App", ""),
            "other"
        );
    }

    #[test]
    fn install_date_is_formatted() {
        assert_eq!(format_install_date("20240307"), "2024-03-07");
        assert_eq!(format_install_date("2024-03-07"), "2024-03-07");
        assert_eq!(format_install_date(""), "");
        assert_eq!(format_install_date("20241399"), "20241399");
    }

    #[test]
    fn orphan_detection_flags_missing_paths() {
        assert_eq!(
            detect_orphan_reason(r"C:\__scrub_missing_dir_12345__", "", false),
            "install_dir_missing"
        );
        assert_eq!(
            detect_orphan_reason(
                r"C:\__scrub_missing_dir_12345__",
                r#""C:\__scrub_missing_uninstaller_12345__\unins.exe" /S"#,
                false
            ),
            "install_dir_missing"
        );
        assert_eq!(
            detect_orphan_reason(
                "",
                r#""C:\__scrub_missing_uninstaller_12345__\unins.exe" /S"#,
                false
            ),
            "uninstaller_missing"
        );
        assert_eq!(detect_orphan_reason("", "MsiExec.exe /X{123}", false), "");
        assert_eq!(detect_orphan_reason(r"C:\__missing__", "", true), "");
    }

    #[test]
    fn architecture_is_detected_from_registry_and_paths() {
        assert_eq!(
            detect_architecture(
                r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\App",
                r"C:\Program Files (x86)\App",
                ""
            ),
            "x86"
        );
        assert_eq!(
            detect_architecture(
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\App",
                r"C:\Program Files\App",
                ""
            ),
            "x64"
        );
        assert_eq!(
            detect_architecture(
                r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\App",
                "",
                ""
            ),
            "unknown"
        );
        assert_eq!(
            detect_architecture(
                r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\App",
                r"D:\Tools\App",
                r#""D:\Tools\App\unins.exe""#
            ),
            "unknown"
        );
    }

    #[test]
    fn only_uninstall_entries_are_allowed_for_orphan_removal() {
        assert!(is_uninstall_registry_key(
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\App"
        ));
        assert!(is_uninstall_registry_key(
            r"HKLM\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{GUID}"
        ));
        assert!(is_uninstall_registry_key(
            r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\App"
        ));
        assert!(!is_uninstall_registry_key(
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"
        ));
        assert!(!is_uninstall_registry_key(
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run"
        ));
        assert!(!is_uninstall_registry_key(
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\App\Sub"
        ));
    }
}
