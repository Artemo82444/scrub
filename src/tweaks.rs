//! Твики Windows, «позаимствованные» у winutil (registry-only tweaks)
//! и небольшие полезные мелочи в духе MakuTweaker.
//!
//! Безопасность: перед любым изменением реестра создаётся `.reg`-бэкап каждой
//! затронутой ветки; если бэкап не удался — изменение отменяется. Каждый твик
//! обратим: Scrub запоминает значения до применения (`tweaks_state.json`) и
//! умеет вернуть их кнопкой «Вернуть как было» (или к дефолтам Windows).

use crate::leftovers;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

/// Корень реестра для операции твика.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RegRoot {
    Hkcu,
    Hklm,
}

impl RegRoot {
    pub fn short(self) -> &'static str {
        match self {
            RegRoot::Hkcu => "HKCU",
            RegRoot::Hklm => "HKLM",
        }
    }

    fn hkey(self) -> winreg::HKEY {
        match self {
            RegRoot::Hkcu => HKEY_CURRENT_USER,
            RegRoot::Hklm => HKEY_LOCAL_MACHINE,
        }
    }
}

/// Одно изменение DWORD-значения реестра.
#[derive(Clone, Copy)]
pub struct TweakOp {
    pub root: RegRoot,
    /// Путь ключа без корня (например, `Software\Microsoft\...`).
    pub key: &'static str,
    /// Имя значения.
    pub value_name: &'static str,
    /// Значение, которое записывает твик.
    pub apply_value: u32,
    /// Значение Windows по умолчанию, если снимок «как было» отсутствует.
    /// `None` — значения не было, его нужно удалить.
    pub default_value: Option<u32>,
}

/// Описание одного твика.
pub struct Tweak {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    /// Что важно знать о применении (когда подействует, насколько безопасно).
    pub effect: &'static str,
    /// Откуда идея: winutil или MakuTweaker.
    pub source: &'static str,
    pub ops: &'static [TweakOp],
}

/// Полный путь ветки в формате, который понимают `reg export` и winreg.
pub fn full_key(op: &TweakOp) -> String {
    format!("{}\\{}", op.root.short(), op.key)
}

/// Полное описание значения: `HKCU\...\Advanced → HideFileExt`.
pub fn op_path(op: &TweakOp) -> String {
    format!("{}\\{}", full_key(op), op.value_name)
}

const fn op_hkcu(
    key: &'static str,
    value_name: &'static str,
    apply_value: u32,
    default_value: Option<u32>,
) -> TweakOp {
    TweakOp {
        root: RegRoot::Hkcu,
        key,
        value_name,
        apply_value,
        default_value,
    }
}

const fn op_hklm(
    key: &'static str,
    value_name: &'static str,
    apply_value: u32,
    default_value: Option<u32>,
) -> TweakOp {
    TweakOp {
        root: RegRoot::Hklm,
        key,
        value_name,
        apply_value,
        default_value,
    }
}

// Часто используемые пути реестра.
const ADVANCED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
const PERSONALIZE: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const SEARCH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Search";
const CRASH_CONTROL: &str = "SYSTEM\\CurrentControlSet\\Control\\CrashControl";

/// Все твики Scrub (вдохновлено winutil `config/tweaks.json`).
pub fn all_tweaks() -> &'static [Tweak] {
    TWEAKS
}

/// Находит твик по идентификатору.
pub fn find(id: &str) -> Option<&'static Tweak> {
    TWEAKS.iter().find(|t| t.id == id)
}

/// Категории твиков в порядке появления.
pub fn categories() -> Vec<&'static str> {
    let mut out = vec!["Все"];
    for t in TWEAKS {
        if !out.contains(&t.category) {
            out.push(t.category);
        }
    }
    out
}

static TWEAKS: &[Tweak] = &[
    // ------------------------------------------------------------------
    // Проводник и интерфейс
    // ------------------------------------------------------------------
    Tweak {
        id: "show_ext",
        title: "Показывать расширения файлов",
        description: "В Проводнике у всех файлов будет видно расширение (.exe, .pdf, .jpg) — меньше шансов перепутать документ с программой.",
        category: "Проводник и интерфейс",
        effect: "Изменение применится после перезапуска Проводника или выхода из сеанса. Для системы безопасно, влияет только на отображение.",
        source: "winutil (WPFToggleShowExt)",
        ops: &[op_hkcu(ADVANCED, "HideFileExt", 0, Some(1))],
    },
    Tweak {
        id: "show_hidden",
        title: "Показывать скрытые файлы",
        description: "Проводник начнёт показывать скрытые файлы и папки (например, AppData и служебные каталоги).",
        category: "Проводник и интерфейс",
        effect: "Применится после перезапуска Проводника или выхода из сеанса. Меняется только отображение; системные файлы не трогаются.",
        source: "winutil (WPFToggleHiddenFiles)",
        ops: &[op_hkcu(ADVANCED, "Hidden", 1, Some(2))],
    },
    Tweak {
        id: "dark_mode",
        title: "Тёмная тема Windows",
        description: "Тёмное оформление приложений и системных элементов Windows.",
        category: "Проводник и интерфейс",
        effect: "Применится сразу или после перезапуска Проводника. Полностью обратимо, для системы безопасно.",
        source: "winutil (WPFToggleDarkMode)",
        ops: &[
            op_hkcu(PERSONALIZE, "AppsUseLightTheme", 0, Some(1)),
            op_hkcu(PERSONALIZE, "SystemUsesLightTheme", 0, Some(1)),
        ],
    },
    Tweak {
        id: "end_task",
        title: "Завершение задачи по правому клику на панели задач",
        description: "В контекстном меню значка на панели задач появится пункт «Завершить задачу» — удобно закрыть зависшую программу.",
        category: "Проводник и интерфейс",
        effect: "Применится после перезапуска Проводника или выхода из сеанса. Для системы безопасно.",
        source: "winutil (WPFTweaksEndTaskOnTaskbar)",
        ops: &[op_hkcu(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings",
            "TaskbarEndTask",
            1,
            None,
        )],
    },
    Tweak {
        id: "taskbar_left",
        title: "Значки панели задач слева (как в Windows 10)",
        description: "Кнопка «Пуск» и значки приложений переместятся к левому краю панели задач.",
        category: "Проводник и интерфейс",
        effect: "Применится после перезапуска Проводника или выхода из сеанса. Влияет только на расположение значков.",
        source: "winutil (WPFToggleTaskbarAlignment)",
        ops: &[op_hkcu(ADVANCED, "TaskbarAl", 0, Some(1))],
    },
    Tweak {
        id: "taskview_off",
        title: "Скрыть кнопку «Представление задач»",
        description: "Убирает лишнюю кнопку рядом с поиском на панели задач.",
        category: "Проводник и интерфейс",
        effect: "Применится после перезапуска Проводника или выхода из сеанса. Сам режим представления задач продолжает работать (Win+Tab).",
        source: "winutil (WPFToggleTaskView)",
        ops: &[op_hkcu(ADVANCED, "ShowTaskViewButton", 0, Some(1))],
    },
    Tweak {
        id: "battery_pct",
        title: "Показывать процент батареи",
        description: "В трее рядом со значком батареи будет показываться процент заряда (на ноутбуках).",
        category: "Проводник и интерфейс",
        effect: "Применится после перезапуска Проводника или выхода из сеанса. На настольных ПК без батареи эффекта не будет.",
        source: "winutil (WPFToggleBatteryPercentage)",
        ops: &[op_hkcu(ADVANCED, "IsBatteryPercentageEnabled", 1, None)],
    },
    Tweak {
        id: "scrollbars",
        title: "Полосы прокрутки всегда видны",
        description: "Отключает автоматическое скрытие полос прокрутки в окнах Windows.",
        category: "Проводник и интерфейс",
        effect: "Применится после перезапуска приложений или выхода из сеанса. Влияет только на интерфейс.",
        source: "winutil (WPFToggleScrollbars)",
        ops: &[op_hkcu(
            "Control Panel\\Accessibility",
            "DynamicScrollbars",
            0,
            Some(1),
        )],
    },
    Tweak {
        id: "lockscreen_off",
        title: "Отключить экран блокировки",
        description: "При блокировке ПК сразу показывается окно входа, без картинки экрана блокировки.",
        category: "Проводник и интерфейс",
        effect: "Применится сразу. Вход по паролю/PIN сохраняется — отключается только заставка экрана блокировки.",
        source: "winutil (WPFToggleDisableLockscreen)",
        ops: &[op_hklm(
            "SOFTWARE\\Policies\\Microsoft\\Windows\\Personalization",
            "NoLockScreen",
            1,
            None,
        )],
    },
    // ------------------------------------------------------------------
    // Приватность
    // ------------------------------------------------------------------
    Tweak {
        id: "telemetry_off",
        title: "Телеметрия и рекламный ID — выключить",
        description: "Запрещает сбор диагностических данных, персонализированные рекламные рекомендации и отслеживание запусков программ.",
        category: "Приватность",
        effect: "Применится сразу (часть — после выхода из сеанса). Безопасно для системы; Windows Update продолжит работать.",
        source: "winutil (WPFTweaksTelemetry)",
        ops: &[
            op_hkcu(
                "Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo",
                "Enabled",
                0,
                None,
            ),
            op_hkcu(
                "Software\\Microsoft\\Windows\\CurrentVersion\\Privacy",
                "TailoredExperiencesWithDiagnosticDataEnabled",
                0,
                None,
            ),
            op_hkcu(ADVANCED, "Start_TrackProgs", 0, None),
            op_hklm(
                "SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection",
                "AllowTelemetry",
                0,
                None,
            ),
            op_hklm(
                "SOFTWARE\\Policies\\Microsoft\\Windows\\System",
                "PublishUserActivities",
                0,
                None,
            ),
        ],
    },
    Tweak {
        id: "bing_search_off",
        title: "Отключить Bing-поиск в меню «Пуск»",
        description: "Поиск в меню «Пуск» будет искать только по локальным файлам и программам, без веб-результатов.",
        category: "Приватность",
        effect: "Применится после перезапуска Проводника или выхода из сеанса. Для системы безопасно.",
        source: "winutil (WPFToggleBingSearch)",
        ops: &[op_hkcu(SEARCH, "BingSearchEnabled", 0, Some(1))],
    },
    Tweak {
        id: "bg_apps_off",
        title: "Отключить фоновые приложения",
        description: "Магазинные приложения перестанут работать в фоне и тратить ресурсы, пока ими не пользуешься.",
        category: "Приватность",
        effect: "Применится сразу. Уведомления от фоновых приложений могут перестать приходить; вернуть можно этой же кнопкой.",
        source: "winutil (WPFTweaksDisableBGapps)",
        ops: &[op_hkcu(
            "Software\\Microsoft\\Windows\\CurrentVersion\\BackgroundAccessApplications",
            "GlobalUserDisabled",
            1,
            Some(0),
        )],
    },
    Tweak {
        id: "consumer_features_off",
        title: "Отключить рекомендации и потребительские функции",
        description: "Windows перестанет предлагать «полезные» приложения, советы и рекламные карточки в меню «Пуск» и параметрах.",
        category: "Приватность",
        effect: "Применится сразу или после перезапуска Проводника. Безопасно, влияет только на рекомендации.",
        source: "winutil (WPFTweaksConsumerFeatures)",
        ops: &[op_hklm(
            "SOFTWARE\\Policies\\Microsoft\\Windows\\CloudContent",
            "DisableWindowsConsumerFeatures",
            1,
            None,
        )],
    },
    Tweak {
        id: "delivery_opt_off",
        title: "Отключить оптимизацию доставки",
        description: "ПК перестанет раздавать скачанные обновления Windows другим компьютерам в сети и интернете.",
        category: "Приватность",
        effect: "Применится сразу. Обновления Windows продолжат скачиваться как обычно.",
        source: "winutil (WPFTweaksDeliveryOptimization)",
        ops: &[op_hklm(
            "SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization",
            "DODownloadMode",
            0,
            None,
        )],
    },
    // ------------------------------------------------------------------
    // Система
    // ------------------------------------------------------------------
    Tweak {
        id: "verbose_logon",
        title: "Подробный статус входа и выключения",
        description: "При входе в систему и выключении ПК показываются подробные сообщения о том, что именно выполняется.",
        category: "Система",
        effect: "Применится сразу. Ничего не удаляет и не ломает — только информативные надписи на экране входа/выхода.",
        source: "winutil (WPFToggleVerboseLogon)",
        ops: &[op_hklm(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System",
            "VerboseStatus",
            1,
            Some(0),
        )],
    },
    Tweak {
        id: "bsod_verbose",
        title: "Подробный синий экран (BSoD)",
        description: "При критической ошибке вместо грустного смайлика показываются код и параметры ошибки — проще понять причину.",
        category: "Система",
        effect: "Применится сразу. Влияет только на текст синего экрана; частота ошибок не меняется.",
        source: "winutil (WPFToggleDetailedBSoD)",
        ops: &[
            op_hklm(CRASH_CONTROL, "DisplayParameters", 1, Some(0)),
            op_hklm(CRASH_CONTROL, "DisableEmoticon", 1, Some(0)),
        ],
    },
    Tweak {
        id: "long_paths",
        title: "Длинные пути (больше 260 символов)",
        description: "Разрешает Windows работать с файлами и папками, у которых путь длиннее 260 символов.",
        category: "Система",
        effect: "Применится после перезагрузки. Нужно, если глубоко вложенные папки не открываются или не копируются.",
        source: "winutil (WPFToggleLongPaths)",
        ops: &[op_hklm(
            "SYSTEM\\CurrentControlSet\\Control\\FileSystem",
            "LongPathsEnabled",
            1,
            Some(0),
        )],
    },
];

// ---------------------------------------------------------------------------
// Состояние и снимки «как было»
// ---------------------------------------------------------------------------

/// Сохранённое состояние твиков: снимок значений до первого применения.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct TweakState {
    /// `id твика -> значения по ops` (`None` — значения не было).
    #[serde(default)]
    pub snapshots: BTreeMap<String, Vec<Option<u32>>>,
}

/// Текущее состояние твика.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TweakStatus {
    /// Все значения совпадают с «применить».
    Applied,
    /// Всё как было до твика (или как в Windows по умолчанию).
    Default,
    /// Значения отличаются и от применённого, и от исходного.
    Modified,
}

fn state_path() -> PathBuf {
    leftovers::data_dir().join("tweaks_state.json")
}

/// Загружает состояние твиков с диска (при ошибке — пустое).
pub fn load_state() -> TweakState {
    fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Сохраняет состояние твиков рядом с `history.json` / `backups`.
pub fn save_state(state: &TweakState) -> Result<(), String> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let data = serde_json::to_string_pretty(state)
        .map_err(|e| crate::trf!("Не удалось сериализовать состояние твиков: {e}"))?;
    fs::write(&path, data).map_err(|e| crate::trf!("Не удалось сохранить {}: {e}", path.display()))
}

/// Читает текущее DWORD-значение (или `None`, если ключа/значения нет).
pub fn read_value(op: &TweakOp) -> Option<u32> {
    let hk = RegKey::predef(op.root.hkey());
    let key = hk.open_subkey_with_flags(op.key, KEY_READ).ok()?;
    key.get_value::<u32, _>(op.value_name).ok()
}

fn current_values(tweak: &Tweak) -> Vec<Option<u32>> {
    tweak.ops.iter().map(read_value).collect()
}

/// Что должно стоять в реестре после «Вернуть как было» для данной операции.
pub fn revert_target(tweak: &Tweak, state: &TweakState, op_index: usize) -> Option<u32> {
    if let Some(snapshot) = state.snapshots.get(tweak.id)
        && let Some(saved) = snapshot.get(op_index)
    {
        return *saved;
    }
    tweak.ops[op_index].default_value
}

/// Вычисляет состояние твика по текущему реестру и снимку.
pub fn tweak_status(tweak: &Tweak, state: &TweakState) -> TweakStatus {
    let current = current_values(tweak);
    if current
        .iter()
        .zip(tweak.ops.iter())
        .all(|(cur, op)| *cur == Some(op.apply_value))
    {
        return TweakStatus::Applied;
    }
    let is_default = current
        .iter()
        .enumerate()
        .all(|(i, cur)| *cur == revert_target(tweak, state, i));
    if is_default {
        TweakStatus::Default
    } else {
        TweakStatus::Modified
    }
}

/// Текстовое представление значения для окна подтверждения.
pub fn value_text(v: Option<u32>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => crate::i18n::tr("нет значения").to_string(),
    }
}

/// Строки для окна подтверждения: что и как изменится.
pub fn change_lines(tweak: &Tweak, state: &TweakState, apply: bool) -> Vec<String> {
    tweak
        .ops
        .iter()
        .enumerate()
        .map(|(i, op)| {
            let from = read_value(op);
            let to = if apply {
                Some(op.apply_value)
            } else {
                revert_target(tweak, state, i)
            };
            match to {
                Some(v) => format!("• {}: {} → {v}", op_path(op), value_text(from)),
                None => crate::trf!("• {}: {} → удалить значение", op_path(op), value_text(from)),
            }
        })
        .collect()
}

/// Краткая строка для карточки твика.
pub fn ops_summary(tweak: &Tweak) -> String {
    let first = tweak
        .ops
        .first()
        .map(|op| format!("{} = {}", op_path(op), tweak.ops[0].apply_value));
    let base = first.unwrap_or_default();
    if tweak.ops.len() > 1 {
        crate::trf!("{base} (+ ещё {})", tweak.ops.len() - 1)
    } else {
        base
    }
}

// ---------------------------------------------------------------------------
// Бэкапы и применение
// ---------------------------------------------------------------------------

/// Безопасное имя для файла бэкапа.
fn safe_name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Делает `.reg`-бэкап ветки. Если ветки ещё нет — создаёт корректный
/// пустой `.reg`-файл-заглушку (тогда восстанавливать нечего).
/// Любая ошибка означает отмену изменения.
fn backup_key_for_tweak(full_key_path: &str, tweak_id: &str) -> Result<PathBuf, String> {
    if leftovers::registry_key_exists(full_key_path) {
        return leftovers::backup_registry_key(full_key_path);
    }

    let dir = leftovers::backups_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| crate::trf!("Не удалось создать папку бэкапов '{}': {e}", dir.display()))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!(
        "tweak_{}_{}_{}.reg",
        safe_name(tweak_id),
        safe_name(full_key_path),
        ts
    ));

    // Заглушка: ветки до твика не было. UTF-16LE с BOM — стандартный формат .reg.
    let text = "Windows Registry Editor Version 5.00\r\n\r\n; Scrub: this registry key did not exist before the tweak.\r\n";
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

fn backup_names(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .filter_map(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Применяет твик (`apply = true`) или возвращает его как было (`apply = false`).
///
/// Порядок: снимок текущих значений → `.reg`-бэкапы всех затронутых веток
/// (ошибка бэкапа = полная отмена) → запись значений → сохранение снимка.
pub fn set_tweak(tweak: &Tweak, apply: bool, state: &mut TweakState) -> Result<String, String> {
    let status = tweak_status(tweak, state);
    if apply && status == TweakStatus::Applied {
        return Ok(crate::trf!("Твик «{}» уже применён.", tweak.title));
    }
    if !apply && status == TweakStatus::Default {
        return Ok(crate::trf!(
            "Твик «{}» уже в исходном состоянии.",
            tweak.title
        ));
    }

    // Снимок текущих значений до изменения (только для применения и только один раз).
    let snapshot_to_save: Option<Vec<Option<u32>>> = if apply {
        if state.snapshots.contains_key(tweak.id) {
            None
        } else {
            Some(current_values(tweak))
        }
    } else {
        None
    };

    // Целевые значения.
    let targets: Vec<Option<u32>> = if apply {
        tweak.ops.iter().map(|op| Some(op.apply_value)).collect()
    } else {
        (0..tweak.ops.len())
            .map(|i| revert_target(tweak, state, i))
            .collect()
    };

    // 1. Бэкапы всех уникальных веток. Ошибка → ничего не меняем.
    let mut keys: Vec<String> = Vec::new();
    for op in tweak.ops {
        let fk = full_key(op);
        if !keys.contains(&fk) {
            keys.push(fk);
        }
    }
    let mut backup_paths = Vec::new();
    for fk in &keys {
        backup_paths.push(backup_key_for_tweak(fk, tweak.id)?);
    }

    // 2. Запись значений.
    for (i, op) in tweak.ops.iter().enumerate() {
        let hk = RegKey::predef(op.root.hkey());
        let (key, _) = hk
            .create_subkey(op.key)
            .map_err(|e| crate::trf!("Не удалось открыть/создать ветку {}: {e}", full_key(op)))?;
        match targets[i] {
            Some(v) => key
                .set_value(op.value_name, &v)
                .map_err(|e| crate::trf!("Не удалось записать {}: {e}", op_path(op)))?,
            None => match key.delete_value(op.value_name) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(crate::trf!(
                        "Не удалось удалить значение {}: {e}",
                        op_path(op)
                    ));
                }
            },
        }
    }

    // 3. Сохранение состояния.
    if apply {
        if let Some(snap) = snapshot_to_save {
            state.snapshots.insert(tweak.id.to_string(), snap);
        }
    } else {
        state.snapshots.remove(tweak.id);
    }
    let mut msg = if apply {
        crate::trf!(
            "Твик «{}» применён. Изменено значений: {}. Бэкапы: {}",
            tweak.title,
            tweak.ops.len(),
            backup_names(&backup_paths)
        )
    } else {
        crate::trf!(
            "Твик «{}» возвращён как было. Изменено значений: {}. Бэкапы: {}",
            tweak.title,
            tweak.ops.len(),
            backup_names(&backup_paths)
        )
    };
    if let Err(e) = save_state(state) {
        msg.push_str(&crate::trf!(
            " (предупреждение: не удалось сохранить снимок настроек: {e})"
        ));
    }
    Ok(msg)
}

// ---------------------------------------------------------------------------
// Мелочи в духе MakuTweaker
// ---------------------------------------------------------------------------
