use crate::apps::{self, InstalledApp};
use crate::borrowed;
use crate::cleaner::{self, CleanReport, CustomReport, RulesFile};
use crate::extras;
use crate::glass;
use crate::history::{self, CleanHistory};
use crate::i18n::{self, LanguageSetting, UiLanguage};
use crate::leftovers::{self, ConfidenceLevel, LeftoverItem, LeftoverKind};
use crate::newyear;
use crate::season;
use crate::settings;
use crate::settings::ThemeSetting;
use crate::startup::{self, StartupItem, StartupKind};
use crate::system;
use crate::tools::{self, ToolDeleteOutcome, ToolMode, ToolScanResult};
use crate::tweaks::{self, TweakState, TweakStatus};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Dashboard,
    Clean,
    Apps,
    Leftovers,
    Startup,
    Tools,
    Tweaks,
    Schedules,
    Settings,
}

/// Ширина бокового меню (как на референсе: узкая колонка ~160 px).
const SIDEBAR_WIDTH: f32 = 216.0;
/// Высота компактного сезонного виджета, закреплённого в боковом меню.
const SIDEBAR_WIDGET_HEIGHT: f32 = 176.0;

/// Горизонтальный отступ контента от бокового меню и правого края окна.
fn central_margin_x(screen_width: f32) -> f32 {
    ((screen_width - SIDEBAR_WIDTH) * 0.07).clamp(20.0, 88.0)
}

/// Включён ли сейчас режим «Liquid Glass» (прозрачное боковое меню).
static GLASS_ENABLED: AtomicBool = AtomicBool::new(false);
static LIGHT_THEME: AtomicBool = AtomicBool::new(false);

fn light_theme() -> bool {
    LIGHT_THEME.load(Ordering::Relaxed)
}

fn set_theme(theme: ThemeSetting) {
    LIGHT_THEME.store(theme == ThemeSetting::Light, Ordering::Relaxed);
}

fn glass_enabled() -> bool {
    GLASS_ENABLED.load(Ordering::Relaxed)
}

fn set_glass_mode(enabled: bool) {
    GLASS_ENABLED.store(enabled, Ordering::Relaxed);
}

// Тёмная сине-графитовая палитра в стиле референса: почти чёрные панели,
// синие акценты и мягкие контуры. Liquid Glass делает прозрачным только
// боковое меню (`sidebar_fill`), не меняя оформление остального интерфейса.
fn accent() -> egui::Color32 {
    egui::Color32::from_rgb(88, 166, 255)
}

fn accent_fill() -> egui::Color32 {
    egui::Color32::from_rgb(37, 111, 245)
}

fn bg_panel() -> egui::Color32 {
    egui::Color32::from_rgb(15, 18, 24)
}

fn bg_sidebar() -> egui::Color32 {
    egui::Color32::from_rgb(11, 15, 21)
}

/// Фон бокового меню: в Liquid Glass — полупрозрачный, чтобы сквозь него было
/// видно нативное акриловое размытие окна; без Liquid Glass — обычный тёмный.
fn sidebar_fill() -> egui::Color32 {
    if glass_enabled() {
        egui::Color32::from_rgba_unmultiplied(9, 13, 20, 128)
    } else {
        bg_sidebar()
    }
}

fn bg_card() -> egui::Color32 {
    egui::Color32::from_rgb(20, 25, 33)
}

fn bg_tile() -> egui::Color32 {
    egui::Color32::from_rgb(27, 34, 45)
}

fn border() -> egui::Color32 {
    egui::Color32::from_rgb(34, 43, 56)
}

fn green() -> egui::Color32 {
    egui::Color32::from_rgb(74, 222, 128)
}

fn green_fill() -> egui::Color32 {
    egui::Color32::from_rgb(31, 138, 84)
}

fn amber() -> egui::Color32 {
    egui::Color32::from_rgb(251, 191, 36)
}

/// Акцентный цвет сезонного виджета (пауза — нейтральный, весна — зелёный,
/// лето — золотой, осень — оранжевый).
fn season_accent(season: season::Season) -> egui::Color32 {
    match season {
        season::Season::Neutral => egui::Color32::from_rgb(147, 197, 253),
        season::Season::Spring => egui::Color32::from_rgb(134, 239, 172),
        season::Season::Summer => egui::Color32::from_rgb(253, 200, 86),
        season::Season::Autumn => egui::Color32::from_rgb(245, 158, 90),
    }
}

fn teal_fill() -> egui::Color32 {
    egui::Color32::from_rgb(14, 116, 144)
}

fn red() -> egui::Color32 {
    egui::Color32::from_rgb(248, 113, 113)
}

fn red_fill() -> egui::Color32 {
    egui::Color32::from_rgb(190, 48, 62)
}

fn muted() -> egui::Color32 {
    egui::Color32::from_rgb(139, 149, 165)
}

fn primary_text() -> egui::Color32 {
    egui::Color32::from_rgb(232, 237, 245)
}

fn soft_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: egui::Color32::from_black_alpha(70),
    }
}

/// Минималистичные монохромные иконки бокового меню и карточек.
#[derive(Clone, Copy)]
enum SideIcon {
    Home,
    Clean,
    Apps,
    Search,
    Startup,
    Tools,
    Sliders,
    Sparkle,
    Globe,
    Broom,
    Bolt,
    Calendar,
    Gear,
}

fn paint_side_icon(
    painter: &egui::Painter,
    icon: SideIcon,
    center: egui::Pos2,
    color: egui::Color32,
) {
    let s = egui::Stroke::new(1.5_f32, color);
    let p = |x: f32, y: f32| center + egui::vec2(x, y);
    match icon {
        SideIcon::Home => {
            painter.add(egui::Shape::line(
                vec![p(-7.0, -0.5), p(0.0, -7.0), p(7.0, -0.5)],
                s,
            ));
            painter.add(egui::Shape::line(
                vec![p(-5.0, -1.2), p(-5.0, 6.0), p(5.0, 6.0), p(5.0, -1.2)],
                s,
            ));
            painter.add(egui::Shape::line(
                vec![p(-1.6, 6.0), p(-1.6, 2.4), p(1.6, 2.4), p(1.6, 6.0)],
                s,
            ));
        }
        SideIcon::Clean | SideIcon::Sparkle => {
            let big = vec![
                p(0.0, -6.6),
                p(1.7, -1.7),
                p(6.6, 0.0),
                p(1.7, 1.7),
                p(0.0, 6.6),
                p(-1.7, 1.7),
                p(-6.6, 0.0),
                p(-1.7, -1.7),
            ];
            painter.add(egui::Shape::convex_polygon(big, color, egui::Stroke::NONE));
            let c2 = p(5.0, -5.0);
            let small = vec![
                c2 + egui::vec2(0.0, -2.2),
                c2 + egui::vec2(0.6, -0.6),
                c2 + egui::vec2(2.2, 0.0),
                c2 + egui::vec2(0.6, 0.6),
                c2 + egui::vec2(0.0, 2.2),
                c2 + egui::vec2(-0.6, 0.6),
                c2 + egui::vec2(-2.2, 0.0),
                c2 + egui::vec2(-0.6, -0.6),
            ];
            painter.add(egui::Shape::convex_polygon(
                small,
                color,
                egui::Stroke::NONE,
            ));
        }
        SideIcon::Apps => {
            for (dx, dy) in [(-6.4, -6.4), (0.9, -6.4), (-6.4, 0.9), (0.9, 0.9)] {
                let r =
                    egui::Rect::from_min_size(center + egui::vec2(dx, dy), egui::vec2(5.5, 5.5));
                painter.rect_stroke(r, 1.6, s, egui::StrokeKind::Inside);
            }
        }
        SideIcon::Search => {
            painter.circle_stroke(p(-1.4, -1.4), 4.7, s);
            painter.line_segment([p(2.2, 2.2), p(6.4, 6.4)], s);
        }
        SideIcon::Broom => {
            painter.line_segment(
                [p(5.8, -6.4), p(0.9, -1.3)],
                egui::Stroke::new(1.8_f32, color),
            );
            painter.add(egui::Shape::convex_polygon(
                vec![p(0.2, -1.7), p(1.9, 0.0), p(-2.6, 5.8), p(-6.0, 2.3)],
                color,
                egui::Stroke::NONE,
            ));
        }
        SideIcon::Bolt => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(1.5, -7.2), p(-4.2, 0.5), p(-0.5, 0.5), p(0.4, -0.6)],
                color,
                egui::Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                vec![p(-0.5, 0.5), p(-1.4, 7.2), p(4.2, -0.5), p(0.4, -0.6)],
                color,
                egui::Stroke::NONE,
            ));
        }
        SideIcon::Calendar => {
            let body = egui::Rect::from_min_max(p(-6.6, -5.2), p(6.6, 6.6));
            painter.rect_stroke(body, 2.0, s, egui::StrokeKind::Inside);
            painter.line_segment([p(-6.6, -2.1), p(6.6, -2.1)], s);
            painter.line_segment(
                [p(-3.2, -7.2), p(-3.2, -4.6)],
                egui::Stroke::new(1.8_f32, color),
            );
            painter.line_segment(
                [p(3.2, -7.2), p(3.2, -4.6)],
                egui::Stroke::new(1.8_f32, color),
            );
            for (x, y) in [
                (-2.6, 0.7),
                (0.0, 0.7),
                (2.6, 0.7),
                (-2.6, 3.5),
                (0.0, 3.5),
                (2.6, 3.5),
            ] {
                painter.circle_filled(p(x, y), 0.95, color);
            }
        }
        SideIcon::Gear => {
            painter.circle_stroke(center, 4.9, s);
            painter.circle_stroke(center, 1.8, s);
            for i in 0..8 {
                let a = i as f32 / 8.0 * std::f32::consts::TAU;
                let dir = egui::vec2(a.cos(), a.sin());
                painter.line_segment(
                    [center + dir * 4.6, center + dir * 6.9],
                    egui::Stroke::new(2.0_f32, color),
                );
            }
        }
        SideIcon::Tools => {
            painter.line_segment(
                [p(-5.8, 5.8), p(0.9, -1.0)],
                egui::Stroke::new(2.0_f32, color),
            );
            let jaw_center = p(2.9, -3.0);
            let radius = 2.6_f32;
            let half_gap = 0.55_f32;
            let start = -std::f32::consts::FRAC_PI_4 + half_gap;
            let end = start + std::f32::consts::TAU - half_gap * 2.0;
            let mut arc = Vec::with_capacity(19);
            for i in 0..=18 {
                let a = start + (end - start) * i as f32 / 18.0;
                arc.push(jaw_center + egui::vec2(a.cos() * radius, a.sin() * radius));
            }
            painter.add(egui::Shape::line(arc, egui::Stroke::new(1.7_f32, color)));
        }
        SideIcon::Startup => {
            painter.circle_stroke(center, 6.8, s);
            painter.line_segment([p(0.0, 3.2), p(0.0, -3.4)], s);
            painter.add(egui::Shape::line(
                vec![p(-2.6, -0.8), p(0.0, -3.4), p(2.6, -0.8)],
                s,
            ));
        }
        SideIcon::Sliders => {
            for (y, knob_x) in [(-4.6, -2.4), (0.0, 2.6), (4.6, -0.7)] {
                painter.line_segment([p(-7.0, y), p(7.0, y)], s);
                painter.circle_filled(p(knob_x, y), 2.0, color);
            }
        }
        SideIcon::Globe => {
            painter.circle_stroke(center, 6.6, s);
            painter.line_segment([p(-6.6, 0.0), p(6.6, 0.0)], s);
            let mut meridian = Vec::new();
            for i in 0..=24 {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                meridian.push(p(a.sin() * 3.0, -a.cos() * 6.6));
            }
            painter.add(egui::Shape::line(meridian, s));
        }
    }
}

/// Градиентная синяя плитка логотипа с белой «метёлкой».
fn paint_brand_tile(painter: &egui::Painter, rect: egui::Rect) {
    let radius = (rect.width() * 0.28).min(11.0);
    painter.rect_filled(rect, radius, egui::Color32::from_rgb(37, 111, 245));
    let sheen = egui::Rect::from_min_max(
        rect.min + egui::vec2(1.5, 1.5),
        egui::pos2(rect.right() - 1.5, rect.center().y + rect.height() * 0.11),
    );
    painter.rect_filled(
        sheen,
        (radius - 1.5).max(0.0),
        egui::Color32::from_rgba_unmultiplied(140, 205, 255, 46),
    );
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(
            1.0_f32,
            egui::Color32::from_rgba_unmultiplied(160, 210, 255, 110),
        ),
        egui::StrokeKind::Inside,
    );
    let center = rect.center();
    let k = rect.width() / 34.0;
    let p = |x: f32, y: f32| center + egui::vec2(x * k, y * k);
    let white = egui::Color32::WHITE;
    painter.line_segment(
        [p(5.2, -6.2), p(-1.0, 1.0)],
        egui::Stroke::new(2.0_f32 * k, white),
    );
    painter.add(egui::Shape::convex_polygon(
        vec![p(-1.2, 1.0), p(1.3, 3.2), p(-2.4, 6.8), p(-6.4, 4.3)],
        white,
        egui::Stroke::NONE,
    ));
    painter.line_segment(
        [p(-4.2, 4.0), p(-1.4, 5.6)],
        egui::Stroke::new(1.0_f32 * k, egui::Color32::from_rgb(37, 111, 245)),
    );
}

/// Название языка в текущем интерфейсе (для выпадающего списка).
fn language_display_name(language: UiLanguage) -> String {
    match language {
        UiLanguage::Ru => i18n::tr("Русский"),
        UiLanguage::En => i18n::tr("Английский"),
    }
}

/// Подпись варианта в списке выбора языка: «Авто (Русский)», «Русский», «Английский».
fn language_display_choice(setting: LanguageSetting, detected: UiLanguage) -> String {
    match setting {
        LanguageSetting::Auto => {
            format!("{} ({})", i18n::tr("Авто"), language_display_name(detected))
        }
        LanguageSetting::Ru => language_display_name(UiLanguage::Ru),
        LanguageSetting::En => language_display_name(UiLanguage::En),
    }
}

/// Действие, которое требует подтверждения пользователя перед удалением/изменением.
#[derive(Clone)]
enum ConfirmAction {
    CleanAll,
    CleanQuick,
    CleanSelected,
    Optimize,
    EmptyRecycleBin,
    Uninstall {
        app: InstalledApp,
        with_leftovers: bool,
        quiet: bool,
    },
    RemoveOrphanEntry {
        app: InstalledApp,
    },
    ContextMenuToggle {
        entry: borrowed::ContextMenuEntry,
        disable: bool,
    },
    FlushArp,
    StartupRemove(StartupItem),
    StartupSetEnabled {
        item: StartupItem,
        enabled: bool,
    },
    StartupEndTask {
        item: StartupItem,
        image: String,
    },
    LeftoversHigh {
        count: usize,
    },
    PruneBackups {
        remove_count: usize,
    },
    ToolsDelete {
        count: usize,
        bytes: u64,
    },
    TweakChange {
        tweak_id: String,
        apply: bool,
    },
    CustomFoldersClean {
        folders: usize,
    },
    PathCleanup {
        bad_count: usize,
    },
    RestorePoint,
}

/// Текст и оформление окна подтверждения.
struct ConfirmInfo {
    title: String,
    body: String,
    importance: String,
    importance_color: egui::Color32,
    confirm_label: String,
    confirm_fill: egui::Color32,
    confirm_text_color: egui::Color32,
    blocked_reason: Option<String>,
}

/// Отображаемое значение пути правил, когда используются встроенные правила.
fn embedded_rules_sentinel() -> String {
    i18n::tr("(встроено в .exe)")
}

/// Проверяет, что в поле пути указаны встроенные правила (в любой локализации).
fn is_embedded_rules_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed == "(встроено в .exe)"
        || trimmed == i18n::tr_for(UiLanguage::En, "(встроено в .exe)")
}

/// Начальный статус в строке состояния: свободно/всего на системном диске
/// и число загруженных правил. Если диск недоступен — короткий вариант.
fn ready_status(rule_count: usize) -> String {
    let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let disk_root = format!("{}\\", system_drive.trim_end_matches('\\'));
    match system::disk_space(&disk_root) {
        Some((free, total)) => crate::trf!(
            "Готово к работе. Свободно {} из {} на {}  •  Загружено {} правил очистки.",
            cleaner::format_bytes(free),
            cleaner::format_bytes(total),
            system_drive,
            rule_count
        ),
        None => crate::trf!(
            "Готово к работе. Загружено {count} правил очистки.",
            count = rule_count
        ),
    }
}

/// Человекочитаемое название категории правил для текущего языка.
fn rule_category_display(category: &str) -> String {
    match category {
        "all" => i18n::tr("Все"),
        "system" => i18n::tr("Система"),
        "apps" => i18n::tr("Приложения"),
        "browser" => i18n::tr("Браузеры"),
        "gpu-cache" => i18n::tr("Кэш GPU"),
        "gaming" => i18n::tr("Игры"),
        other => other.to_string(),
    }
}

/// Ищет `rules.json` сначала в текущей папке, затем рядом с `.exe`.
fn find_default_rules_path() -> PathBuf {
    let cwd = PathBuf::from("rules.json");
    if cwd.exists() {
        return cwd;
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join("rules.json");
        if beside.exists() {
            return beside;
        }
    }
    cwd
}

enum CleanEvent {
    Progress {
        text: String,
        done: usize,
        total: usize,
    },
    Done {
        report: CleanReport,
        cancelled: bool,
    },
}

struct UninstallEvent {
    app_name: String,
    publisher: String,
    install_location: String,
    scan_leftovers: bool,
    still_installed: bool,
    error: Option<String>,
}

struct LeftoversEvent {
    items: Vec<LeftoverItem>,
    log: Vec<String>,
    status: String,
    switch_tab: bool,
}

enum ToolsEvent {
    Progress(String),
    ScanDone(ToolScanResult),
    DeleteDone(ToolDeleteOutcome),
}

enum CustomCleanEvent {
    Progress(String),
    Done {
        report: CustomReport,
        cancelled: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppDetailsTab {
    Overview,
    Registry,
    FileSignature,
}

struct AppDetailsState {
    app: InstalledApp,
    key: String,
    tab: AppDetailsTab,
    note: String,
    rating: u8,
    registry_values: Vec<(String, String)>,
    file_path: Option<PathBuf>,
    file_details: Option<borrowed::FileDetails>,
    signature: Option<borrowed::SignatureInfo>,
    signature_busy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BorrowedKind {
    Smart,
    Diagnostics,
    AppSpace,
    Signature,
    Network,
    WinRe,
}

enum BorrowedEvent {
    Smart(Result<Vec<borrowed::SmartDisk>, String>),
    Diagnostics(Result<(PathBuf, borrowed::DiagnosticsSummary), String>),
    AppSpace(Vec<borrowed::AppSpaceEntry>),
    Signature {
        app_key: String,
        info: borrowed::SignatureInfo,
    },
    Network(borrowed::NetworkInfo),
    WinRe(borrowed::WinReInfo),
}

struct BorrowedPending {
    kind: BorrowedKind,
    rx: Receiver<BorrowedEvent>,
}

pub struct CleanerApp {
    tab: Tab,
    status: String,
    is_admin: bool,
    simple_mode: bool,
    language_setting: LanguageSetting,
    theme: ThemeSetting,
    liquid_glass: bool,
    glass_applied: Option<bool>,
    // Сезонный и новогодний виджеты: дата и время берутся с локальных часов ПК.
    seasonal_widget: bool,
    newyear_widget: bool,
    season_checked_unix: u64,
    season_now: Option<extras::LocalDateTime>,

    // Очистка
    rules_path: String,
    rules_file: Option<RulesFile>,
    selected_rules: HashSet<String>,
    category_filter: String,
    clean_report: Option<CleanReport>,
    clean_rx: Option<Receiver<CleanEvent>>,
    clean_busy: bool,
    clean_progress: String,
    clean_done: usize,
    clean_total: usize,
    clean_cancel: Arc<AtomicBool>,
    clean_cancelled: bool,
    clean_is_optimize: bool,
    optimization_dns_msg: String,
    clean_history: CleanHistory,

    // Программы
    apps_list: Vec<InstalledApp>,
    apps_search: String,
    include_system: bool,
    uninstall_rx: Option<Receiver<UninstallEvent>>,
    uninstalling_name: Option<String>,

    // Остатки
    leftover_name: String,
    leftover_publisher: String,
    leftover_min_conf: ConfidenceLevel,
    leftover_items: Vec<LeftoverItem>,
    leftover_log: Vec<String>,
    leftovers_rx: Option<Receiver<LeftoversEvent>>,
    leftovers_busy: bool,

    // Автозагрузка
    startup_items: Vec<StartupItem>,
    startup_search: String,
    startup_log: Vec<String>,

    // Инструменты (из czkawka): дубликаты, большие/пустые файлы, пустые папки
    tools_mode: ToolMode,
    tools_folder: String,
    tools_dup_min_mb: String,
    tools_big_min_mb: String,
    tools_rx: Option<Receiver<ToolsEvent>>,
    tools_busy: bool,
    tools_busy_is_delete: bool,
    tools_progress: String,
    tools_cancel: Arc<AtomicBool>,
    tools_result: Option<ToolScanResult>,
    tools_selected: HashSet<PathBuf>,
    tools_log: Vec<String>,

    // Твики Windows (идеи из winutil и MakuTweaker)
    tweaks_state: TweakState,
    tweaks_log: Vec<String>,
    tweaks_category: String,
    battery_report_path: Option<PathBuf>,

    // Дополнительные возможности: статистика Корзины, чеки, история диска,
    // сведения о системе, процессы, точка восстановления, PATH, свои папки.
    recycle_info: extras::RecycleBinInfo,
    recycle_rx: Option<Receiver<extras::RecycleBinInfo>>,
    latest_receipt: Option<(PathBuf, extras::CleanupReceipt)>,
    storage_history: Vec<extras::StorageSnapshot>,
    system_info: extras::SystemInfo,
    top_processes: Vec<extras::ProcessMem>,
    processes_rx: Option<Receiver<Vec<extras::ProcessMem>>>,
    restore_rx: Option<Receiver<Result<String, String>>>,
    custom_folders: Vec<String>,
    excluded_folders: Vec<String>,
    custom_folder_input: String,
    exclusion_input: String,
    custom_report: Option<CustomReport>,
    custom_rx: Option<Receiver<CustomCleanEvent>>,
    custom_busy: bool,
    custom_cancelled: bool,
    custom_progress: String,
    custom_cancel: Arc<AtomicBool>,
    path_audit: Option<extras::PathAudit>,
    rule_search: String,
    apps_filter_kind: String,
    apps_only_orphaned: bool,
    tools_old_days: String,

    // Возможности из BCUninstaller/Kudu: заметки и оценки программ, свойства,
    // подпись, контекстное меню, среда разработки, сеть, монитор, диски,
    // S.M.A.R.T., WinRE, кэши приложений, аудит реестра, диагностика.
    app_notes: HashMap<String, String>,
    app_ratings: HashMap<String, u8>,
    apps_filter_arch: String,
    app_details: Option<AppDetailsState>,
    borrowed_rx: Vec<BorrowedPending>,
    borrowed_loaded: bool,
    perf_sample: borrowed::PerfSample,
    drives: Vec<borrowed::DriveInfo>,
    smart_disks: Option<Result<Vec<borrowed::SmartDisk>, String>>,
    smart_busy: bool,
    winre_info: Option<borrowed::WinReInfo>,
    winre_busy: bool,
    blockers: Vec<borrowed::RunningBlocker>,
    context_entries: Vec<borrowed::ContextMenuEntry>,
    dev_env: Vec<borrowed::DevEnvVar>,
    network_info: Option<borrowed::NetworkInfo>,
    network_busy: bool,
    app_space: Vec<borrowed::AppSpaceEntry>,
    app_space_busy: bool,
    app_space_scanned: bool,
    registry_issues: Vec<borrowed::RegistryIssue>,
    diagnostics_summary: Option<borrowed::DiagnosticsSummary>,
    diag_busy: bool,

    // Подтверждение опасных действий
    pending_confirm: Option<ConfirmAction>,
}

impl Default for CleanerApp {
    fn default() -> Self {
        let app_settings = settings::load();
        // Сначала применяем язык (авто по языку Windows или ручной выбор),
        // чтобы все стартовые сообщения сразу были на нужном языке.
        i18n::init(app_settings.language);
        set_glass_mode(app_settings.liquid_glass);
        let rules_buf = find_default_rules_path();
        let mut rules_path = if rules_buf.exists() {
            rules_buf.to_string_lossy().into_owned()
        } else {
            embedded_rules_sentinel()
        };
        let mut selected_rules = HashSet::new();
        let is_admin = apps::is_admin();

        let loaded = if rules_buf.exists() {
            match cleaner::load_rules(&rules_buf) {
                Ok(r) => Ok(r),
                Err(external_err) => {
                    // Внешний rules.json оказался битым — не оставляем пользователя без правил.
                    rules_path = embedded_rules_sentinel();
                    cleaner::load_embedded_rules().map_err(|embedded_err| {
                        crate::trf!("{external_err}; встроенные правила: {embedded_err}")
                    })
                }
            }
        } else {
            cleaner::load_embedded_rules()
        };

        let (rules_file, status) = match loaded {
            Ok(r) => {
                for rule in &r.rules {
                    selected_rules.insert(rule.id.clone());
                }
                let count = r.rules.len();
                (Some(r), ready_status(count))
            }
            Err(e) => (None, crate::trf!("Не удалось загрузить правила: {e}")),
        };

        let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let disk_root = format!("{}\\", system_drive.trim_end_matches('\\'));
        let storage_history = match system::disk_space(&disk_root) {
            Some((free, total)) => extras::record_storage_snapshot(free, total),
            None => extras::load_storage_history(),
        };

        let mut app = Self {
            tab: Tab::Dashboard,
            status,
            is_admin,
            simple_mode: app_settings.simple_mode,
            language_setting: app_settings.language,
            theme: app_settings.theme,
            liquid_glass: app_settings.liquid_glass,
            glass_applied: None,
            seasonal_widget: app_settings.seasonal_widget,
            newyear_widget: app_settings.newyear_widget,
            season_checked_unix: 0,
            season_now: extras::local_now(),
            rules_path,
            rules_file,
            selected_rules,
            category_filter: "all".to_string(),
            clean_report: None,
            clean_rx: None,
            clean_busy: false,
            clean_progress: String::new(),
            clean_done: 0,
            clean_total: 0,
            clean_cancel: Arc::new(AtomicBool::new(false)),
            clean_cancelled: false,
            clean_is_optimize: false,
            optimization_dns_msg: String::new(),
            clean_history: history::load(),
            apps_list: Vec::new(),
            apps_search: String::new(),
            include_system: app_settings.include_system,
            uninstall_rx: None,
            uninstalling_name: None,
            leftover_name: String::new(),
            leftover_publisher: String::new(),
            leftover_min_conf: ConfidenceLevel::Low,
            leftover_items: Vec::new(),
            leftover_log: Vec::new(),
            leftovers_rx: None,
            leftovers_busy: false,
            startup_items: Vec::new(),
            startup_search: String::new(),
            startup_log: Vec::new(),
            tools_mode: ToolMode::Duplicates,
            tools_folder: tools::default_folder(),
            tools_dup_min_mb: "1".to_string(),
            tools_big_min_mb: "100".to_string(),
            tools_rx: None,
            tools_busy: false,
            tools_busy_is_delete: false,
            tools_progress: String::new(),
            tools_cancel: Arc::new(AtomicBool::new(false)),
            tools_result: None,
            tools_selected: HashSet::new(),
            tools_log: Vec::new(),
            tweaks_state: tweaks::load_state(),
            tweaks_log: Vec::new(),
            tweaks_category: "Все".to_string(),
            battery_report_path: None,
            recycle_info: extras::RecycleBinInfo::default(),
            recycle_rx: None,
            latest_receipt: extras::load_latest_receipt(),
            storage_history,
            system_info: extras::system_info(),
            top_processes: Vec::new(),
            processes_rx: None,
            restore_rx: None,
            custom_folders: app_settings.custom_folders.clone(),
            excluded_folders: app_settings.excluded_folders.clone(),
            custom_folder_input: String::new(),
            exclusion_input: String::new(),
            custom_report: None,
            custom_rx: None,
            custom_busy: false,
            custom_cancelled: false,
            custom_progress: String::new(),
            custom_cancel: Arc::new(AtomicBool::new(false)),
            path_audit: None,
            rule_search: String::new(),
            apps_filter_kind: "all".to_string(),
            apps_only_orphaned: false,
            tools_old_days: "30".to_string(),
            app_notes: borrowed::load_app_notes(),
            app_ratings: borrowed::load_app_ratings(),
            apps_filter_arch: "all".to_string(),
            app_details: None,
            borrowed_rx: Vec::new(),
            borrowed_loaded: false,
            perf_sample: borrowed::perf_sample(),
            drives: borrowed::list_drives(),
            smart_disks: None,
            smart_busy: false,
            winre_info: None,
            winre_busy: false,
            blockers: Vec::new(),
            context_entries: Vec::new(),
            dev_env: Vec::new(),
            network_info: None,
            network_busy: false,
            app_space: Vec::new(),
            app_space_busy: false,
            app_space_scanned: false,
            registry_issues: Vec::new(),
            diagnostics_summary: None,
            diag_busy: false,
            pending_confirm: None,
        };
        // Статистика Корзины (SHQueryRecycleBinW) может считаться очень долго,
        // поэтому опрашиваем её в фоне: окно открывается сразу, а карточка
        // обновится, как только придёт ответ.
        app.refresh_recycle_info_async();
        app
    }
}

impl CleanerApp {
    fn build_selected_rules_file(&self) -> Option<RulesFile> {
        let rf = self.rules_file.as_ref()?;
        let rules = rf
            .rules
            .iter()
            .filter(|r| self.selected_rules.contains(&r.id))
            .map(|r| cleaner::CleanRule {
                id: r.id.clone(),
                name: r.name.clone(),
                category: r.category.clone(),
                paths: r.paths.clone(),
                description: r.description.clone(),
            })
            .collect();
        Some(RulesFile { rules })
    }

    fn select_all_rules(&mut self) {
        if let Some(rf) = &self.rules_file {
            self.selected_rules = rf.rules.iter().map(|r| r.id.clone()).collect();
        }
    }

    /// Быстрый набор правил: только системный мусор и кэши GPU (без программ и браузеров).
    fn select_quick_rules(&mut self) {
        if let Some(rf) = &self.rules_file {
            self.selected_rules = rf
                .rules
                .iter()
                .filter(|r| r.category == "system" || r.category == "gpu-cache")
                .map(|r| r.id.clone())
                .collect();
        }
    }

    /// Сохраняет пользовательские настройки (режим интерфейса, язык, стекло и системные компоненты).
    fn save_settings(&self) {
        let s = settings::AppSettings {
            simple_mode: self.simple_mode,
            include_system: self.include_system,
            language: self.language_setting,
            theme: self.theme,
            liquid_glass: self.liquid_glass,
            seasonal_widget: self.seasonal_widget,
            newyear_widget: self.newyear_widget,
            custom_folders: self.custom_folders.clone(),
            excluded_folders: self.excluded_folders.clone(),
        };
        let _ = settings::save(&s);
    }

    /// Переключает язык интерфейса и обновляет зависящие от языка данные.
    fn switch_theme(&mut self, ctx: &egui::Context, theme: ThemeSetting) {
        if self.theme == theme {
            return;
        }
        self.theme = theme;
        set_theme(theme);
        apply_win11_style(ctx, self.liquid_glass);
        self.save_settings();
        ctx.request_repaint();
    }

    fn switch_language(&mut self, ctx: &egui::Context, setting: LanguageSetting) {
        if self.language_setting == setting {
            return;
        }
        self.language_setting = setting;
        let resolved = i18n::init(setting);
        self.save_settings();
        if self.rules_path.trim().is_empty() || is_embedded_rules_path(&self.rules_path) {
            self.rules_path = embedded_rules_sentinel();
        }

        // Сообщения/журналы и ленивые списки могли быть созданы на старом языке —
        // обновляем их, чтобы интерфейс полностью переключился без перезапуска.
        self.clean_progress.clear();
        self.optimization_dns_msg.clear();
        self.leftover_items.clear();
        self.leftover_log.clear();
        self.tools_result = None;
        self.tools_selected.clear();
        self.tools_log.clear();
        self.tools_progress.clear();
        self.tweaks_log.clear();
        self.tweaks_category = "Все".to_string();
        self.tweaks_state = tweaks::load_state();
        if !self.startup_items.is_empty() {
            self.startup_items = startup::list_startup_items();
        }
        self.startup_log.clear();
        self.status = crate::trf!(
            "Язык интерфейса переключён: {}. Загружено правил: {}.",
            language_display_name(resolved),
            self.rules_file.as_ref().map(|r| r.rules.len()).unwrap_or(0)
        );
        ctx.request_repaint();
    }

    /// Включает/выключает прозрачный режим Liquid Glass и применяет стиль.
    fn switch_glass(&mut self, ctx: &egui::Context, enabled: bool) {
        if self.liquid_glass == enabled {
            return;
        }
        self.liquid_glass = enabled;
        set_glass_mode(enabled);
        self.glass_applied = None;
        apply_win11_style(ctx, enabled);
        self.save_settings();
        self.status = if enabled {
            i18n::tr("Liquid Glass включён: прозрачное меню.")
        } else {
            i18n::tr("Liquid Glass выключен: обычное меню.")
        };
        ctx.request_repaint();
    }

    /// Создаёт локальную резервную копию файла настроек.
    fn open_settings_backups(&mut self) {
        let dir = leftovers::data_dir().join("settings_backups");
        let result = fs::create_dir_all(&dir).and_then(|_| {
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map(|_| ())
        });
        if let Err(err) = result {
            self.status = format!(
                "{}: {err}",
                i18n::tr("Не удалось открыть папку резервных копий")
            );
        }
    }
    fn backup_settings(&mut self) {
        let source = settings::settings_path();
        let backup_dir = leftovers::data_dir().join("settings_backups");
        let result = (|| {
            fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
            let target = backup_dir.join(format!("settings_{}.json", extras::now_unix()));
            fs::copy(&source, &target).map_err(|e| e.to_string())?;
            Ok::<_, String>(target)
        })();
        self.status = match result {
            Ok(path) => format!(
                "{}: {}",
                i18n::tr("Резервная копия настроек создана"),
                path.display()
            ),
            Err(err) => format!(
                "{}: {err}",
                i18n::tr("Не удалось создать резервную копию настроек")
            ),
        };
    }
    fn check_power_plan(&mut self) {
        self.status = match system::active_power_plan() {
            Ok(plan) => format!("{}: {plan}", i18n::tr("Активный план питания")),
            Err(err) => err,
        };
    }
    fn check_windows_health(&mut self) {
        self.status = match system::check_windows_health() {
            Ok(result) => format!(
                "{}: {result}",
                i18n::tr("Проверка целостности Windows завершена")
            ),
            Err(err) => err,
        };
    }
    fn verify_system_files(&mut self) {
        self.status = match system::verify_system_files() {
            Ok(result) => format!(
                "{}: {result}",
                i18n::tr("Проверка системных файлов завершена")
            ),
            Err(err) => err,
        };
    }
    /// Возвращает настройки интерфейса к безопасным значениям по умолчанию.
    fn reset_interface_settings(&mut self, ctx: &egui::Context) {
        self.simple_mode = true;
        self.language_setting = LanguageSetting::Auto;
        self.theme = ThemeSetting::Dark;
        self.liquid_glass = true;
        set_theme(self.theme);
        apply_win11_style(ctx, self.liquid_glass);
        self.save_settings();
        self.status = i18n::tr("Настройки интерфейса сброшены.").to_string();
        ctx.request_repaint();
    }
    /// Включает/выключает новогодний виджет на главной и сохраняет настройку.
    fn switch_newyear_widget(&mut self, ctx: &egui::Context, enabled: bool) {
        if self.newyear_widget == enabled {
            return;
        }
        self.newyear_widget = enabled;
        self.season_checked_unix = 0;
        if enabled {
            self.season_now = extras::local_now();
        }
        self.save_settings();
        self.status = if enabled {
            i18n::tr("Новогодний виджет включён.").to_string()
        } else {
            i18n::tr("Новогодний виджет выключен.").to_string()
        };
        ctx.request_repaint();
    }

    /// Подгружает данные вкладки при первом переходе на неё.
    fn ensure_tab_data(&mut self, tab: Tab) {
        match tab {
            Tab::Apps if self.apps_list.is_empty() => {
                self.apps_list = apps::list_installed_apps(self.include_system);
                self.status = crate::trf!("Найдено программ: {}", self.apps_list.len());
            }
            Tab::Startup if self.startup_items.is_empty() => {
                self.startup_items = startup::list_startup_items();
                self.status = crate::trf!("В автозагрузке найдено: {}", self.startup_items.len());
            }
            Tab::Tweaks => {
                self.tweaks_state = tweaks::load_state();
            }
            _ => {}
        }
    }

    /// Запускает сканирование или очистку в фоновом потоке, чтобы окно не зависало.
    fn start_clean(&mut self, apply: bool) {
        self.start_clean_with_mode(apply, false);
    }

    /// Запускает очистку в фоне; при `optimize = true` включает режим оптимизации:
    /// быстрые правила (system + gpu-cache), пустые папки и сброс DNS-кэша.
    fn start_clean_with_mode(&mut self, apply: bool, optimize: bool) {
        if self.clean_busy {
            return;
        }
        let optimize = optimize && apply;
        let Some(selected) = self.build_selected_rules_file() else {
            self.status = i18n::tr("Сначала загрузи корректный файл rules.json").to_string();
            return;
        };
        if selected.rules.is_empty() {
            self.status = i18n::tr("Не выбрано ни одного правила очистки.").to_string();
            return;
        }
        self.clean_cancel.store(false, Ordering::SeqCst);
        self.clean_cancelled = false;
        self.clean_is_optimize = optimize;
        self.optimization_dns_msg.clear();
        let cancel = Arc::clone(&self.clean_cancel);
        let excluded = self.excluded_folders.clone();
        let rule_count = selected.rules.len();
        let (tx, rx) = mpsc::channel();
        self.clean_rx = Some(rx);
        self.clean_busy = true;
        self.clean_progress = format!("0 / {rule_count}");
        self.clean_done = 0;
        self.clean_total = rule_count;
        self.status = if optimize {
            crate::trf!("Оптимизация ПК: запущено правил — {rule_count}...")
        } else if apply {
            crate::trf!("Очистка всего ПК: запущено правил — {rule_count}...")
        } else {
            crate::trf!("Сканирование всего ПК: запущено правил — {rule_count}...")
        };

        thread::spawn(move || {
            let (report, cancelled) = cleaner::run_clean_with_progress_cancel_ex(
                &selected,
                apply,
                &excluded,
                |done, total, rule_report| {
                    let _ = tx.send(CleanEvent::Progress {
                        text: crate::trf!(
                            "{}: найдено {} файлов",
                            rule_report.name,
                            rule_report.files_found
                        ),
                        done,
                        total,
                    });
                },
                Some(cancel.as_ref()),
            );
            let _ = tx.send(CleanEvent::Done { report, cancelled });
        });
    }

    fn poll_clean_events(&mut self, ctx: &egui::Context) {
        let mut progress_updates: Vec<(String, usize, usize)> = Vec::new();
        let mut done: Option<(CleanReport, bool)> = None;
        let mut disconnected = false;

        if let Some(rx) = &self.clean_rx {
            loop {
                match rx.try_recv() {
                    Ok(CleanEvent::Progress {
                        text,
                        done: rule_done,
                        total,
                    }) => progress_updates.push((text, rule_done, total)),
                    Ok(CleanEvent::Done { report, cancelled }) => {
                        done = Some((report, cancelled));
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        } else {
            return;
        }

        if let Some((last_text, rule_done, total)) = progress_updates.last() {
            self.clean_progress = last_text.clone();
            self.clean_done = *rule_done;
            self.clean_total = *total;
            self.status = if self.clean_is_optimize {
                crate::trf!("Идёт оптимизация ({rule_done}/{total}): {last_text}")
            } else {
                crate::trf!("Идёт обработка ({rule_done}/{total}): {last_text}")
            };
        }

        if let Some((report, cancelled)) = done {
            self.clean_rx = None;
            self.clean_busy = false;
            self.clean_cancelled = cancelled;
            let is_optimize = self.clean_is_optimize && report.mode == "apply";
            let mut dns_msg = String::new();
            if is_optimize {
                dns_msg = if cancelled {
                    i18n::tr("Сброс DNS-кэша пропущен (операция остановлена).").to_string()
                } else {
                    match system::flush_dns() {
                        Ok(msg) => msg,
                        Err(err) => crate::trf!("DNS-кэш не сброшен: {err}"),
                    }
                };
                self.optimization_dns_msg = dns_msg.clone();
            }
            if report.mode == "apply" {
                if is_optimize {
                    if cancelled {
                        self.status = crate::trf!(
                            "Оптимизация остановлена: в Корзину отправлено {} файлов ({}), удалено пустых папок: {}. Занято/пропущено: {}. {dns_msg}",
                            report.total_files_deleted,
                            cleaner::format_bytes(report.total_bytes_deleted),
                            report.total_dirs_deleted,
                            report.total_failed
                        );
                    } else {
                        self.status = crate::trf!(
                            "Оптимизация завершена: в Корзину отправлено {} файлов ({}), удалено пустых папок: {}. Занято/пропущено: {}. {dns_msg}",
                            report.total_files_deleted,
                            cleaner::format_bytes(report.total_bytes_deleted),
                            report.total_dirs_deleted,
                            report.total_failed
                        );
                    }
                } else if cancelled {
                    self.status = crate::trf!(
                        "Очистка остановлена: в Корзину отправлено {} файлов ({}), удалено пустых папок: {}. Занято/пропущено: {}.",
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed
                    );
                } else {
                    self.status = crate::trf!(
                        "Очистка ПК завершена: в Корзину отправлено {} файлов ({}), удалено пустых папок: {}. Занято/пропущено: {}.",
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed
                    );
                }
            } else if cancelled {
                self.status = crate::trf!(
                    "Сканирование остановлено: найдено {} файлов ({}). Ничего не удалено.",
                    report.total_files_found,
                    cleaner::format_bytes(report.total_bytes_found)
                );
            } else {
                self.status = crate::trf!(
                    "Сканирование завершено: найдено {} файлов ({}). Ничего не удалено.",
                    report.total_files_found,
                    cleaner::format_bytes(report.total_bytes_found)
                );
            }
            self.clean_report = Some(report);
            if self
                .clean_report
                .as_ref()
                .is_some_and(|r| r.mode == "apply")
                && let Some(report) = &self.clean_report
                && let Ok(updated) = history::record_apply(report)
            {
                self.clean_history = updated;
            }
            // Автоматически сохраняем последний отчёт рядом с папкой backups.
            if let Some(report) = &self.clean_report
                && let Ok(json) = serde_json::to_string_pretty(report)
            {
                let report_path = leftovers::data_dir().join("last_report.json");
                let _ = fs::write(report_path, json);
            }
            // Чек очистки и обновление статистики Корзины после реального запуска.
            if self
                .clean_report
                .as_ref()
                .is_some_and(|r| r.mode == "apply")
            {
                if let Some(report) = &self.clean_report {
                    let _ = extras::save_receipt_rules(report);
                }
                self.latest_receipt = extras::load_latest_receipt();
                self.refresh_recycle_info_async();
            }
            ctx.request_repaint();
        } else if disconnected {
            self.clean_rx = None;
            self.clean_busy = false;
            self.status = i18n::tr("Фоновая задача очистки была прервана.").to_string();
            ctx.request_repaint();
        }
    }

    /// Запускает проверку или очистку пользовательских папок (dry-run / в Корзину).
    fn start_custom_clean(&mut self, apply: bool) {
        if self.custom_busy || self.clean_busy {
            self.status = i18n::tr("Дождись завершения текущей операции очистки.").to_string();
            return;
        }
        if self.custom_folders.is_empty() {
            self.status =
                i18n::tr("Список пользовательских папок пуст — добавь папки в «Параметрах».")
                    .to_string();
            return;
        }
        let folders = self.custom_folders.clone();
        let excluded = self.excluded_folders.clone();
        self.custom_cancel.store(false, Ordering::SeqCst);
        self.custom_busy = true;
        self.custom_cancelled = false;
        self.custom_progress = if apply {
            crate::trf!("Очистка пользовательских папок: {} шт....", folders.len())
        } else {
            crate::trf!("Проверка пользовательских папок: {} шт....", folders.len())
        };
        self.status = self.custom_progress.clone();
        let cancel = Arc::clone(&self.custom_cancel);
        let (tx, rx) = mpsc::channel();
        self.custom_rx = Some(rx);
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let (report, cancelled) = cleaner::run_custom_folders_with_progress(
                &folders,
                apply,
                &excluded,
                move |msg| {
                    let _ = progress_tx.send(CustomCleanEvent::Progress(msg));
                },
                Some(cancel.as_ref()),
            );
            let _ = tx.send(CustomCleanEvent::Done { report, cancelled });
        });
    }

    /// Обрабатывает события фоновой очистки пользовательских папок.
    fn poll_custom_events(&mut self, ctx: &egui::Context) {
        if self.custom_rx.is_none() {
            return;
        }
        let mut progress: Option<String> = None;
        let mut done: Option<(CustomReport, bool)> = None;
        let mut disconnected = false;
        if let Some(rx) = &self.custom_rx {
            loop {
                match rx.try_recv() {
                    Ok(CustomCleanEvent::Progress(msg)) => progress = Some(msg),
                    Ok(CustomCleanEvent::Done { report, cancelled }) => {
                        done = Some((report, cancelled));
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if let Some(msg) = progress {
            self.custom_progress = msg.clone();
            self.status = msg;
        }
        if let Some((report, cancelled)) = done {
            self.custom_rx = None;
            self.custom_busy = false;
            self.custom_cancelled = cancelled;
            self.custom_progress.clear();
            let summary = if report.mode == "apply" {
                if cancelled {
                    crate::trf!(
                        "Очистка пользовательских папок остановлена: в Корзину — {} файлов ({}), пустых папок — {}, пропущено/занято — {}, исключено — {}.",
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed,
                        report.total_skipped_excluded
                    )
                } else {
                    crate::trf!(
                        "Пользовательские папки очищены: в Корзину — {} файлов ({}), пустых папок — {}, пропущено/занято — {}, исключено — {}.",
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed,
                        report.total_skipped_excluded
                    )
                }
            } else if cancelled {
                crate::trf!(
                    "Проверка пользовательских папок остановлена: найдено {} файлов ({}). Ничего не удалено.",
                    report.total_files_found,
                    cleaner::format_bytes(report.total_bytes_found)
                )
            } else {
                crate::trf!(
                    "Проверка пользовательских папок: найдено {} файлов ({}). Ничего не удалено.",
                    report.total_files_found,
                    cleaner::format_bytes(report.total_bytes_found)
                )
            };
            if report.mode == "apply" {
                let _ = extras::save_receipt_custom(&report);
                self.latest_receipt = extras::load_latest_receipt();
                self.recycle_info = extras::recycle_bin_info();
            }
            self.custom_report = Some(report);
            self.status = summary;
            ctx.request_repaint();
        } else if disconnected {
            self.custom_rx = None;
            self.custom_busy = false;
            self.custom_progress.clear();
            self.status = i18n::tr("Фоновая задача очистки пользовательских папок была прервана.")
                .to_string();
            ctx.request_repaint();
        }
    }

    /// Обрабатывает события списка процессов, точки восстановления и
    /// фонового подсчёта статистики Корзины.
    fn poll_extras_events(&mut self, ctx: &egui::Context) {
        let mut repaint = false;
        if let Some(rx) = &self.processes_rx {
            match rx.try_recv() {
                Ok(list) => {
                    self.top_processes = list;
                    self.processes_rx = None;
                    self.status = i18n::tr("Список процессов по памяти обновлён.").to_string();
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.processes_rx = None;
                    self.status = i18n::tr("Не удалось получить список процессов.").to_string();
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.restore_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.restore_rx = None;
                    match result {
                        Ok(msg) => self.status = msg,
                        Err(err) => self.status = err,
                    }
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.restore_rx = None;
                    self.status =
                        i18n::tr("Фоновая задача точки восстановления была прервана.").to_string();
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.recycle_rx {
            match rx.try_recv() {
                Ok(info) => {
                    self.recycle_info = info;
                    self.recycle_rx = None;
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.recycle_rx = None;
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if repaint {
            ctx.request_repaint();
        }
    }

    /// Обрабатывает результаты фоновых задач новых возможностей (S.M.A.R.T., WinRE,
    /// сеть, анализ кэшей, подпись файла, HTML-отчёт диагностики).
    fn poll_borrowed_events(&mut self, ctx: &egui::Context) {
        let pending = std::mem::take(&mut self.borrowed_rx);
        let mut keep = Vec::new();
        let mut repaint = false;
        for item in pending {
            match item.rx.try_recv() {
                Ok(ev) => {
                    self.handle_borrowed_event(ev);
                    repaint = true;
                }
                Err(mpsc::TryRecvError::Empty) => keep.push(item),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.handle_borrowed_disconnect(item.kind);
                    repaint = true;
                }
            }
        }
        self.borrowed_rx = keep;
        if repaint {
            ctx.request_repaint();
        }
    }

    fn handle_borrowed_event(&mut self, event: BorrowedEvent) {
        match event {
            BorrowedEvent::Smart(result) => {
                self.smart_busy = false;
                self.status = match &result {
                    Ok(disks) => crate::trf!(
                        "Проверка S.M.A.R.T. завершена: накопителей — {}.",
                        disks.len()
                    ),
                    Err(err) => err.clone(),
                };
                self.smart_disks = Some(result);
            }
            BorrowedEvent::Diagnostics(result) => {
                self.diag_busy = false;
                match result {
                    Ok((path, summary)) => {
                        self.status =
                            crate::trf!("HTML-отчёт диагностики сохранён: {}", path.display());
                        self.diagnostics_summary = Some(summary);
                    }
                    Err(err) => self.status = err,
                }
            }
            BorrowedEvent::AppSpace(entries) => {
                self.app_space_busy = false;
                self.app_space_scanned = true;
                let total: u64 = entries.iter().map(|e| e.bytes).sum();
                self.status = crate::trf!(
                    "Анализ кэшей завершён: групп — {}, суммарный размер — {}.",
                    entries.len(),
                    cleaner::format_bytes(total)
                );
                self.app_space = entries;
            }
            BorrowedEvent::Signature { app_key, info } => {
                if let Some(details) = &mut self.app_details
                    && details.key == app_key
                {
                    let label = borrowed::signature_status_label(&info.status);
                    details.signature = Some(info);
                    details.signature_busy = false;
                    self.status = crate::trf!("Проверка подписи: {label}");
                }
            }
            BorrowedEvent::Network(info) => {
                self.network_busy = false;
                if info.error.is_empty() {
                    self.status = i18n::tr("Сведения о сети и кэшах обновлены.").to_string();
                } else {
                    self.status = crate::trf!("Сеть проверена с замечаниями: {}", info.error);
                }
                self.network_info = Some(info);
            }
            BorrowedEvent::WinRe(info) => {
                self.winre_busy = false;
                if info.error.is_empty() || info.available {
                    self.status = i18n::tr("Сведения WinRE обновлены.").to_string();
                } else {
                    self.status = info.error.clone();
                }
                self.winre_info = Some(info);
            }
        }
    }

    fn handle_borrowed_disconnect(&mut self, kind: BorrowedKind) {
        match kind {
            BorrowedKind::Smart => {
                self.smart_busy = false;
                self.smart_disks = Some(Err(i18n::tr(
                    "Фоновая проверка S.M.A.R.T. была прервана.",
                )
                .to_string()));
            }
            BorrowedKind::Diagnostics => {
                self.diag_busy = false;
                self.status = i18n::tr("Фоновая подготовка HTML-отчёта диагностики была прервана.")
                    .to_string();
            }
            BorrowedKind::AppSpace => {
                self.app_space_busy = false;
                self.app_space_scanned = true;
                self.status = i18n::tr("Фоновый анализ кэшей был прерван.").to_string();
            }
            BorrowedKind::Signature => {
                if let Some(details) = &mut self.app_details {
                    details.signature_busy = false;
                    details.signature = Some(borrowed::SignatureInfo {
                        status: "Error".to_string(),
                        error: i18n::tr("Проверка подписи была прервана.").to_string(),
                        ..Default::default()
                    });
                }
            }
            BorrowedKind::Network => {
                self.network_busy = false;
                self.network_info = Some(borrowed::NetworkInfo {
                    error: i18n::tr("Чтение сетевых кэшей было прервано.").to_string(),
                    ..Default::default()
                });
            }
            BorrowedKind::WinRe => {
                self.winre_busy = false;
                self.winre_info = Some(borrowed::WinReInfo {
                    error: i18n::tr("Чтение сведений WinRE было прервано.").to_string(),
                    ..Default::default()
                });
            }
        }
    }

    fn spawn_borrowed<F>(&mut self, kind: BorrowedKind, task: F)
    where
        F: FnOnce() -> BorrowedEvent + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        self.borrowed_rx.push(BorrowedPending { kind, rx });
        thread::spawn(move || {
            let _ = tx.send(task());
        });
    }

    fn start_smart_check(&mut self) {
        if self.smart_busy {
            return;
        }
        self.smart_busy = true;
        self.status = i18n::tr("Проверяю состояние накопителей (S.M.A.R.T.)...").to_string();
        self.spawn_borrowed(BorrowedKind::Smart, || {
            BorrowedEvent::Smart(borrowed::disk_health())
        });
    }

    fn start_winre_check(&mut self) {
        if self.winre_busy {
            return;
        }
        self.winre_busy = true;
        self.status = i18n::tr("Читаю сведения о среде восстановления (WinRE)...").to_string();
        self.spawn_borrowed(BorrowedKind::WinRe, || {
            BorrowedEvent::WinRe(borrowed::winre_info())
        });
    }

    fn start_network_check(&mut self) {
        if self.network_busy {
            return;
        }
        self.network_busy = true;
        self.status = i18n::tr("Читаю DNS/ARP-кэши и профили Wi-Fi...").to_string();
        self.spawn_borrowed(BorrowedKind::Network, || {
            BorrowedEvent::Network(borrowed::network_info())
        });
    }

    fn start_diag_report(&mut self) {
        if self.diag_busy {
            return;
        }
        self.diag_busy = true;
        self.status = i18n::tr(
            "Собираю локальный HTML-отчёт диагностики (это может занять несколько секунд)...",
        )
        .to_string();
        self.spawn_borrowed(BorrowedKind::Diagnostics, || {
            BorrowedEvent::Diagnostics(borrowed::generate_diagnostics_report())
        });
    }

    fn start_app_space_scan(&mut self) {
        if self.app_space_busy {
            return;
        }
        self.app_space_busy = true;
        self.status = i18n::tr("Считаю размеры кэшей браузеров и приложений...").to_string();
        self.spawn_borrowed(BorrowedKind::AppSpace, || {
            BorrowedEvent::AppSpace(borrowed::app_space_analysis())
        });
    }

    fn spawn_signature_check(&mut self, app_key: String, path: PathBuf) {
        self.status = i18n::tr("Проверяю цифровую подпись файла...").to_string();
        self.spawn_borrowed(BorrowedKind::Signature, move || {
            let info = borrowed::check_authenticode(&path);
            BorrowedEvent::Signature { app_key, info }
        });
    }

    fn ensure_borrowed_data(&mut self) {
        if self.borrowed_loaded {
            return;
        }
        self.borrowed_loaded = true;
        self.drives = borrowed::list_drives();
        self.context_entries = borrowed::list_context_menu_entries();
        self.dev_env = borrowed::audit_dev_environment();
        self.registry_issues = borrowed::audit_registry_issues();
        self.blockers = borrowed::detect_cleaner_blockers();
        if self.network_info.is_none() && !self.network_busy {
            self.start_network_check();
        }
        if self.winre_info.is_none() && !self.winre_busy {
            self.start_winre_check();
        }
    }

    /// Запускает фоновый подсчёт статистики Корзины, чтобы не блокировать
    /// интерфейс: SHQueryRecycleBinW на больших или медленных дисках может
    /// занимать десятки секунд. Новый запрос заменяет предыдущий ожидающий.
    fn refresh_recycle_info_async(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.recycle_rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(extras::recycle_bin_info());
        });
    }

    fn refresh_processes(&mut self) {
        if self.processes_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.processes_rx = Some(rx);
        self.status = i18n::tr("Читаю список процессов...").to_string();
        thread::spawn(move || {
            let _ = tx.send(extras::top_memory_processes(12));
        });
    }

    fn start_restore_point(&mut self) {
        if self.restore_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.restore_rx = Some(rx);
        self.status = i18n::tr("Создаю точку восстановления Windows...").to_string();
        thread::spawn(move || {
            let res = extras::create_restore_point("Scrub: перед очисткой");
            let _ = tx.send(res);
        });
    }

    fn refresh_path_audit(&mut self) {
        match extras::audit_user_path() {
            Ok(audit) => {
                let bad = audit.problem_count();
                self.status = if bad == 0 {
                    i18n::tr("PATH пользователя в порядке: проблемных записей нет.").to_string()
                } else {
                    crate::trf!(
                        "PATH пользователя: записей — {}, проблемных — {}.",
                        audit.entries.len(),
                        bad
                    )
                };
                self.path_audit = Some(audit);
            }
            Err(err) => {
                self.path_audit = None;
                self.status = err;
            }
        }
    }

    fn start_uninstall(&mut self, app: &InstalledApp, scan_leftovers: bool, quiet: bool) {
        if let Some(reason) = apps::protection_reason(app) {
            self.status = crate::trf!("Удаление «{}» заблокировано: {reason}", app.display_name);
            return;
        }
        if self.uninstalling_name.is_some() {
            return;
        }
        let quiet_cmd = app.quiet_uninstall_string.trim();
        let use_quiet = quiet && !quiet_cmd.is_empty();
        let app_name = app.display_name.clone();
        let publisher = app.publisher.clone();
        let install_location = app.install_location.clone();
        let registry_key = app.registry_key.clone();
        let uninstall_cmd = if use_quiet {
            quiet_cmd.to_string()
        } else {
            app.uninstall_string.clone()
        };

        let (tx, rx) = mpsc::channel();
        self.uninstall_rx = Some(rx);
        self.uninstalling_name = Some(app_name.clone());
        self.status = if use_quiet {
            crate::trf!("Запущено тихое удаление «{app_name}»...")
        } else if scan_leftovers {
            crate::trf!(
                "Запущено удаление «{app_name}» — после завершения откроется поиск остатков..."
            )
        } else {
            crate::trf!("Запущен деинсталлятор «{app_name}»...")
        };

        thread::spawn(move || {
            let mut still_installed = false;
            let result = match apps::launch_uninstaller(&uninstall_cmd) {
                Ok(mut child) => {
                    let _ = child.wait();
                    // Деинсталлятор мог завершиться раньше фонового удаления (NSIS и т.п.):
                    // ждём до 10 секунд, пока запись Uninstall исчезнет из реестра.
                    if !registry_key.is_empty() {
                        for _ in 0..20 {
                            if !leftovers::registry_key_exists(&registry_key) {
                                break;
                            }
                            thread::sleep(std::time::Duration::from_millis(500));
                        }
                        still_installed = leftovers::registry_key_exists(&registry_key);
                    }
                    None
                }
                Err(err) => Some(err),
            };
            let _ = tx.send(UninstallEvent {
                app_name,
                publisher,
                install_location,
                scan_leftovers,
                still_installed,
                error: result,
            });
        });
    }

    fn poll_uninstall_events(&mut self) {
        let Some(rx) = &self.uninstall_rx else {
            return;
        };
        let Ok(ev) = rx.try_recv() else {
            return;
        };
        self.uninstall_rx = None;
        self.uninstalling_name = None;

        if let Some(err) = &ev.error {
            self.status = crate::trf!("Ошибка удаления «{}»: {err}", ev.app_name);
            return;
        }

        // Обновляем список программ после деинсталляции
        self.apps_list = apps::list_installed_apps(self.include_system);

        if ev.scan_leftovers {
            self.start_uninstall_leftovers_cleanup(ev);
        } else if ev.still_installed {
            self.status = crate::trf!(
                "Деинсталлятор «{}» завершился, но запись программы осталась в реестре (возможно, удаление отменено).",
                ev.app_name
            );
        } else {
            self.status = crate::trf!("Деинсталлятор «{}» завершил работу.", ev.app_name);
        }
    }

    /// Запускает поиск остатков в фоне, чтобы окно не замирало.
    fn start_leftover_scan(&mut self) {
        if self.leftovers_busy {
            return;
        }
        let name = self.leftover_name.trim().to_string();
        let publisher = {
            let p = self.leftover_publisher.trim();
            if p.is_empty() {
                None
            } else {
                Some(p.to_string())
            }
        };
        let min_conf = self.leftover_min_conf;
        let all_mode = name.is_empty() && publisher.is_none();
        let (tx, rx) = mpsc::channel();
        self.leftovers_rx = Some(rx);
        self.leftovers_busy = true;
        self.leftover_log.clear();
        self.status = if all_mode {
            i18n::tr("Ищу остатки всех программ на диске и в реестре...").to_string()
        } else {
            i18n::tr("Ищу остатки на диске и в реестре...").to_string()
        };
        thread::spawn(move || {
            let items = leftovers::find_leftovers_auto(&name, publisher.as_deref(), min_conf);
            let status = if all_mode {
                crate::trf!(
                    "Найдено остатков всех программ: {}. Проверь пути; ничего не удалено.",
                    items.len()
                )
            } else {
                crate::trf!("Найдено позиций: {}. Ничего не удалено.", items.len())
            };
            let _ = tx.send(LeftoversEvent {
                items,
                log: Vec::new(),
                status,
                switch_tab: false,
            });
        });
    }

    /// Общий поиск остатков без названия программы: все папки и ветки,
    /// не привязанные к установленным программам.
    fn start_leftover_scan_all(&mut self) {
        if self.leftovers_busy {
            return;
        }
        self.leftover_name.clear();
        self.leftover_publisher.clear();
        self.leftover_min_conf = ConfidenceLevel::Low;
        self.start_leftover_scan();
    }

    /// Фоновое удаление HIGH-остатков из текущего списка (реестр — с `.reg`-бэкапом).
    fn start_leftover_delete_high(&mut self) {
        if self.leftovers_busy {
            return;
        }
        let items = self.leftover_items.clone();
        let (tx, rx) = mpsc::channel();
        self.leftovers_rx = Some(rx);
        self.leftovers_busy = true;
        self.leftover_log.clear();
        self.status = i18n::tr("Удаляю HIGH-остатки (реестр с бэкапом)...").to_string();
        thread::spawn(move || {
            let mut log = Vec::new();
            let mut deleted_paths: HashSet<String> = HashSet::new();
            for item in &items {
                if item.confidence == ConfidenceLevel::High {
                    match leftovers::remove_high_leftover(item) {
                        Ok(msg) => {
                            log.push(format!("OK: {msg}"));
                            deleted_paths.insert(item.path.clone());
                        }
                        Err(err) => log.push(format!("ERR: {err}")),
                    }
                }
            }
            let remaining: Vec<LeftoverItem> = items
                .into_iter()
                .filter(|item| !deleted_paths.contains(&item.path))
                .collect();
            let status = crate::trf!(
                "Удалено HIGH-позиций: {}. Осталось в списке: {}.",
                deleted_paths.len(),
                remaining.len()
            );
            let _ = tx.send(LeftoversEvent {
                items: remaining,
                log,
                status,
                switch_tab: false,
            });
        });
    }

    /// После деинсталляции: в фоне ищет остатки и автоматически безопасно удаляет только HIGH.
    fn start_uninstall_leftovers_cleanup(&mut self, ev: UninstallEvent) {
        let app_name = ev.app_name;
        let publisher = ev.publisher;
        let install_location = ev.install_location;
        let still_installed = ev.still_installed;

        self.leftover_name = app_name.clone();
        self.leftover_publisher = publisher.clone();
        self.leftover_items.clear();
        self.leftover_log.clear();

        let (tx, rx) = mpsc::channel();
        self.leftovers_rx = Some(rx);
        self.leftovers_busy = true;
        self.status = crate::trf!("«{app_name}» удалён. Проверяю остатки в фоне...");

        thread::spawn(move || {
            let pub_opt = if publisher.trim().is_empty() {
                None
            } else {
                Some(publisher.as_str())
            };
            let mut items = leftovers::find_leftovers(&app_name, pub_opt, ConfidenceLevel::Low);
            let mut log = Vec::new();

            let status = if still_installed {
                log.push(crate::trf!(
                    "Программа «{}» всё ещё есть в списке установленных — автоматическое удаление остатков отменено.",
                    app_name
                ));
                crate::trf!(
                    "«{}» не удалена (деинсталлятор отменён или не завершился). Остатки не удалялись.",
                    app_name
                )
            } else {
                // Если после деинсталлятора осталась папка установки — добавляем её как HIGH-остаток.
                let install_loc = install_location.trim().trim_matches('"').trim();
                if !install_loc.is_empty() {
                    let loc_path = PathBuf::from(install_loc);
                    if loc_path.exists() {
                        let loc_str = loc_path.to_string_lossy().into_owned();
                        if !cleaner::is_blacklisted(&loc_str)
                            && !items.iter().any(|i| i.path.eq_ignore_ascii_case(&loc_str))
                        {
                            items.insert(
                                0,
                                LeftoverItem {
                                    kind: LeftoverKind::Directory,
                                    path: loc_str,
                                    confidence: ConfidenceLevel::High,
                                    reason: i18n::tr(
                                        "папка установки осталась после деинсталляции",
                                    )
                                    .to_string(),
                                },
                            );
                        }
                    }
                }

                // Автоматически безопасно удаляем HIGH-остатки (папки в Корзину, реестр с бэкапом)
                let mut deleted_paths: HashSet<String> = HashSet::new();
                for item in &items {
                    if item.confidence == ConfidenceLevel::High {
                        match leftovers::remove_high_leftover(item) {
                            Ok(msg) => {
                                log.push(format!("OK: {msg}"));
                                deleted_paths.insert(item.path.clone());
                            }
                            Err(err) => log.push(format!("ERR: {err}")),
                        }
                    }
                }
                // Убираем из списка то, что уже реально удалено, чтобы не пытаться удалить повторно.
                items.retain(|item| !deleted_paths.contains(&item.path));
                crate::trf!(
                    "«{}» удалён. Найдено остатков: {}, HIGH обработаны (см. журнал).",
                    app_name,
                    items.len()
                )
            };

            let _ = tx.send(LeftoversEvent {
                items,
                log,
                status,
                switch_tab: true,
            });
        });
    }

    fn poll_leftovers_events(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.leftovers_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(ev) => {
                self.leftovers_rx = None;
                self.leftovers_busy = false;
                self.leftover_items = ev.items;
                self.leftover_log = ev.log;
                self.status = ev.status;
                if ev.switch_tab {
                    self.tab = Tab::Leftovers;
                }
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.leftovers_rx = None;
                self.leftovers_busy = false;
                self.status = i18n::tr("Фоновая задача поиска остатков была прервана.").to_string();
                ctx.request_repaint();
            }
        }
    }

    /// Разбирает поле «минимальный размер, МБ» в байты. Пустое поле → значение по умолчанию.
    fn parse_mb(raw: &str, default_mb: f64) -> Result<u64, String> {
        let t = raw.trim().replace(',', ".");
        let mb: f64 = if t.is_empty() {
            default_mb
        } else {
            t.parse::<f64>().map_err(|_| {
                crate::trf!("Некорректный размер «{}». Укажи число в МБ.", raw.trim())
            })?
        };
        if !mb.is_finite() || mb < 0.0 || mb > 1_000_000.0 {
            return Err(crate::trf!(
                "Некорректный размер «{}». Допустимо от 0 до 1000000 МБ.",
                raw.trim()
            ));
        }
        Ok((mb * 1024.0 * 1024.0).round() as u64)
    }

    /// Запускает сканирование выбранной папки инструментами (в фоне).
    fn start_tools_scan(&mut self) {
        if self.tools_busy {
            return;
        }
        let mode = self.tools_mode;
        let folder = if mode == ToolMode::BrokenShortcuts {
            PathBuf::new()
        } else {
            match tools::validate_folder(&self.tools_folder) {
                Ok(p) => p,
                Err(err) => {
                    self.status = err;
                    return;
                }
            }
        };
        let min_size = match mode {
            ToolMode::Duplicates => match Self::parse_mb(&self.tools_dup_min_mb, 1.0) {
                Ok(v) => v,
                Err(err) => {
                    self.status = err;
                    return;
                }
            },
            ToolMode::BigFiles => match Self::parse_mb(&self.tools_big_min_mb, 100.0) {
                Ok(v) => v,
                Err(err) => {
                    self.status = err;
                    return;
                }
            },
            _ => 0,
        };
        let old_days = if mode == ToolMode::OldDownloads {
            match self.tools_old_days.trim().parse::<u32>() {
                Ok(v) if (1..=3650).contains(&v) => v,
                _ => {
                    self.status =
                        i18n::tr("Укажи число дней от 1 до 3650 (например, 30).").to_string();
                    return;
                }
            }
        } else {
            30
        };

        self.tools_cancel.store(false, Ordering::SeqCst);
        self.tools_busy = true;
        self.tools_busy_is_delete = false;
        self.tools_progress = if mode == ToolMode::BrokenShortcuts {
            crate::trf!("{}: проверка рабочего стола и меню «Пуск»...", mode.label())
        } else {
            crate::trf!("{}: сканирование «{}»...", mode.label(), folder.display())
        };
        self.tools_result = None;
        self.tools_selected.clear();
        self.tools_log.clear();
        self.status = self.tools_progress.clone();

        let cancel = Arc::clone(&self.tools_cancel);
        let (tx, rx) = mpsc::channel();
        self.tools_rx = Some(rx);
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut progress = move |msg: String| {
                let _ = progress_tx.send(ToolsEvent::Progress(msg));
            };
            let result = match mode {
                ToolMode::Duplicates => {
                    tools::scan_duplicates(&folder, min_size, &cancel, &mut progress)
                }
                ToolMode::BigFiles => tools::scan_big_files(
                    &folder,
                    min_size,
                    tools::MAX_BIG_ITEMS,
                    &cancel,
                    &mut progress,
                ),
                ToolMode::EmptyFiles => tools::scan_empty_files(&folder, &cancel, &mut progress),
                ToolMode::EmptyFolders => {
                    tools::scan_empty_folders(&folder, &cancel, &mut progress)
                }
                ToolMode::OldDownloads => {
                    tools::scan_old_files(&folder, old_days, &cancel, &mut progress)
                }
                ToolMode::BrokenShortcuts => tools::scan_broken_shortcuts(&cancel, &mut progress),
                ToolMode::FolderSizes => tools::scan_folder_sizes(&folder, &cancel, &mut progress),
            };
            let _ = tx.send(ToolsEvent::ScanDone(result));
        });
    }

    /// Перемещает выбранные в разделе «Инструменты» файлы в Корзину (в фоне).
    fn start_tools_delete(&mut self) {
        if self.tools_busy {
            return;
        }
        if self
            .tools_result
            .as_ref()
            .is_some_and(|r| !r.mode.allows_delete())
        {
            self.status =
                i18n::tr("Этот режим только для просмотра — удаление недоступно.").to_string();
            return;
        }
        let mut paths: Vec<PathBuf> = self.tools_selected.iter().cloned().collect();
        paths.sort();
        if paths.is_empty() {
            self.status = i18n::tr("Ничего не выбрано для перемещения в Корзину.").to_string();
            return;
        }
        self.tools_cancel.store(false, Ordering::SeqCst);
        self.tools_busy = true;
        self.tools_busy_is_delete = true;
        self.tools_progress = crate::trf!("Перемещение в Корзину: 0 / {}", paths.len());
        self.status = crate::trf!("Перемещаю в Корзину выбранных позиций: {}...", paths.len());

        let cancel = Arc::clone(&self.tools_cancel);
        let (tx, rx) = mpsc::channel();
        self.tools_rx = Some(rx);
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let outcome = tools::delete_to_recycle_bin(&paths, &cancel, move |done, all, path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                let _ = progress_tx.send(ToolsEvent::Progress(crate::trf!(
                    "В Корзину: {done}/{all} • {name}"
                )));
            });
            let _ = tx.send(ToolsEvent::DeleteDone(outcome));
        });
    }

    /// Обрабатывает события фоновых задач раздела «Инструменты».
    fn poll_tools_events(&mut self, ctx: &egui::Context) {
        if self.tools_rx.is_none() {
            return;
        }
        let mut progress: Option<String> = None;
        let mut scan_done: Option<ToolScanResult> = None;
        let mut delete_done: Option<ToolDeleteOutcome> = None;
        let mut disconnected = false;
        if let Some(rx) = &self.tools_rx {
            loop {
                match rx.try_recv() {
                    Ok(ToolsEvent::Progress(msg)) => progress = Some(msg),
                    Ok(ToolsEvent::ScanDone(res)) => {
                        scan_done = Some(res);
                        break;
                    }
                    Ok(ToolsEvent::DeleteDone(out)) => {
                        delete_done = Some(out);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        if let Some(msg) = progress {
            self.tools_progress = msg.clone();
            self.status = msg;
        }

        if let Some(res) = scan_done {
            self.tools_rx = None;
            self.tools_busy = false;
            self.tools_busy_is_delete = false;
            self.tools_progress.clear();
            self.tools_selected.clear();
            let summary = match res.mode {
                ToolMode::Duplicates => crate::trf!(
                    "Дубликаты: групп — {}, лишних копий — {}, можно освободить {}. Просмотрено файлов: {}.",
                    res.groups.len(),
                    res.duplicate_extra_count(),
                    cleaner::format_bytes(res.total_bytes),
                    res.scanned_files
                ),
                ToolMode::BigFiles => crate::trf!(
                    "Большие файлы: найдено {} ({}), в списке — {}. Просмотрено файлов: {}.",
                    res.total_found,
                    cleaner::format_bytes(res.total_bytes),
                    res.items.len(),
                    res.scanned_files
                ),
                ToolMode::EmptyFiles => crate::trf!(
                    "Пустые файлы: найдено {}, в списке — {}. Просмотрено файлов: {}.",
                    res.total_found,
                    res.items.len(),
                    res.scanned_files
                ),
                ToolMode::EmptyFolders => crate::trf!(
                    "Пустые папки: найдено {}, в списке — {}.",
                    res.total_found,
                    res.items.len()
                ),
                ToolMode::OldDownloads => crate::trf!(
                    "Старые файлы: найдено {} ({}), в списке — {}. Просмотрено файлов: {}.",
                    res.total_found,
                    cleaner::format_bytes(res.total_bytes),
                    res.items.len(),
                    res.scanned_files
                ),
                ToolMode::BrokenShortcuts => crate::trf!(
                    "Битые ярлыки: найдено {}, проверено ярлыков: {}.",
                    res.items.len(),
                    res.scanned_files
                ),
                ToolMode::FolderSizes => crate::trf!(
                    "Размеры папок: папок — {}, суммарный размер — {}. Просмотрено файлов: {}.",
                    res.items.len(),
                    cleaner::format_bytes(res.total_bytes),
                    res.scanned_files
                ),
            };
            self.status = if res.cancelled {
                crate::trf!("⏹ Сканирование остановлено. {summary}")
            } else {
                summary
            };
            self.tools_result = Some(res);
            if self
                .tools_result
                .as_ref()
                .is_some_and(|r| r.mode == ToolMode::Duplicates)
            {
                self.tools_select_duplicates_keep_one();
            }
            ctx.request_repaint();
        } else if let Some(out) = delete_done {
            self.tools_rx = None;
            self.tools_busy = false;
            self.tools_busy_is_delete = false;
            self.tools_progress.clear();
            let deleted_count = out.deleted.len();
            let failed_count = out.failed.len();
            if let Some(res) = &mut self.tools_result {
                res.remove_deleted(&out.deleted);
            }
            for p in &out.deleted {
                self.tools_selected.remove(p);
            }
            for (path, why) in out.failed.iter().take(20) {
                self.tools_log
                    .push(format!("ERR: {} — {why}", path.display()));
            }
            let summary = crate::trf!(
                "{}Перемещено в Корзину: {} ({}). Не удалось: {}.",
                if out.cancelled {
                    i18n::tr("⏹ Остановлено: ")
                } else {
                    String::new()
                },
                deleted_count,
                cleaner::format_bytes(out.bytes),
                failed_count
            );
            self.tools_log.push(format!("OK: {summary}"));
            self.status = summary;
            // Убираем из выбора пути, которых больше нет в результатах.
            if let Some(res) = &self.tools_result {
                let valid: HashSet<PathBuf> = match res.mode {
                    ToolMode::Duplicates => res
                        .groups
                        .iter()
                        .flat_map(|g| g.files.iter().cloned())
                        .collect(),
                    _ => res.items.iter().map(|it| it.path.clone()).collect(),
                };
                self.tools_selected.retain(|p| valid.contains(p));
            }
            ctx.request_repaint();
        } else if disconnected {
            self.tools_rx = None;
            self.tools_busy = false;
            self.tools_busy_is_delete = false;
            self.tools_progress.clear();
            self.status = i18n::tr("Фоновая задача инструментов была прервана.").to_string();
            ctx.request_repaint();
        }
    }

    /// Сколько позиций и байт выбрано сейчас в разделе «Инструменты».
    fn tools_selection_stats(&self) -> (usize, u64) {
        let Some(res) = &self.tools_result else {
            return (0, 0);
        };
        let mut count = 0usize;
        let mut bytes = 0u64;
        match res.mode {
            ToolMode::Duplicates => {
                for g in &res.groups {
                    for f in &g.files {
                        if self.tools_selected.contains(f) {
                            count += 1;
                            bytes = bytes.saturating_add(g.size);
                        }
                    }
                }
            }
            _ => {
                for it in &res.items {
                    if self.tools_selected.contains(&it.path) {
                        count += 1;
                        bytes = bytes.saturating_add(it.size);
                    }
                }
            }
        }
        (count, bytes)
    }

    /// Авто-выбор дубликатов: в каждой группе оставляем самый старый файл,
    /// остальные копии отмечаем для перемещения в Корзину.
    fn tools_select_duplicates_keep_one(&mut self) {
        self.tools_selected.clear();
        let Some(res) = &self.tools_result else {
            return;
        };
        if res.mode != ToolMode::Duplicates {
            return;
        }
        for g in &res.groups {
            if g.files.len() < 2 {
                continue;
            }
            let keep = g
                .files
                .iter()
                .enumerate()
                .min_by_key(|(_, p)| {
                    fs::metadata(p)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(u128::MAX)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            for (i, f) in g.files.iter().enumerate() {
                if i != keep {
                    self.tools_selected.insert(f.clone());
                }
            }
        }
    }

    /// Отмечает все позиции из показанного списка (кроме дубликатов — там своя логика).
    fn tools_select_all_listed(&mut self) {
        let Some(res) = &self.tools_result else {
            return;
        };
        if res.mode == ToolMode::Duplicates {
            return;
        }
        for it in &res.items {
            self.tools_selected.insert(it.path.clone());
        }
    }

    fn draw_card(
        ui: &mut egui::Ui,
        title: &str,
        value: &str,
        subtitle: &str,
        accent: egui::Color32,
    ) {
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_min_width(185.0);
                ui.colored_label(muted(), title);
                ui.add_space(4.0);
                ui.colored_label(accent, egui::RichText::new(value).size(24.0).strong());
                ui.add_space(2.0);
                ui.colored_label(muted(), egui::RichText::new(subtitle).small());
            });
    }

    /// Текст итогового блока для простого режима и режима оптимизации.
    fn clean_result_text(&self, report: &CleanReport) -> String {
        if report.mode == "apply" {
            if self.clean_is_optimize {
                if self.clean_cancelled {
                    crate::trf!(
                        "⏹ Оптимизация остановлена досрочно!\nВ Корзину отправлено {} файлов ({}).\nУдалено пустых папок: {}. Занято/пропущено: {}.\n{}",
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed,
                        self.optimization_dns_msg
                    )
                } else {
                    crate::trf!(
                        "⚙ Оптимизация завершена!\nВ Корзину отправлено {} файлов ({}).\nУдалено пустых папок: {}. Занято/пропущено: {}.\n{}",
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed,
                        self.optimization_dns_msg
                    )
                }
            } else if self.clean_cancelled {
                crate::trf!(
                    "⏹ Остановлено досрочно! В Корзину отправлено {} файлов ({}).\nУдалено пустых папок: {}. Занято/пропущено: {}.",
                    report.total_files_deleted,
                    cleaner::format_bytes(report.total_bytes_deleted),
                    report.total_dirs_deleted,
                    report.total_failed
                )
            } else {
                crate::trf!(
                    "✅ Готово! В Корзину отправлено {} файлов ({}).\nУдалено пустых папок: {}. Занято/пропущено: {}.",
                    report.total_files_deleted,
                    cleaner::format_bytes(report.total_bytes_deleted),
                    report.total_dirs_deleted,
                    report.total_failed
                )
            }
        } else if self.clean_cancelled {
            crate::trf!(
                "⏹ Проверка остановлена: найдено {} файлов ({}). Ничего не удалено.",
                report.total_files_found,
                cleaner::format_bytes(report.total_bytes_found)
            )
        } else {
            crate::trf!(
                "🔍 Проверено: найдено {} файлов ({}). Ничего не удалено.",
                report.total_files_found,
                cleaner::format_bytes(report.total_bytes_found)
            )
        }
    }

    /// Описание подтверждения для каждого опасного действия:
    /// что произойдёт, важно ли это и не заблокировано ли действие защитой.
    fn confirm_info(&self, action: &ConfirmAction) -> ConfirmInfo {
        let rules_count = self.rules_file.as_ref().map_or(0, |r| r.rules.len());
        let quick_count = self.rules_file.as_ref().map_or(0, |r| {
            r.rules
                .iter()
                .filter(|r| r.category == "system" || r.category == "gpu-cache")
                .count()
        });
        let selected_count = self.selected_rules.len();

        match action {
            ConfirmAction::CleanAll => ConfirmInfo {
                title: i18n::tr("Очистить весь ПК?").to_string(),
                body: crate::trf!(
                    "Будет запущено правил: {rules_count}. Временные файлы, кэши и логи отправятся в Корзину Windows, затем удалятся пустые вложенные папки. Программы, документы и системные файлы не удаляются."
                ),
                importance: i18n::tr("✅ Для системы это не важно: очищается только мусор — временные файлы, кэши и логи. Некоторые кэши (например, загрузки Windows Update) скачаются заново. Всё удаляемое попадёт в Корзину, откуда его можно вернуть.").to_string(),
                importance_color: green(),
                confirm_label: i18n::tr("🧹 Очистить в Корзину").to_string(),
                confirm_fill: green_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if rules_count == 0 {
                    Some(i18n::tr("Правила очистки не загружены.").to_string())
                } else {
                    None
                },
            },
            ConfirmAction::CleanQuick => ConfirmInfo {
                title: i18n::tr("Быстрая очистка?").to_string(),
                body: crate::trf!(
                    "Будет запущено быстрых правил: {quick_count} (категории «система» и «кэш GPU»). Временные файлы и кэш отправятся в Корзину, затем удалятся пустые вложенные папки."
                ),
                importance: i18n::tr("✅ Это не важно для системы: затрагиваются только системный временный мусор и кэш GPU. Браузеры, программы, документы и личные файлы не трогаются; удалённое попадёт в Корзину.").to_string(),
                importance_color: green(),
                confirm_label: i18n::tr("⚡ Очистить в Корзину").to_string(),
                confirm_fill: green_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if quick_count == 0 {
                    Some(i18n::tr("Быстрые правила очистки не найдены.").to_string())
                } else {
                    None
                },
            },
            ConfirmAction::CleanSelected => ConfirmInfo {
                title: i18n::tr("Очистить выбранные правила?").to_string(),
                body: crate::trf!(
                    "Будет очищено выбранных правил: {selected_count}. Файлы по этим правилам отправятся в Корзину, затем удалятся пустые вложенные папки."
                ),
                importance: i18n::tr("✅ Обычно это не важно: правила чистят кэши, логи и временные файлы, а не программы и не документы. Проверь, что среди выбранных правил нет нужных тебе кэшей — всё удаляемое попадёт в Корзину.").to_string(),
                importance_color: green(),
                confirm_label: i18n::tr("🗑 Очистить выбранное").to_string(),
                confirm_fill: green_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if selected_count == 0 {
                    Some(i18n::tr("Не выбрано ни одного правила очистки.").to_string())
                } else {
                    None
                },
            },
            ConfirmAction::Optimize => ConfirmInfo {
                title: i18n::tr("Оптимизировать ПК?").to_string(),
                body: crate::trf!(
                    "Шаги оптимизации:\n1. Очистка быстрых правил «система + кэш GPU» (правил: {quick_count}): временные файлы и кэши отправятся в Корзину.\n2. Удаление пустых вложенных папок.\n3. Сброс DNS-кэша Windows.\n\nКорзина НЕ очищается, программы и драйверы не удаляются."
                ),
                importance: i18n::tr("✅ Для системы это безопасно и не важно: затрагиваются только временные файлы, кэши и DNS-кэш. Важные программы, системные файлы, документы и настройки не трогаются.").to_string(),
                importance_color: green(),
                confirm_label: i18n::tr("⚙ Оптимизировать").to_string(),
                confirm_fill: teal_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if quick_count == 0 {
                    Some(i18n::tr("Не найдено быстрых правил очистки.").to_string())
                } else {
                    None
                },
            },
            ConfirmAction::EmptyRecycleBin => {
                let rb = self.recycle_info;
                let body = if rb.ok {
                    crate::trf!(
                        "В Корзине сейчас: {} элем. на {}. Все файлы будут удалены безвозвратно, без дополнительных вопросов Windows, и это место освободится.",
                        rb.items,
                        cleaner::format_bytes(rb.bytes)
                    )
                } else {
                    i18n::tr("Все файлы из Корзины будут удалены безвозвратно, без дополнительных вопросов Windows. Освободится место на диске.").to_string()
                };
                ConfirmInfo {
                    title: i18n::tr("Очистить Корзину Windows?").to_string(),
                    body,
                    importance: i18n::tr("⚠️ Важно: файлы из Корзины восстановить будет нельзя. Если среди них есть что-то нужное — сначала восстанови это вручную, затем очищай Корзину.").to_string(),
                    importance_color: amber(),
                    confirm_label: i18n::tr("🧺 Очистить Корзину").to_string(),
                    confirm_fill: red_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: None,
                }
            }
            ConfirmAction::Uninstall {
                app,
                with_leftovers,
                quiet,
            } => {
                let protection = apps::protection_reason(app);
                let mut body = if *quiet {
                    crate::trf!(
                        "Будет запущена тихая деинсталляция «{}» командой QuietUninstallString. Мастер может не показывать окон и сразу удалить программу; после завершения Scrub проверит, исчезла ли запись из реестра. Файлы в обход деинсталлятора не удаляются.",
                        app.display_name
                    )
                } else if *with_leftovers {
                    crate::trf!(
                        "Будет запущен штатный деинсталлятор «{}». После его завершения программа проверит остатки и автоматически удалит только HIGH-остатки: папки — в Корзину, ветки реестра — после .reg-бэкапа. Если приложение останется установленным, остатки не удаляются.",
                        app.display_name
                    )
                } else {
                    crate::trf!(
                        "Будет запущен штатный деинсталлятор «{}». Он сам покажет свои окна и может спросить подтверждение. Файлы в обход деинсталлятора не удаляются.",
                        app.display_name
                    )
                };
                if *quiet {
                    body.push_str(&crate::trf!(
                        "\nКоманда: {}",
                        app.quiet_uninstall_string
                    ));
                }
                if !app.publisher.is_empty() {
                    body.push_str(&crate::trf!("\nИздатель: {}.", app.publisher));
                }
                let mut blocked = protection
                    .as_ref()
                    .map(|reason| crate::trf!("Заблокировано: {reason}"));
                if blocked.is_none()
                    && *quiet
                    && app.quiet_uninstall_string.trim().is_empty()
                {
                    blocked = Some(
                        i18n::tr(
                            "У программы нет команды тихой деинсталляции (QuietUninstallString).",
                        )
                        .to_string(),
                    );
                }
                ConfirmInfo {
                    title: if *quiet {
                        i18n::tr("Тихая деинсталляция программы?").to_string()
                    } else if *with_leftovers {
                        i18n::tr("Удалить программу с остатками?").to_string()
                    } else {
                        i18n::tr("Удалить программу?").to_string()
                    },
                    body,
                    importance: match &protection {
                        Some(reason) => crate::trf!(
                            "🔒 Это важное/системное приложение — удаление ЗАПРЕЩЕНО: {reason}."
                        ),
                        None => i18n::tr("⚠️ Важность средняя: это не системное приложение, но в нём могут быть твои данные и настройки. Удаляй, только если уверен, что программа не нужна; отменить удаление можно только средствами самой программы.").to_string(),
                    },
                    importance_color: if protection.is_some() { red() } else { amber() },
                    confirm_label: if *quiet {
                        i18n::tr("Тихая деинсталляция").to_string()
                    } else if *with_leftovers {
                        i18n::tr("Удалить с остатками").to_string()
                    } else {
                        i18n::tr("Удалить программу").to_string()
                    },
                    confirm_fill: red_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: blocked,
                }
            }
            ConfirmAction::RemoveOrphanEntry { app } => {
                let protection = apps::protection_reason(app);
                let mut blocked = protection
                    .map(|reason| crate::trf!("Заблокировано: {reason}"));
                if blocked.is_none() && app.orphan_reason.is_empty() {
                    blocked = Some(
                        i18n::tr("Запись не помечена как «брошенная».").to_string(),
                    );
                }
                if blocked.is_none() && !apps::is_uninstall_registry_key(&app.registry_key) {
                    blocked = Some(
                        i18n::tr(
                            "Ветка реестра не относится к списку установленных программ.",
                        )
                        .to_string(),
                    );
                }
                ConfirmInfo {
                    title: crate::trf!(
                        "Удалить запись «{}» из списка программ?",
                        app.display_name
                    ),
                    body: crate::trf!(
                        "Будет удалена только запись реестра из списка установленных программ:\n{}\n\nПеред удалением автоматически создаётся .reg-бэкап этой ветки в папке backups. Файлы программы, папки и другие ключи реестра не изменяются.",
                        app.registry_key
                    ),
                    importance: i18n::tr("⚠️ Важно: программа исчезнет из списка установленных приложений Windows. Это не удаляет её файлы с диска; вернуть запись можно из .reg-бэкапа.").to_string(),
                    importance_color: amber(),
                    confirm_label: i18n::tr("Удалить запись").to_string(),
                    confirm_fill: red_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: blocked,
                }
            }
            ConfirmAction::ContextMenuToggle { entry, disable } => {
                let protection = borrowed::context_entry_protection(
                    &entry.title,
                    &entry.verb,
                    &entry.command,
                );
                let mut blocked = protection
                    .map(|reason| crate::trf!("Заблокировано: {reason}"));
                if blocked.is_none() && !borrowed::is_allowed_context_key(&entry.key_path) {
                    blocked = Some(
                        i18n::tr(
                            "Ветка не относится к разрешённым командам контекстного меню.",
                        )
                        .to_string(),
                    );
                }
                let action = if *disable {
                    i18n::tr("отключена")
                } else {
                    i18n::tr("включена")
                };
                ConfirmInfo {
                    title: if *disable {
                        crate::trf!("Отключить команду контекстного меню «{}»?", entry.title)
                    } else {
                        crate::trf!("Включить команду контекстного меню «{}»?", entry.title)
                    },
                    body: crate::trf!(
                        "Команда «{}» (область {}, глагол {}) будет {} через значение LegacyDisable.\nВетка реестра: {}.\n\nПеред изменением автоматически создаётся .reg-бэкап этой ветки в папке backups. Файлы программ не изменяются; вернуть команду можно этой же кнопкой.",
                        entry.title,
                        entry.scope,
                        entry.verb,
                        action,
                        entry.key_path
                    ),
                    importance: i18n::tr("✅ Для системы это не важно и обратимо: команда пропадёт из контекстного меню Проводника (или вернётся), а в папке backups останется .reg-бэкап ветки.").to_string(),
                    importance_color: green(),
                    confirm_label: if *disable {
                        i18n::tr("Отключить команду").to_string()
                    } else {
                        i18n::tr("Включить команду").to_string()
                    },
                    confirm_fill: if *disable { accent_fill() } else { teal_fill() },
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: blocked,
                }
            }
            ConfirmAction::FlushArp => ConfirmInfo {
                title: i18n::tr("Очистить ARP-кэш?").to_string(),
                body: i18n::tr("Будет выполнена команда netsh interface ip delete arpcache: Scrub удалит текущие записи ARP-кэша (соответствие IP-адресов и MAC-адресов в локальной сети). Они восстановятся автоматически при следующем обращении к сетевым устройствам.").to_string(),
                importance: i18n::tr("✅ Это безопасно: ARP-кэш — обычный сетевой кэш, он заполняется заново сам. Активные сетевые подключения и настройки Wi-Fi не изменяются.").to_string(),
                importance_color: green(),
                confirm_label: i18n::tr("Очистить ARP-кэш").to_string(),
                confirm_fill: accent_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: None,
            },
            ConfirmAction::StartupRemove(item) => {
                let protection = startup::protection_reason(item);
                let (title, body, confirm_label) = match item.kind {
                    StartupKind::RegistryValue => (
                        i18n::tr("Убрать из автозагрузки?").to_string(),
                        crate::trf!(
                            "Запись реестра «{}» будет удалена из автозагрузки ({}). Перед удалением автоматически создаётся .reg-бэкап в папке backups.",
                            item.name, item.source
                        ),
                        i18n::tr("Убрать из автозагрузки").to_string(),
                    ),
                    StartupKind::StartupFolder => (
                        i18n::tr("Убрать из автозагрузки?").to_string(),
                        crate::trf!(
                            "Файл автозагрузки будет отправлен в Корзину:\n{}",
                            item.command
                        ),
                        i18n::tr("Убрать из автозагрузки").to_string(),
                    ),
                    StartupKind::ScheduledTask => (
                        i18n::tr("Удалить задачу планировщика?").to_string(),
                        crate::trf!(
                            "Задача планировщика «{}» (папка {}) будет удалена из системы. Перед удалением её XML-определение сохраняется в backups\\tasks — задачу можно вернуть командой schtasks /Create /XML.",
                            item.name, item.task_path
                        ),
                        i18n::tr("Удалить задачу").to_string(),
                    ),
                    StartupKind::BrowserHelper => (
                        i18n::tr("Удалить расширение браузера (BHO)?").to_string(),
                        crate::trf!(
                            "Расширение браузера (BHO) «{}» (CLSID {}) будет удалено из реестра. Перед удалением всей ветки Browser Helper Objects создаётся .reg-бэкап в папке backups. Файлы DLL не удаляются.",
                            item.name, item.clsid
                        ),
                        i18n::tr("Удалить BHO").to_string(),
                    ),
                };
                ConfirmInfo {
                    title,
                    body,
                    importance: match &protection {
                        Some(reason) => crate::trf!(
                            "🔒 Это важная системная запись — удаление ЗАПРЕЩЕНО: {reason}."
                        ),
                        None => i18n::tr("✅ Для системы это не важно: обычная программа просто перестанет запускаться вместе с Windows. Файл попадёт в Корзину, а для реестра/задачи/BHO останется бэкап в папке backups.").to_string(),
                    },
                    importance_color: if protection.is_some() { red() } else { green() },
                    confirm_label,
                    confirm_fill: red_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: protection.map(|reason| crate::trf!("Заблокировано: {reason}")),
                }
            }
            ConfirmAction::StartupSetEnabled { item, enabled } => {
                let protection = startup::protection_reason(item);
                let (title, body) = match item.kind {
                    StartupKind::RegistryValue | StartupKind::StartupFolder => {
                        let target = if item.approved_value_name.is_empty() {
                            String::new()
                        } else {
                            format!(" → {}", item.approved_value_name)
                        };
                        (
                            if *enabled {
                                crate::trf!("Включить «{}» в автозагрузке?", item.name)
                            } else {
                                crate::trf!("Снять «{}» с автозагрузки?", item.name)
                            },
                            crate::trf!(
                                "{}\nБудет изменено значение StartupApproved{} в ветке {} (бинарный статус, как в Диспетчере задач). Перед изменением создаётся .reg-бэкап ветки (или .reg-заглушка, если её ещё не было); сама запись автозагрузки и файлы программы не удаляются.",
                                if *enabled {
                                    i18n::tr("Запись снова начнёт запускаться вместе с Windows.")
                                } else {
                                    i18n::tr("Запись останется на месте, но перестанет запускаться вместе с Windows.")
                                },
                                target,
                                item.approved_key_full
                            ),
                        )
                    }
                    StartupKind::ScheduledTask => (
                        if *enabled {
                            crate::trf!("Включить задачу «{}»?", item.name)
                        } else {
                            crate::trf!("Отключить задачу «{}»?", item.name)
                        },
                        crate::trf!(
                            "{}\nЗадача планировщика «{}» (папка {}) будет {} через COM-интерфейс Планировщика задач (Schedule.Service). Перед изменением её XML-определение сохраняется в backups\\tasks; при ошибке бэкапа изменение отменяется. Сама задача и файлы программы не удаляются.",
                            if *enabled {
                                i18n::tr("Задача снова начнёт запускаться при входе в Windows.")
                            } else {
                                i18n::tr("Задача останется на месте, но перестанет запускаться при входе в Windows.")
                            },
                            item.name,
                            item.task_path,
                            if *enabled { i18n::tr("включена") } else { i18n::tr("отключена") }
                        ),
                    ),
                    StartupKind::BrowserHelper => (
                        if *enabled {
                            crate::trf!("Включить расширение «{}»?", item.name)
                        } else {
                            crate::trf!("Отключить расширение «{}»?", item.name)
                        },
                        crate::trf!(
                            "{}\nКлюч реестра CLSID {} будет перенесён {} (как в Autoruns). Перед изменением всей ветки Browser Helper Objects создаётся .reg-бэкап; файлы DLL не удаляются.",
                            if *enabled {
                                i18n::tr("Расширение снова начнёт загружаться в браузерах.")
                            } else {
                                i18n::tr("Расширение останется на диске, но перестанет загружаться в браузерах.")
                            },
                            item.clsid,
                            if *enabled {
                                i18n::tr("из AutorunsDisabled обратно в основную ветку BHO")
                            } else {
                                i18n::tr("в подпапку AutorunsDisabled")
                            }
                        ),
                    ),
                };
                ConfirmInfo {
                    title,
                    body,
                    importance: match &protection {
                        Some(reason) => crate::trf!(
                            "🔒 Это важная системная запись — изменение ЗАПРЕЩЕНО: {reason}."
                        ),
                        None => i18n::tr("✅ Для системы это не важно и обратимо: запись можно включить/отключить обратно этой же кнопкой (при необходимости — после перезапуска Проводника, браузера или выхода из сеанса).").to_string(),
                    },
                    importance_color: if protection.is_some() { red() } else { green() },
                    confirm_label: if *enabled {
                        i18n::tr("▶ Включить").to_string()
                    } else {
                        i18n::tr("⏸ Отключить").to_string()
                    },
                    confirm_fill: accent_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: protection.map(|reason| crate::trf!("Заблокировано: {reason}")),
                }
            }
            ConfirmAction::StartupEndTask { item, image } => {
                let protection = startup::protection_reason(item);
                let mut blocked = protection.map(|reason| crate::trf!("Заблокировано: {reason}"));
                if blocked.is_none() && image.trim().is_empty() {
                    blocked = Some(i18n::tr("Не удалось определить процесс для завершения.").to_string());
                }
                ConfirmInfo {
                    title: crate::trf!("Снять задачу «{}»?", item.name),
                    body: crate::trf!(
                        "Будет принудительно завершён запущенный сейчас процесс {image} (все его экземпляры с этим именем). Автозагрузка и файлы программы не изменятся: при следующем запуске или входе в Windows программа снова запустится, если не отключить её в автозагрузке."
                    ),
                    importance: i18n::tr("⚠️ Важно: несохранённые данные программы могут быть потеряны — как при кнопке «Снять задачу» в Диспетчере задач. Системные и служебные процессы (explorer.exe, rundll32.exe, svchost.exe и т.п.) защищены от завершения.").to_string(),
                    importance_color: amber(),
                    confirm_label: i18n::tr("⛔ Снять задачу").to_string(),
                    confirm_fill: red_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: blocked,
                }
            }
            ConfirmAction::LeftoversHigh { count } => ConfirmInfo {
                title: i18n::tr("Удалить HIGH-остатки?").to_string(),
                body: crate::trf!(
                    "Будет обработано HIGH-позиций: {count}. Папки отправятся в Корзину, ветки реестра — только после создания .reg-бэкапа. Позиции MEDIUM и LOW не трогаются. Если запускался поиск «все остатки» — проверь пути в списке перед подтверждением."
                ),
                importance: i18n::tr("✅ Для системы это не важно: удаляются только остатки (папки можно вернуть из Корзины, реестр — из .reg-бэкапа). В режиме «все остатки» список строится по списку установленных программ, поэтому сначала посмотри пути в списке.").to_string(),
                importance_color: green(),
                confirm_label: crate::trf!("🗑 Удалить HIGH ({count})"),
                confirm_fill: red_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if *count == 0 {
                    Some(i18n::tr("Нет HIGH-остатков для удаления.").to_string())
                } else {
                    None
                },
            },
            ConfirmAction::PruneBackups { remove_count } => ConfirmInfo {
                title: i18n::tr("Удалить старые бэкапы реестра?").to_string(),
                body: crate::trf!(
                    "Будет отправлено в Корзину старых .reg-бэкапов: {remove_count}. Останутся 20 самых свежих бэкапов."
                ),
                importance: i18n::tr("⚠️ Важно: старые резервные копии реестра исчезнут из списка, и восстановить из них реестр кнопкой «Восстановить» уже не получится, пока не вернёшь файлы из Корзины.").to_string(),
                importance_color: amber(),
                confirm_label: crate::trf!("🧹 Удалить старых: {remove_count}"),
                confirm_fill: red_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: None,
            },
            ConfirmAction::ToolsDelete { count, bytes } => ConfirmInfo {
                title: i18n::tr("Переместить выбранные файлы в Корзину?").to_string(),
                body: crate::trf!(
                    "В Корзину Windows будет перемещено выбранных позиций: {count} (общий размер: {}). Это отмеченные тобой дубликаты, большие или пустые файлы/папки из раздела «Инструменты». Файлы можно вернуть из Корзины.",
                    cleaner::format_bytes(*bytes)
                ),
                importance: i18n::tr("✅ Для системы это не важно: удаляются только вручную выбранные пользовательские файлы, а не программы и не системные компоненты. Системные каталоги Windows защищены и не попадают в списки; всё перемещается в Корзину.").to_string(),
                importance_color: green(),
                confirm_label: crate::trf!("🗑 В Корзину ({count})"),
                confirm_fill: red_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if *count == 0 {
                    Some(i18n::tr("Ничего не выбрано.").to_string())
                } else {
                    None
                },
            },
            ConfirmAction::TweakChange { tweak_id, apply } => match tweaks::find(tweak_id) {
                Some(tw) => {
                    let status = tweaks::tweak_status(tw, &self.tweaks_state);
                    let lines = tweaks::change_lines(tw, &self.tweaks_state, *apply);
                    let blocked = if *apply {
                        if status == TweakStatus::Applied {
                            Some(i18n::tr("Твик уже применён.").to_string())
                        } else {
                            None
                        }
                    } else if status == TweakStatus::Default {
                        Some(i18n::tr("Твик уже в исходном состоянии.").to_string())
                    } else {
                        None
                    };
                    ConfirmInfo {
                        title: if *apply {
                            crate::trf!("Применить твик «{}»?", i18n::tr(tw.title))
                        } else {
                            crate::trf!("Вернуть как было: «{}»?", i18n::tr(tw.title))
                        },
                        body: crate::trf!(
                            "Изменения в реестре:\n{}\n\nПеред изменением Scrub сохранит .reg-бэкап каждой затронутой ветки в папку backups. Если бэкап не удастся — изменение будет отменено.",
                            lines.join("\n")
                        ),
                        importance: crate::trf!(
                            "⚠️ Важно: меняется настройка Windows в реестре (категория «{}»). {} Применить обратно можно кнопкой «↩ Вернуть как было» или из .reg-бэкапа.",
                            i18n::tr(tw.category), i18n::tr(tw.effect)
                        ),
                        importance_color: amber(),
                        confirm_label: if *apply {
                            i18n::tr("✅ Применить твик").to_string()
                        } else {
                            i18n::tr("↩ Вернуть как было").to_string()
                        },
                        confirm_fill: if *apply { accent_fill() } else { teal_fill() },
                        confirm_text_color: egui::Color32::WHITE,
                        blocked_reason: blocked,
                    }
                }
                None => ConfirmInfo {
                    title: i18n::tr("Твик не найден").to_string(),
                    body: crate::trf!("Твик «{tweak_id}» отсутствует в этой версии Scrub."),
                    importance: "—".to_string(),
                    importance_color: muted(),
                    confirm_label: i18n::tr("ОК").to_string(),
                    confirm_fill: accent_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: Some(i18n::tr("Твик не найден.").to_string()),
                },
            },
            ConfirmAction::CustomFoldersClean { folders } => {
                let mut preview = String::new();
                for f in self.custom_folders.iter().take(5) {
                    preview.push_str(&format!("\n• {f}"));
                }
                if self.custom_folders.len() > 5 {
                    preview.push_str(&format!(
                        "\n{}",
                        crate::trf!("• … и ещё {}", self.custom_folders.len() - 5)
                    ));
                }
                let excl_note = if self.excluded_folders.is_empty() {
                    i18n::tr("Папки-исключения не заданы.")
                } else {
                    crate::trf!("Папок-исключений: {}.", self.excluded_folders.len())
                };
                ConfirmInfo {
                    title: i18n::tr("Очистить пользовательские папки в Корзину?").to_string(),
                    body: crate::trf!(
                        "Все файлы внутри пользовательских папок (папок: {folders}) будут отправлены в Корзину Windows:{preview}\n\nСами корневые папки не удаляются, пустые вложенные папки удаляются. {excl_note}"
                    ),
                    importance: i18n::tr("⚠️ Важно: файлы из этих папок исчезнут с привычных мест (вернуть их можно только из Корзины). Не добавляй сюда папки с документами и проектами, если не уверен, что готов их потерять.").to_string(),
                    importance_color: amber(),
                    confirm_label: i18n::tr("🧹 Очистить папки в Корзину").to_string(),
                    confirm_fill: red_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: if *folders == 0 {
                        Some(i18n::tr("Список пользовательских папок пуст.").to_string())
                    } else {
                        None
                    },
                }
            }
            ConfirmAction::PathCleanup { bad_count } => {
                let audit = self.path_audit.as_ref();
                let missing = audit.map(|a| a.missing_count()).unwrap_or(0);
                let duplicates = audit.map(|a| a.duplicate_count()).unwrap_or(0);
                let empty = audit.map(|a| a.empty_count()).unwrap_or(0);
                ConfirmInfo {
                    title: i18n::tr("Очистить переменную PATH пользователя?").to_string(),
                    body: crate::trf!(
                        "Из пользовательского PATH (HKCU\\Environment\\Path) будет удалено проблемных записей: {bad_count} (отсутствующие папки: {missing}, дубликаты: {duplicates}, пустые: {empty}). Останутся только существующие уникальные пути.\n\nПеред изменением автоматически создаётся .reg-бэкап ветки HKCU\\Environment в папке backups. Системный PATH не изменяется; открытые программы увидят новый PATH после перезапуска."
                    ),
                    importance: i18n::tr("⚠️ Важно: если какая-то программа запускается из папки, которой сейчас нет на диске, её путь будет удалён из PATH (вернуть можно из .reg-бэкапа или прописав путь заново).").to_string(),
                    importance_color: amber(),
                    confirm_label: i18n::tr("🧹 Очистить PATH").to_string(),
                    confirm_fill: accent_fill(),
                    confirm_text_color: egui::Color32::WHITE,
                    blocked_reason: if *bad_count == 0 {
                        Some(i18n::tr("В PATH нет проблемных записей.").to_string())
                    } else {
                        None
                    },
                }
            }
            ConfirmAction::RestorePoint => ConfirmInfo {
                title: i18n::tr("Создать точку восстановления Windows?").to_string(),
                body: i18n::tr("Windows создаст точку восстановления системы с описанием «Scrub: перед очисткой». Это страховка на случай, если после изменений захочется откатить систему.\n\nДля создания нужны включённое восстановление системы и права администратора; процесс может занять от нескольких секунд до минуты.").to_string(),
                importance: i18n::tr("✅ Это безопасно: точка восстановления ничего не удаляет и не меняет в программах — только сохраняет снимок системных файлов и реестра.").to_string(),
                importance_color: green(),
                confirm_label: i18n::tr("🛡 Создать точку").to_string(),
                confirm_fill: teal_fill(),
                confirm_text_color: egui::Color32::WHITE,
                blocked_reason: if self.restore_rx.is_some() {
                    Some(i18n::tr("Точка восстановления уже создаётся — дождись завершения.").to_string())
                } else {
                    None
                },
            },
        }
    }

    /// Выполняет действие после нажатия «Подтверждаю» в модальном окне.
    fn execute_confirm_action(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::CleanAll => {
                self.select_all_rules();
                self.launch_clean_after_confirm();
            }
            ConfirmAction::CleanQuick => {
                self.select_quick_rules();
                self.launch_clean_after_confirm();
            }
            ConfirmAction::CleanSelected => {
                self.launch_clean_after_confirm();
            }
            ConfirmAction::Optimize => {
                if self.clean_busy {
                    self.status =
                        i18n::tr("Дождись завершения текущей операции очистки.").to_string();
                    return;
                }
                self.select_quick_rules();
                self.start_clean_with_mode(true, true);
                if !self.simple_mode {
                    self.tab = Tab::Clean;
                }
            }
            ConfirmAction::EmptyRecycleBin => match system::empty_recycle_bin() {
                Ok(()) => {
                    self.status =
                        i18n::tr("Корзина очищена, место на диске освобождено.").to_string();
                    self.recycle_info = extras::recycle_bin_info();
                }
                Err(err) => self.status = crate::trf!("Не удалось очистить Корзину: {err}"),
            },
            ConfirmAction::Uninstall {
                app,
                with_leftovers,
                quiet,
            } => {
                self.start_uninstall(&app, with_leftovers, quiet);
            }
            ConfirmAction::RemoveOrphanEntry { app } => {
                let key = borrowed::app_key(&app);
                match apps::remove_orphan_registry_entry(&app) {
                    Ok(msg) => {
                        self.status = msg;
                        self.apps_list = apps::list_installed_apps(self.include_system);
                        if self
                            .app_details
                            .as_ref()
                            .is_some_and(|details| details.key == key)
                        {
                            self.app_details = None;
                        }
                    }
                    Err(err) => self.status = err,
                }
            }
            ConfirmAction::ContextMenuToggle { entry, disable } => {
                match borrowed::set_context_menu_disabled(&entry, disable) {
                    Ok(msg) => {
                        self.status = msg;
                        self.context_entries = borrowed::list_context_menu_entries();
                    }
                    Err(err) => self.status = err,
                }
            }
            ConfirmAction::FlushArp => match borrowed::flush_arp_cache() {
                Ok(msg) => {
                    self.network_info = None;
                    self.start_network_check();
                    self.status = msg;
                }
                Err(err) => self.status = err,
            },
            ConfirmAction::StartupRemove(item) => {
                if let Some(reason) = startup::protection_reason(&item) {
                    let msg = crate::trf!(
                        "Удаление «{}» из автозагрузки заблокировано: {reason}",
                        item.name
                    );
                    self.startup_log.push(crate::trf!("ЗАБЛОКИРОВАНО: {msg}"));
                    self.status = msg;
                    return;
                }
                match startup::remove_startup_item(&item) {
                    Ok(msg) => {
                        self.startup_log.push(format!("OK: {msg}"));
                        self.status = msg;
                        self.startup_items = startup::list_startup_items();
                    }
                    Err(err) => {
                        self.startup_log.push(format!("ERR: {err}"));
                        self.status = err;
                    }
                }
            }
            ConfirmAction::StartupSetEnabled { item, enabled } => {
                match startup::set_startup_enabled(&item, enabled) {
                    Ok(msg) => {
                        self.startup_log.push(format!("OK: {msg}"));
                        self.status = msg;
                        self.startup_items = startup::list_startup_items();
                    }
                    Err(err) => {
                        self.startup_log.push(format!("ERR: {err}"));
                        self.status = err;
                    }
                }
            }
            ConfirmAction::StartupEndTask { image, .. } => match startup::end_task(&image) {
                Ok(msg) => {
                    self.startup_log.push(format!("OK: {msg}"));
                    self.status = msg;
                }
                Err(err) => {
                    self.startup_log.push(format!("ERR: {err}"));
                    self.status = err;
                }
            },
            ConfirmAction::LeftoversHigh { .. } => {
                self.start_leftover_delete_high();
            }
            ConfirmAction::PruneBackups { .. } => match leftovers::prune_backups(20) {
                Ok(n) => {
                    let msg =
                        crate::trf!("Удалено старых бэкапов: {n}. Оставлено 20 самых свежих.");
                    self.leftover_log.push(format!("OK: {msg}"));
                    self.status = msg;
                }
                Err(err) => {
                    self.leftover_log.push(format!("ERR: {err}"));
                    self.status = err;
                }
            },
            ConfirmAction::ToolsDelete { .. } => {
                self.tab = Tab::Tools;
                self.start_tools_delete();
            }
            ConfirmAction::TweakChange { tweak_id, apply } => {
                let Some(tw) = tweaks::find(&tweak_id) else {
                    self.status = i18n::tr("Твик не найден.").to_string();
                    return;
                };
                match tweaks::set_tweak(tw, apply, &mut self.tweaks_state) {
                    Ok(msg) => {
                        self.tweaks_log.push(format!("OK: {msg}"));
                        self.status = msg;
                    }
                    Err(err) => {
                        self.tweaks_log.push(format!("ERR: {err}"));
                        self.status = err;
                    }
                }
            }
            ConfirmAction::CustomFoldersClean { .. } => {
                self.start_custom_clean(true);
            }
            ConfirmAction::PathCleanup { .. } => match extras::clean_user_path_bad() {
                Ok(msg) => {
                    self.status = msg;
                    if let Ok(audit) = extras::audit_user_path() {
                        self.path_audit = Some(audit);
                    }
                }
                Err(err) => {
                    self.status = err;
                    self.refresh_path_audit();
                }
            },
            ConfirmAction::RestorePoint => {
                self.start_restore_point();
            }
        }
    }

    /// Запускает подтверждённую очистку: в обычном режиме переключает на вкладку «Очистка»,
    /// в простом — оставляет текущий экран, чтобы было видно прогресс и результат.
    fn launch_clean_after_confirm(&mut self) {
        if self.clean_busy {
            self.status = i18n::tr("Дождись завершения текущей операции очистки.").to_string();
            return;
        }
        match system::backup_registry_before_cleanup() {
            Ok(path) => {
                self.status = crate::trf!("Полный бэкап реестра создан: {}", path.display());
            }
            Err(err) => {
                self.status = format!(
                    "{}: {err}",
                    i18n::tr("Очистка отменена: не удалось создать бэкап реестра")
                );
                return;
            }
        }
        self.start_clean_with_mode(true, false);
        if !self.simple_mode {
            self.tab = Tab::Clean;
        }
    }

    /// Модальное окно подтверждения с затемнением фона (клик по фону = отмена, Esc = отмена).
    fn ui_confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(action) = self.pending_confirm.clone() else {
            return;
        };
        let info = self.confirm_info(&action);
        let screen = ctx.screen_rect();

        let overlay_clicked = egui::Area::new(egui::Id::new("confirm_modal_overlay"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(170));
                response.clicked()
            })
            .inner;

        let mut confirmed = false;
        let mut cancelled = false;
        let window = egui::Window::new(i18n::tr("Подтверждение"))
            .id(egui::Id::new("confirm_modal_window"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .movable(false)
            .default_width(520.0)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(bg_card())
                    .stroke(egui::Stroke::new(1.0_f32, border()))
                    .corner_radius(12.0)
                    .inner_margin(18.0)
                    .shadow(soft_shadow()),
            )
            .show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.colored_label(
                    accent(),
                    egui::RichText::new(&info.title).size(22.0).strong(),
                );
                ui.add_space(8.0);
                ui.add(egui::Label::new(&info.body).wrap());
                ui.add_space(10.0);
                egui::Frame::new()
                    .fill(bg_panel())
                    .corner_radius(8.0)
                    .stroke(egui::Stroke::new(1.0_f32, border()))
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&info.importance)
                                    .color(info.importance_color)
                                    .strong(),
                            )
                            .wrap(),
                        );
                    });
                if let Some(reason) = &info.blocked_reason {
                    ui.add_space(8.0);
                    ui.colored_label(red(), format!("🔒 {reason}"));
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let blocked = info.blocked_reason.is_some();
                    if ui
                        .add_enabled(
                            !blocked,
                            egui::Button::new(
                                egui::RichText::new(&info.confirm_label)
                                    .color(info.confirm_text_color)
                                    .strong(),
                            )
                            .fill(info.confirm_fill)
                            .corner_radius(8.0)
                            .min_size(egui::vec2(190.0, 40.0)),
                        )
                        .clicked()
                    {
                        confirmed = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(i18n::tr("Отмена"))
                                .corner_radius(8.0)
                                .min_size(egui::vec2(120.0, 40.0)),
                        )
                        .clicked()
                    {
                        cancelled = true;
                    }
                });
            });

        if window.is_none() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) || overlay_clicked {
            cancelled = true;
        }

        if confirmed && info.blocked_reason.is_none() {
            self.pending_confirm = None;
            self.execute_confirm_action(action);
        } else if cancelled {
            self.pending_confirm = None;
            self.status = i18n::tr("Действие отменено.").to_string();
        }
    }

    /// Прогресс-бар очистки с кнопкой «Остановить».
    fn ui_clean_progress(&mut self, ui: &mut egui::Ui, bar_width: f32) {
        if !self.clean_busy {
            return;
        }
        let frac = if self.clean_total > 0 {
            self.clean_done as f32 / self.clean_total as f32
        } else {
            0.0
        };
        ui.horizontal(|ui| {
            ui.spinner();
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_width(bar_width)
                    .text(format!(
                        "{}/{} • {}",
                        self.clean_done, self.clean_total, self.clean_progress
                    )),
            );
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⏹ Остановить")).color(egui::Color32::WHITE),
                    )
                    .fill(red_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.clean_cancel.store(true, Ordering::SeqCst);
                self.status = i18n::tr("Останавливаю очистку после текущего файла...").to_string();
            }
        });
    }

    /// Пункт бокового меню в стиле референса: монохромная иконка, подпись
    /// и полупрозрачная синяя «пилюля» у выбранного пункта (без анимаций).
    fn sidebar_nav_item(ui: &mut egui::Ui, icon: SideIcon, label: &str, selected: bool) -> bool {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
        let hovered = response.hovered();
        let painter = ui.painter();
        if selected {
            painter.rect_filled(
                rect,
                8.0,
                if glass_enabled() {
                    egui::Color32::from_rgba_unmultiplied(70, 140, 255, 66)
                } else {
                    egui::Color32::from_rgba_unmultiplied(59, 130, 246, 46)
                },
            );
            painter.rect_stroke(
                rect,
                8.0,
                egui::Stroke::new(
                    1.0_f32,
                    if glass_enabled() {
                        egui::Color32::from_rgba_unmultiplied(126, 184, 255, 104)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(96, 156, 255, 78)
                    },
                ),
                egui::StrokeKind::Inside,
            );
        } else if hovered {
            painter.rect_filled(
                rect,
                8.0,
                if glass_enabled() {
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 20)
                } else {
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 10)
                },
            );
        }
        let icon_color = if selected {
            accent()
        } else if hovered {
            egui::Color32::from_rgb(205, 214, 228)
        } else {
            egui::Color32::from_rgb(124, 136, 156)
        };
        let text_color = if selected {
            egui::Color32::from_rgb(219, 234, 254)
        } else if hovered {
            egui::Color32::from_rgb(214, 222, 234)
        } else {
            egui::Color32::from_rgb(154, 164, 180)
        };
        paint_side_icon(
            painter,
            icon,
            egui::pos2(rect.left() + 17.0, rect.center().y),
            icon_color,
        );
        painter.text(
            egui::pos2(rect.left() + 30.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(12.0),
            text_color,
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// Пилюля статуса администратора внизу бокового меню.
    fn sidebar_admin_pill(ui: &mut egui::Ui, is_admin: bool) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::hover());
        let (label, dot_color, text_color, fill, stroke_color) = if is_admin {
            (
                i18n::tr("Администратор"),
                green(),
                green(),
                egui::Color32::from_rgba_unmultiplied(74, 222, 128, 16),
                egui::Color32::from_rgba_unmultiplied(74, 222, 128, 64),
            )
        } else {
            (
                i18n::tr("Без прав админа"),
                amber(),
                amber(),
                egui::Color32::from_rgba_unmultiplied(251, 191, 36, 16),
                egui::Color32::from_rgba_unmultiplied(251, 191, 36, 70),
            )
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 8.0, fill);
        painter.rect_stroke(
            rect,
            8.0,
            egui::Stroke::new(1.0_f32, stroke_color),
            egui::StrokeKind::Inside,
        );
        painter.circle_filled(
            egui::pos2(rect.left() + 12.0, rect.center().y),
            2.8,
            dot_color,
        );
        painter.text(
            egui::pos2(rect.left() + 21.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(10.5),
            text_color,
        );
    }

    /// Строка настроек «Liquid Glass»: иконка, название, пояснение и тумблер справа.
    /// Переключатель срабатывает мгновенно, без анимации.
    fn glass_toggle_row(ui: &mut egui::Ui, enabled: bool) -> bool {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 46.0), egui::Sense::click());
        let hovered = response.hovered();
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(
                rect,
                8.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 10),
            );
        }
        paint_side_icon(
            painter,
            SideIcon::Sparkle,
            egui::pos2(rect.left() + 18.0, rect.center().y),
            if enabled { accent() } else { muted() },
        );
        let text_color = if enabled {
            primary_text()
        } else {
            egui::Color32::from_rgb(196, 206, 220)
        };
        painter.text(
            egui::pos2(rect.left() + 36.0, rect.center().y - 7.5),
            egui::Align2::LEFT_CENTER,
            "Liquid Glass",
            egui::FontId::proportional(12.5),
            text_color,
        );
        painter.text(
            egui::pos2(rect.left() + 36.0, rect.center().y + 8.5),
            egui::Align2::LEFT_CENTER,
            i18n::tr("Прозрачное боковое меню поверх акрила Windows."),
            egui::FontId::proportional(10.0),
            muted(),
        );
        let track = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 10.0 - 34.0, rect.center().y - 9.0),
            egui::vec2(34.0, 18.0),
        );
        let track_fill = if enabled {
            accent_fill()
        } else {
            egui::Color32::from_rgb(44, 54, 70)
        };
        painter.rect_filled(track, 9.0, track_fill);
        let knob_x = if enabled {
            track.right() - 9.0
        } else {
            track.left() + 9.0
        };
        painter.circle_filled(
            egui::pos2(knob_x, track.center().y),
            6.5,
            egui::Color32::WHITE,
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// Строка настроек виджета в стиле строки Liquid Glass: иконка, название,
    /// пояснение и тумблер справа.
    fn widget_toggle_row(
        ui: &mut egui::Ui,
        enabled: bool,
        icon: SideIcon,
        title: &str,
        subtitle: &str,
    ) -> bool {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 46.0), egui::Sense::click());
        let hovered = response.hovered();
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(
                rect,
                8.0,
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 10),
            );
        }
        paint_side_icon(
            painter,
            icon,
            egui::pos2(rect.left() + 18.0, rect.center().y),
            if enabled { accent() } else { muted() },
        );
        let text_color = if enabled {
            primary_text()
        } else {
            egui::Color32::from_rgb(196, 206, 220)
        };
        painter.text(
            egui::pos2(rect.left() + 36.0, rect.center().y - 7.5),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(12.5),
            text_color,
        );
        painter.text(
            egui::pos2(rect.left() + 36.0, rect.center().y + 8.5),
            egui::Align2::LEFT_CENTER,
            subtitle,
            egui::FontId::proportional(10.0),
            muted(),
        );
        let track = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 10.0 - 34.0, rect.center().y - 9.0),
            egui::vec2(34.0, 18.0),
        );
        let track_fill = if enabled {
            accent_fill()
        } else {
            egui::Color32::from_rgb(44, 54, 70)
        };
        painter.rect_filled(track, 9.0, track_fill);
        let knob_x = if enabled {
            track.right() - 9.0
        } else {
            track.left() + 9.0
        };
        painter.circle_filled(
            egui::pos2(knob_x, track.center().y),
            6.5,
            egui::Color32::WHITE,
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// Строка настроек «Новогодний виджет».
    fn newyear_toggle_row(ui: &mut egui::Ui, enabled: bool) -> bool {
        Self::widget_toggle_row(
            ui,
            enabled,
            SideIcon::Sparkle,
            &i18n::tr("Новогодний виджет"),
            &i18n::tr("Ёлка, салют и обратный отсчёт до Нового года по часам ПК."),
        )
    }

    /// Строка настроек «Язык интерфейса» с выпадающим списком справа.
    fn language_row(
        ui: &mut egui::Ui,
        current: LanguageSetting,
        detected: UiLanguage,
    ) -> Option<LanguageSetting> {
        let mut chosen = None;
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(width, 46.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_height(46.0);
                let (icon_rect, _) =
                    ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                paint_side_icon(ui.painter(), SideIcon::Globe, icon_rect.center(), accent());
                ui.add_space(4.0);
                let label_w = (ui.available_width() - 214.0).max(140.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(label_w, 32.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.colored_label(
                            primary_text(),
                            egui::RichText::new(i18n::tr("Язык интерфейса")).size(12.5),
                        );
                        ui.colored_label(
                            muted(),
                            egui::RichText::new(i18n::tr(
                                "Язык применяется сразу, без перезапуска.",
                            ))
                            .size(10.0),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut choice = current;
                    ui.spacing_mut().interact_size.y = 28.0;
                    ui.spacing_mut().button_padding = egui::vec2(8.0, 4.0);
                    let combo_w = 190.0_f32.min((ui.available_width() - 8.0).max(120.0));
                    egui::ComboBox::from_id_salt("settings_language_select")
                        .selected_text(
                            egui::RichText::new(language_display_choice(choice, detected))
                                .size(11.5)
                                .color(primary_text()),
                        )
                        .width(combo_w)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut choice,
                                LanguageSetting::Auto,
                                language_display_choice(LanguageSetting::Auto, detected),
                            );
                            ui.selectable_value(
                                &mut choice,
                                LanguageSetting::Ru,
                                language_display_choice(LanguageSetting::Ru, detected),
                            );
                            ui.selectable_value(
                                &mut choice,
                                LanguageSetting::En,
                                language_display_choice(LanguageSetting::En, detected),
                            );
                        });
                    if choice != current {
                        chosen = Some(choice);
                    }
                });
            },
        );
        chosen
    }

    fn theme_row(ui: &mut egui::Ui, current: ThemeSetting) -> Option<ThemeSetting> {
        let mut choice = current;
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(width, 46.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                paint_side_icon(ui.painter(), SideIcon::Sparkle, rect.center(), accent());
                ui.add_space(8.0);
                ui.colored_label(
                    primary_text(),
                    egui::RichText::new(i18n::tr("Тема интерфейса")).size(12.5),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("settings_theme_select")
                        .selected_text(if choice == ThemeSetting::Dark {
                            i18n::tr("Тёмная")
                        } else {
                            i18n::tr("Светлая")
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut choice,
                                ThemeSetting::Dark,
                                i18n::tr("Тёмная"),
                            );
                            ui.selectable_value(
                                &mut choice,
                                ThemeSetting::Light,
                                i18n::tr("Светлая"),
                            );
                        });
                });
            },
        );
        (choice != current).then_some(choice)
    }
    /// Сегментированный переключатель «Простой / Расширенный» в шапке контента.
    fn mode_switch(ui: &mut egui::Ui, simple_mode: bool, id_salt: &str) -> Option<bool> {
        let seg_w = 78.0;
        let gap = 2.0;
        let height = 28.0;
        let total_w = seg_w * 2.0 + gap * 2.0 + 2.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(total_w, height), egui::Sense::hover());
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 9.0, bg_tile());
        painter.rect_stroke(
            rect,
            9.0,
            egui::Stroke::new(1.0_f32, border()),
            egui::StrokeKind::Inside,
        );
        let mut chosen = None;
        for (i, (is_simple, label)) in [
            (true, i18n::tr("Простой")),
            (false, i18n::tr("Расширенный")),
        ]
        .into_iter()
        .enumerate()
        {
            let seg = egui::Rect::from_min_size(
                egui::pos2(
                    rect.left() + gap + i as f32 * (seg_w + gap),
                    rect.top() + gap,
                ),
                egui::vec2(seg_w, height - gap * 2.0),
            );
            let resp = ui.interact(
                seg,
                ui.id().with((id_salt, "mode_seg", i)),
                egui::Sense::click(),
            );
            let active = simple_mode == is_simple;
            if active {
                painter.rect_filled(seg, 7.0, egui::Color32::from_rgb(36, 47, 63));
                painter.rect_stroke(
                    seg,
                    7.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(52, 68, 92)),
                    egui::StrokeKind::Inside,
                );
            } else if resp.hovered() {
                painter.rect_filled(
                    seg,
                    7.0,
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, 10),
                );
            }
            let color = if active { primary_text() } else { muted() };
            painter.text(
                seg.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(10.5),
                color,
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() && !active {
                chosen = Some(is_simple);
            }
        }
        chosen
    }

    /// Боковое меню в стиле референса: узкая тёмная панель ~160 px, брендовая
    /// плитка, основная навигация и блок «УПРАВЛЕНИЕ», внизу — компактный
    /// сезонный/новогодний виджет, «Расписания», «Параметры» и статус
    /// администратора. В режиме Liquid Glass панель становится полупрозрачной
    /// (без анимаций).
    fn ui_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(SIDEBAR_WIDTH)
            .frame(
                egui::Frame::new()
                    .fill(sidebar_fill())
                    .inner_margin(egui::Margin::symmetric(8, 12))
                    .stroke(egui::Stroke::new(1.0_f32, border())),
            )
            .show(ctx, |ui| {
                // Бренд: градиентная плитка 32×32 (x=16 от края окна) и название.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add_space(8.0);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                    paint_brand_tile(ui.painter(), rect);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.colored_label(
                            primary_text(),
                            egui::RichText::new("Scrub").size(15.5).strong(),
                        );
                        ui.colored_label(
                            muted(),
                            egui::RichText::new(format!(
                                "v{}  •  Windows 11",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .size(9.0),
                        );
                    });
                });

                // Бренд → навигация: 16 px (6 px item spacing + 10 px add_space).
                ui.add_space(10.0);

                // Навигация собрана в компактные группы с увеличенными зонами нажатия.
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.colored_label(
                        muted(),
                        egui::RichText::new(i18n::tr("РАЗДЕЛЫ")).size(8.5).strong(),
                    );
                });
                ui.add_space(4.0);
                // Навигация прокручивается, если окно совсем низкое; низ закреплён.
                // Под виджет внизу бокового меню резервируем место, чтобы он не
                // перекрывал пункты навигации и оставался виден на всех вкладках.
                let widget_slot = if self.seasonal_widget || self.newyear_widget {
                    SIDEBAR_WIDGET_HEIGHT + 14.0
                } else {
                    0.0
                };
                let nav_max_height = (ui.available_height() - 118.0 - widget_slot).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("sidebar_nav_scroll")
                    .max_height(nav_max_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        let main_nav = [
                            (Tab::Dashboard, SideIcon::Home, i18n::tr("Главная")),
                            (Tab::Clean, SideIcon::Clean, i18n::tr("Очистка")),
                            (Tab::Apps, SideIcon::Apps, i18n::tr("Программы")),
                            (Tab::Leftovers, SideIcon::Search, i18n::tr("Остатки")),
                            (Tab::Startup, SideIcon::Startup, i18n::tr("Автозагрузка")),
                        ];
                        for (tab, icon, label) in main_nav {
                            if Self::sidebar_nav_item(ui, icon, &label, self.tab == tab) {
                                self.tab = tab;
                                self.ensure_tab_data(tab);
                            }
                        }

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            ui.colored_label(
                                egui::Color32::from_rgb(104, 116, 136),
                                egui::RichText::new(i18n::tr("УПРАВЛЕНИЕ"))
                                    .size(8.5)
                                    .strong(),
                            );
                        });
                        ui.add_space(2.0);
                        let manage_nav = [
                            (Tab::Tools, SideIcon::Tools, i18n::tr("Инструменты")),
                            (Tab::Tweaks, SideIcon::Sliders, i18n::tr("Твики")),
                        ];
                        for (tab, icon, label) in manage_nav {
                            if Self::sidebar_nav_item(ui, icon, &label, self.tab == tab) {
                                self.tab = tab;
                                self.ensure_tab_data(tab);
                            }
                        }
                    });

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    // Снизу вверх: статус администратора → «Параметры» → «Расписания».
                    Self::sidebar_admin_pill(ui, self.is_admin);
                    ui.add_space(8.0);
                    if Self::sidebar_nav_item(
                        ui,
                        SideIcon::Gear,
                        &i18n::tr("Параметры"),
                        self.tab == Tab::Settings,
                    ) {
                        self.tab = Tab::Settings;
                        self.ensure_tab_data(Tab::Settings);
                    }
                    ui.add_space(3.0);
                    if Self::sidebar_nav_item(
                        ui,
                        SideIcon::Calendar,
                        &i18n::tr("Расписания"),
                        self.tab == Tab::Schedules,
                    ) {
                        self.tab = Tab::Schedules;
                        self.ensure_tab_data(Tab::Schedules);
                    }
                    if self.seasonal_widget || self.newyear_widget {
                        ui.add_space(8.0);
                        self.ui_sidebar_widget(ui);
                    }
                });
            });
    }

    /// Иконка в мягкой синей плитке (для карточек на главной).
    fn paint_icon_tile(
        painter: &egui::Painter,
        rect: egui::Rect,
        icon: SideIcon,
        color: egui::Color32,
    ) {
        painter.rect_filled(
            rect,
            9.0,
            egui::Color32::from_rgba_unmultiplied(59, 130, 246, 34),
        );
        painter.rect_stroke(
            rect,
            9.0,
            egui::Stroke::new(
                1.0_f32,
                egui::Color32::from_rgba_unmultiplied(96, 160, 255, 56),
            ),
            egui::StrokeKind::Inside,
        );
        paint_side_icon(painter, icon, rect.center(), color);
    }

    /// Стрелка «↗» в правом верхнем углу карточки.
    fn paint_arrow_ne(painter: &egui::Painter, tip: egui::Pos2, color: egui::Color32) {
        let s = egui::Stroke::new(1.6_f32, color);
        painter.line_segment([tip + egui::vec2(-7.0, 7.0), tip], s);
        painter.line_segment([tip + egui::vec2(-7.0, 0.0), tip], s);
        painter.line_segment([tip + egui::vec2(0.0, 7.0), tip], s);
    }

    /// Стрелка «→» в правой части карточки-подсказки.
    fn paint_arrow_right(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
        let s = egui::Stroke::new(1.6_f32, color);
        let tip = center + egui::vec2(7.0, 0.0);
        painter.line_segment([center + egui::vec2(-7.0, 0.0), tip], s);
        painter.line_segment([tip + egui::vec2(-6.0, -5.0), tip], s);
        painter.line_segment([tip + egui::vec2(-6.0, 5.0), tip], s);
    }

    /// Большая карточка-действие на главной (три в ряд, как на референсе).
    fn simple_feature_card(
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        icon: SideIcon,
        title: &str,
        desc: &str,
        footnote: &str,
    ) -> bool {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
        let enabled = ui.is_enabled();
        let hovered = enabled && response.hovered();
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            14.0,
            if hovered {
                egui::Color32::from_rgb(24, 31, 42)
            } else {
                bg_card()
            },
        );
        painter.rect_stroke(
            rect,
            14.0,
            egui::Stroke::new(
                1.0_f32,
                if hovered {
                    egui::Color32::from_rgba_unmultiplied(88, 156, 255, 120)
                } else {
                    border()
                },
            ),
            egui::StrokeKind::Inside,
        );
        Self::paint_icon_tile(
            painter,
            egui::Rect::from_min_size(rect.min + egui::vec2(16.0, 16.0), egui::vec2(34.0, 34.0)),
            icon,
            accent(),
        );
        Self::paint_arrow_ne(
            painter,
            egui::pos2(rect.right() - 18.0, rect.top() + 18.0),
            if hovered { accent() } else { muted() },
        );
        let text_x = rect.left() + 16.0;
        // Ограничение 256 px переносит длинный заголовок второй карточки на две
        // строки, как на референсе, не задевая короткие заголовки соседних.
        let title_wrap = (width - 56.0).min(256.0);
        let wrap = width - 32.0;
        let title_galley = painter.layout(
            title.to_string(),
            egui::FontId::proportional(16.0),
            primary_text(),
            title_wrap,
        );
        let title_y = rect.top() + 60.0;
        let title_h = title_galley.size().y;
        painter.galley(egui::pos2(text_x, title_y), title_galley, primary_text());
        let desc_galley = painter.layout(
            desc.to_string(),
            egui::FontId::proportional(10.5),
            muted(),
            wrap,
        );
        painter.galley(
            egui::pos2(text_x, title_y + title_h + 6.0),
            desc_galley,
            muted(),
        );
        let foot_color = egui::Color32::from_rgb(112, 124, 144);
        let foot_galley = painter.layout(
            footnote.to_string(),
            egui::FontId::proportional(10.0),
            foot_color,
            wrap,
        );
        painter.galley(
            egui::pos2(text_x, rect.bottom() - 12.0 - foot_galley.size().y),
            foot_galley,
            foot_color,
        );
        if enabled {
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        } else {
            false
        }
    }

    /// Левая карточка нижнего ряда на главной: подсказка-действие с иконкой
    /// календаря, текстом по центру и стрелкой «→» справа.
    fn simple_tip_card(
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        icon: SideIcon,
        title: &str,
        desc: &str,
    ) -> bool {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
        let enabled = ui.is_enabled();
        let hovered = enabled && response.hovered();
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            14.0,
            if hovered {
                egui::Color32::from_rgb(21, 27, 37)
            } else {
                bg_card()
            },
        );
        painter.rect_stroke(
            rect,
            14.0,
            egui::Stroke::new(
                1.0_f32,
                if hovered {
                    egui::Color32::from_rgba_unmultiplied(88, 156, 255, 110)
                } else {
                    border()
                },
            ),
            egui::StrokeKind::Inside,
        );
        let tile = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 18.0, rect.center().y - 15.0),
            egui::vec2(30.0, 30.0),
        );
        Self::paint_icon_tile(painter, tile, icon, accent());
        let text_x = rect.left() + 60.0;
        let wrap = (width - 60.0 - 32.0).max(80.0);
        let title_galley = painter.layout(
            title.to_string(),
            egui::FontId::proportional(12.0),
            primary_text(),
            wrap,
        );
        let desc_galley = painter.layout(
            desc.to_string(),
            egui::FontId::proportional(10.5),
            muted(),
            wrap,
        );
        let title_h = title_galley.size().y;
        let block_h = title_h + 4.0 + desc_galley.size().y;
        let block_top = rect.center().y - block_h * 0.5;
        painter.galley(egui::pos2(text_x, block_top), title_galley, primary_text());
        painter.galley(
            egui::pos2(text_x, block_top + title_h + 4.0),
            desc_galley,
            muted(),
        );
        Self::paint_arrow_right(
            painter,
            egui::pos2(rect.right() - 18.0, rect.center().y),
            if hovered { accent() } else { muted() },
        );
        if enabled {
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        } else {
            false
        }
    }

    /// Правая синяя карточка нижнего ряда: быстрая очистка системы.
    fn simple_quick_clean_card(
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        rules_count: usize,
    ) -> bool {
        let enabled = ui.is_enabled();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 14.0, egui::Color32::from_rgb(16, 31, 56));
        let glow_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.center().y - 6.0),
            egui::pos2(rect.left() + width * 0.62, rect.bottom() - 1.0),
        );
        painter.rect_filled(
            glow_rect,
            13.0,
            egui::Color32::from_rgba_unmultiplied(37, 111, 245, 46),
        );
        painter.rect_stroke(
            rect,
            14.0,
            egui::Stroke::new(
                1.0_f32,
                egui::Color32::from_rgba_unmultiplied(76, 141, 255, 90),
            ),
            egui::StrokeKind::Inside,
        );
        let left = rect.left() + 18.0;
        let wrap = width - 36.0;
        painter.text(
            egui::pos2(left, rect.top() + 14.0),
            egui::Align2::LEFT_TOP,
            i18n::tr("БЫСТРАЯ ОЧИСТКА СИСТЕМЫ"),
            egui::FontId::proportional(9.0),
            accent(),
        );
        let title_galley = painter.layout(
            i18n::tr("Запустите мгновенное сканирование Scrub"),
            egui::FontId::proportional(12.0),
            primary_text(),
            wrap,
        );
        let title_y = rect.top() + 30.0;
        let title_h = title_galley.size().y;
        painter.galley(egui::pos2(left, title_y), title_galley, primary_text());
        let desc = crate::trf!(
            "Очистка {} типов мусора, кэша и системных логов в один клик.",
            rules_count
        );
        let desc_galley = painter.layout(desc, egui::FontId::proportional(10.0), muted(), wrap);
        painter.galley(
            egui::pos2(left, title_y + title_h + 3.0),
            desc_galley,
            muted(),
        );

        let btn = egui::Rect::from_min_size(
            egui::pos2(left, rect.bottom() - 14.0 - 28.0),
            egui::vec2(146.0, 28.0),
        );
        let btn_resp = ui.interact(
            btn,
            ui.id().with("simple_quick_clean_btn"),
            egui::Sense::click(),
        );
        let btn_hover = enabled && btn_resp.hovered();
        let btn_fill = if !enabled {
            egui::Color32::from_rgb(34, 56, 96)
        } else if btn_hover {
            egui::Color32::from_rgb(56, 132, 255)
        } else {
            accent_fill()
        };
        let p = ui.painter();
        p.rect_filled(btn, 8.0, btn_fill);
        p.text(
            btn.center(),
            egui::Align2::CENTER_CENTER,
            i18n::tr("Запустить очистку →"),
            egui::FontId::proportional(10.5),
            egui::Color32::WHITE,
        );
        if btn_hover {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            btn_resp.clicked()
        } else {
            false
        }
    }

    /// Главный экран простого режима в стиле референса: приветственный блок
    /// в две строки, три крупные карточки-действия, разделитель и нижний ряд
    /// с подсказкой о расписаниях и быстрой очисткой.
    fn ui_simple_dashboard(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                // Ограничение 560 px заставляет заголовок 30 px переноситься
                // на вторую строку после «работать», как на референсе.
                let hero_width = ui.available_width().min(560.0);
                ui.scope(|ui| {
                    ui.set_max_width(hero_width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.colored_label(
                        accent(),
                        egui::RichText::new(i18n::tr("ЧИСТОТА И СКОРОСТЬ. ЛУЧШЕ ДЕНЬ ЗА ДНЁМ."))
                            .size(10.0)
                            .strong(),
                    );
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(i18n::tr(
                                "Что поможет вашему ПК работать лучше?",
                            ))
                            .size(30.0)
                            .color(primary_text()),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(i18n::tr(
                                "Выберите, что вы хотите улучшить. Scrub поможет освободить место и ускорить систему.",
                            ))
                            .size(12.0)
                            .color(muted()),
                        )
                        .wrap(),
                    );
                });
                // Отступ до карточек: ~77 px + 6 px item spacing → разделитель
                // нижнего ряда попадает на y≈486 при окне 1366×736.
                // Виджеты закреплены в боковом меню и раскладку «Главной» не сдвигают.
                ui.add_space(77.0);

                let rules_count = self.rules_file.as_ref().map_or(0, |r| r.rules.len());
                let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
                let disk_root = format!("{}\\", system_drive.trim_end_matches('\\'));
                let free_text = match system::disk_space(&disk_root) {
                    Some((free, _)) => cleaner::format_bytes(free),
                    None => "—".to_string(),
                };
                let actions_enabled = !self.clean_busy
                    && !self.leftovers_busy
                    && !self.tools_busy
                    && self.uninstalling_name.is_none();

                let mut clicked: Option<u8> = None;
                let gap = 12.0;
                let avail = ui.available_width();
                let card_w = ((avail - gap * 2.0) / 3.0).floor().max(160.0);
                // На узком окне подписи переносятся в две строки — даём карточкам запас по высоте.
                let card_h = if card_w < 236.0 { 204.0 } else { 182.0 };
                let left_w = ((avail - gap) * 0.52).floor().max(240.0);
                let right_w = (avail - gap - left_w).max(240.0);
                let row_h = if right_w < 310.0 { 150.0 } else { 132.0 };

                ui.add_enabled_ui(actions_enabled, |ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.horizontal(|ui| {
                        if Self::simple_feature_card(
                            ui,
                            card_w,
                            card_h,
                            SideIcon::Broom,
                            &i18n::tr("Мне нужно больше места"),
                            &i18n::tr("Очистка кэша, Корзины, временных файлов и мусора."),
                            &crate::trf!(
                                "{} правил очистки  •  Доступно {}",
                                rules_count,
                                free_text
                            ),
                        ) {
                            clicked = Some(0);
                        }
                        if Self::simple_feature_card(
                            ui,
                            card_w,
                            card_h,
                            SideIcon::Bolt,
                            &i18n::tr("Кажется, система немного медленная"),
                            &i18n::tr("Оптимизация автозагрузки, ускорение и системные твики."),
                            &i18n::tr("8 инструментов производительности"),
                        ) {
                            clicked = Some(1);
                        }
                        if Self::simple_feature_card(
                            ui,
                            card_w,
                            card_h,
                            SideIcon::Search,
                            &i18n::tr("Я хочу очистить остатки программ"),
                            &i18n::tr("Поиск хвостов в AppData/ProgramData и реестре."),
                            &i18n::tr("Безопасное удаление следов"),
                        ) {
                            clicked = Some(2);
                        }
                    });
                    ui.add_space(12.0);
                    let (line_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 1.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(line_rect, 0.0, border());
                    ui.add_space(7.0);
                    ui.horizontal(|ui| {
                        if Self::simple_tip_card(
                            ui,
                            left_w,
                            row_h,
                            SideIcon::Calendar,
                            &i18n::tr("Сделайте заботу небольшой привычкой."),
                            &i18n::tr(
                                "Настройте регулярное обслуживание по расписанию, чтобы ПК всегда оставался чистым.",
                            ),
                        ) {
                            clicked = Some(3);
                        }
                        if Self::simple_quick_clean_card(ui, right_w, row_h, rules_count) {
                            clicked = Some(4);
                        }
                    });
                });

                match clicked {
                    Some(0) => {
                        if !self.clean_busy {
                            self.pending_confirm = Some(ConfirmAction::CleanAll);
                        }
                    }
                    Some(1) => {
                        if !self.clean_busy {
                            self.pending_confirm = Some(ConfirmAction::Optimize);
                        }
                    }
                    Some(2) => {
                        self.tab = Tab::Leftovers;
                        self.ensure_tab_data(Tab::Leftovers);
                    }
                    Some(3) => {
                        self.tab = Tab::Schedules;
                        self.ensure_tab_data(Tab::Schedules);
                    }
                    Some(4)
                        if !self.clean_busy => {
                            self.pending_confirm = Some(ConfirmAction::CleanQuick);
                        }
                    _ => {}
                }

                if self.clean_busy {
                    ui.add_space(18.0);
                    self.ui_clean_progress(ui, 400.0);
                }

                if let Some(report) = &self.clean_report {
                    let text = self.clean_result_text(report);
                    ui.add_space(16.0);
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(14.0)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.colored_label(
                                green(),
                                egui::RichText::new(text).size(15.0).strong(),
                            );
                        });
                }

                if self.clean_history.runs > 0 {
                    ui.add_space(10.0);
                    ui.colored_label(
                        muted(),
                        crate::trf!(
                            "Всего за всё время: запусков — {}, в Корзину — {} файлов ({}).",
                            self.clean_history.runs,
                            self.clean_history.total_files_deleted,
                            cleaner::format_bytes(self.clean_history.total_bytes_deleted)
                        ),
                    );
                }
            });
    }

    /// Компактный сезонный/новогодний виджет внизу бокового меню: закреплён
    /// над «Расписаниями», поэтому виден на любой вкладке. Сцена строго по
    /// сезону с локальных часов ПК: в период паузы — нейтральная сцена, весной — распускающиеся
    /// на ветвях листья и цветы, летом — солнце, осенью — листопад. Ёлка с
    /// гирляндами и салют показываются только 31 декабря и 1 января (или если
    /// включён один новогодний виджет); в декабре в подписи — обратный отсчёт.
    /// Ничего не меняет в системе и не обращается к сети.
    fn ui_sidebar_widget(&mut self, ui: &mut egui::Ui) {
        let Some(dt) = self.season_now.or_else(extras::local_now) else {
            return;
        };
        self.season_now = Some(dt);
        let season = season::Season::from_date(&dt);
        let phase = newyear::NewYearPhase::from_date(&dt);
        if matches!(season, season::Season::Neutral) && !phase.is_holiday() && !self.newyear_widget
        {
            return;
        }
        let time = ui.input(|i| i.time) as f32;
        let holiday = phase.is_holiday();
        // Ёлка и салют — только в праздничные дни, а если сезонный виджет
        // выключен, новогодний работает как раньше круглый год.
        let show_newyear_scene = self.newyear_widget && (!self.seasonal_widget || holiday);

        let width = ui.available_width().max(96.0);
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(width, SIDEBAR_WIDGET_HEIGHT),
            egui::Sense::hover(),
        );
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 10.0, bg_card());
        painter.rect_stroke(
            rect,
            10.0,
            egui::Stroke::new(1.0_f32, border()),
            egui::StrokeKind::Inside,
        );

        let (icon, title, accent_color) = if show_newyear_scene {
            let icon = if holiday { "🎆" } else { "🎄" };
            let color = if holiday {
                egui::Color32::from_rgb(255, 214, 110)
            } else {
                egui::Color32::from_rgb(130, 200, 255)
            };
            (icon, i18n::tr("Новый год"), color)
        } else {
            (
                season.emoji(),
                i18n::tr(season.label()),
                season_accent(season),
            )
        };
        let header_y = rect.top() + 12.5;
        painter.text(
            egui::pos2(rect.left() + 8.5, header_y),
            egui::Align2::LEFT_CENTER,
            format!("{icon} {title}"),
            egui::FontId::proportional(11.5),
            accent_color,
        );
        painter.text(
            egui::pos2(rect.right() - 8.5, header_y),
            egui::Align2::RIGHT_CENTER,
            season::time_text(&dt),
            egui::FontId::proportional(9.0),
            muted(),
        );

        let scene_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 6.0, rect.top() + 23.0),
            egui::pos2(rect.right() - 6.0, rect.top() + 122.0),
        );
        let scene_painter = painter.with_clip_rect(scene_rect);
        if show_newyear_scene {
            Self::paint_newyear_scene(&scene_painter, scene_rect, phase, time);
        } else {
            Self::paint_season_scene(&scene_painter, scene_rect, season, time);
        }

        painter.text(
            egui::pos2(rect.center().x, rect.top() + 130.5),
            egui::Align2::CENTER_CENTER,
            season::date_text(&dt),
            egui::FontId::proportional(9.0),
            muted(),
        );

        let (footer, footer_color) = if show_newyear_scene {
            let text = match phase {
                newyear::NewYearPhase::Countdown(_) => {
                    format!("🎄 {}", crate::trf!("До Нового года: {} дн.", phase.days()))
                }
                newyear::NewYearPhase::Eve => {
                    format!("🎄 {}", i18n::tr("Новый год уже завтра!"))
                }
                newyear::NewYearPhase::Holiday => {
                    format!("🎆 {}", i18n::tr("С Новым годом!"))
                }
            };
            (text, accent_color)
        } else if self.newyear_widget && dt.month == 12 {
            (
                format!("🎄 {}", crate::trf!("До Нового года: {} дн.", phase.days())),
                egui::Color32::from_rgb(130, 200, 255),
            )
        } else {
            (i18n::tr(season.caption()), muted())
        };
        let footer_galley = painter.layout(
            footer,
            egui::FontId::proportional(9.0),
            footer_color,
            (rect.width() - 16.0).max(40.0),
        );
        painter.galley(
            egui::pos2(rect.left() + 8.0, rect.top() + 141.0),
            footer_galley,
            footer_color,
        );
    }

    /// Сезонная атмосфера по всему окну приложения: рисуется поверх панелей,
    /// но под модальными окнами (`Order::Middle`), не перехватывает клики и
    /// ничего не меняет в системе и не обращается к сети. В период паузы — нейтральный фон
    /// без сезонных эффектов,
    /// весной — распускающиеся зелёные листья и восходящие искорки, летом —
    /// солнце и золотые искорки, осенью — кружащийся листопад; 31 декабря и
    /// 1 января при включённом новогоднем виджете добавляется салют.
    fn paint_ambient_overlay(&self, ctx: &egui::Context) {
        if !self.seasonal_widget && !self.newyear_widget {
            return;
        }
        let Some(dt) = self.season_now.or_else(extras::local_now) else {
            return;
        };
        let season = season::Season::from_date(&dt);
        let phase = newyear::NewYearPhase::from_date(&dt);
        if matches!(season, season::Season::Neutral) && !phase.is_holiday() && !self.newyear_widget
        {
            return;
        }
        let holiday = phase.is_holiday();
        // Если сезонный виджет выключен, атмосферу показываем только в
        // новогодние праздники, чтобы сезонные эффекты не появлялись вне своего периода.
        if !self.seasonal_widget && !(self.newyear_widget && holiday) {
            return;
        }
        let rect = ctx.screen_rect();
        if rect.width() < 10.0 || rect.height() < 10.0 {
            return;
        }
        let time = ctx.input(|i| i.time) as f32;
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("scrub_season_ambient"));
        let painter = ctx.layer_painter(layer).with_clip_rect(rect);
        let newyear_phase = if self.newyear_widget {
            Some(phase)
        } else {
            None
        };
        Self::paint_ambient_scene(&painter, rect, season, newyear_phase, time);
    }

    /// Рисует частицы сезонной атмосферы по всему прямоугольнику окна.
    /// Размеры и плотность зависят от площади и высоты окна.
    fn paint_ambient_scene(
        painter: &egui::Painter,
        rect: egui::Rect,
        season: season::Season,
        newyear_phase: Option<newyear::NewYearPhase>,
        time: f32,
    ) {
        use std::f32::consts::TAU;

        let w = rect.width();
        let h = rect.height();
        let u = (h / 700.0).clamp(0.7, 1.8);
        let area = w * h;
        let show_holiday = matches!(newyear_phase, Some(p) if p.is_holiday());

        match season {
            season::Season::Neutral => {}
            season::Season::Spring => {
                // Нежное зелёное сияние и молодые листья, которые плавно
                // раскрываются (растут) и покачиваются по всему окну.
                Self::paint_soft_glow(
                    painter,
                    egui::pos2(rect.left() + 110.0 * u, rect.bottom() - 90.0 * u),
                    150.0 * u,
                    egui::Color32::from_rgb(134, 239, 172),
                );
                let leaf_colors = [
                    egui::Color32::from_rgb(134, 239, 172),
                    egui::Color32::from_rgb(74, 222, 128),
                    egui::Color32::from_rgb(163, 230, 53),
                    egui::Color32::from_rgb(52, 211, 153),
                    egui::Color32::from_rgb(190, 242, 100),
                ];
                let leaf_count = (area / 27_000.0).round().clamp(14.0, 46.0) as u32;
                for i in 0..leaf_count {
                    let s = i + 1;
                    let x0 = Self::hash01(s * 11 + 3);
                    let y0 = Self::hash01(s * 11 + 4);
                    let bx = rect.left() + (0.02 + x0 * 0.96) * w;
                    let by = rect.top() + (0.03 + y0 * 0.94) * h;
                    let sway = (6.0 + Self::hash01(s * 11 + 5) * 12.0) * u;
                    let bob = (4.0 + Self::hash01(s * 11 + 6) * 9.0) * u;
                    let speed = 0.55 + Self::hash01(s * 11 + 1) * 0.55;
                    let open = 0.5 - 0.5 * (time * speed + Self::hash01(s * 11 + 2) * TAU).cos();
                    let grow = 0.30 + 0.70 * open;
                    let len = (4.8 + Self::hash01(s * 11 + 7) * 3.8) * grow * u;
                    let wid = len * 0.48;
                    let pos = egui::pos2(
                        bx + sway * (time * 0.35 + y0 * TAU).sin(),
                        by + bob * (time * 0.4 + x0 * TAU).sin(),
                    );
                    let angle =
                        Self::hash01(s * 11 + 8) * TAU + 0.25 * (time * 0.5 + i as f32).sin();
                    let dir = egui::vec2(angle.cos(), angle.sin());
                    let perp = egui::vec2(-dir.y, dir.x);
                    let pts = vec![
                        pos + dir * len,
                        pos + dir * (len * 0.3) + perp * wid,
                        pos - dir * (len * 0.55) + perp * (wid * 0.72),
                        pos - dir * (len * 0.85),
                        pos - dir * (len * 0.55) - perp * (wid * 0.72),
                        pos + dir * (len * 0.3) - perp * wid,
                    ];
                    let base = leaf_colors[i as usize % leaf_colors.len()];
                    let alpha = (55.0 + 70.0 * open) as u8;
                    let color =
                        egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
                    painter.add(egui::Shape::convex_polygon(
                        pts,
                        color,
                        egui::Stroke::new(
                            (0.5 * u).clamp(0.35, 0.8),
                            egui::Color32::from_rgba_unmultiplied(22, 101, 52, alpha / 2),
                        ),
                    ));
                }
                // Восходящие лёгкие искорки (пыльца).
                let mote_count = (area / 26_000.0).round().clamp(12.0, 40.0) as u32;
                let rise_h = h + 20.0 * u;
                for i in 0..mote_count {
                    let s = i + 1;
                    let speed = 0.02 + Self::hash01(s * 5 + 1) * 0.035;
                    let phase = Self::hash01(s * 5 + 2);
                    let x0 = Self::hash01(s * 5 + 3);
                    let sway = (10.0 + Self::hash01(s * 5 + 4) * 22.0) * u;
                    let rad = (0.8 + Self::hash01(s * 5 + 5) * 1.3) * u;
                    let y = rect.bottom() - ((phase + time * speed).rem_euclid(1.0)) * rise_h;
                    let x = rect.left() + x0 * w + sway * (time * 0.4 + phase * TAU).sin();
                    let alpha = (35.0 + Self::hash01(s * 5 + 6) * 70.0) as u8;
                    painter.circle_filled(
                        egui::pos2(x, y),
                        rad,
                        egui::Color32::from_rgba_unmultiplied(214, 250, 170, alpha),
                    );
                }
            }
            season::Season::Summer => {
                // Тёплое солнце в правом нижнем углу и восходящие золотые искорки.
                let sun = egui::pos2(rect.right() - 54.0 * u, rect.bottom() - 46.0 * u);
                let sun_r = 18.0 * u;
                Self::paint_soft_glow(
                    painter,
                    sun,
                    145.0 * u,
                    egui::Color32::from_rgb(255, 205, 100),
                );
                let rays = 14;
                for i in 0..rays {
                    let a = time * 0.18 + i as f32 * TAU / rays as f32;
                    let pulse = 0.5 + 0.5 * (time * 1.4 + i as f32 * 1.9).sin();
                    let d1 = egui::vec2(a.cos(), a.sin()) * (sun_r * 1.25);
                    let d2 = egui::vec2(a.cos(), a.sin()) * (sun_r * (1.55 + pulse * 0.5));
                    painter.line_segment(
                        [sun + d1, sun + d2],
                        egui::Stroke::new(
                            (1.6 * u).clamp(0.9, 2.2),
                            egui::Color32::from_rgba_unmultiplied(255, 214, 112, 80),
                        ),
                    );
                }
                painter.circle_filled(
                    sun,
                    sun_r,
                    egui::Color32::from_rgba_unmultiplied(255, 210, 94, 70),
                );
                painter.circle_filled(
                    sun,
                    sun_r * 0.62,
                    egui::Color32::from_rgba_unmultiplied(255, 235, 170, 90),
                );
                let count = (area / 15_000.0).round().clamp(22.0, 70.0) as u32;
                let rise_h = h + 20.0 * u;
                for i in 0..count {
                    let s = i + 1;
                    let speed = 0.018 + Self::hash01(s * 5 + 1) * 0.03;
                    let phase = Self::hash01(s * 5 + 2);
                    let x0 = Self::hash01(s * 5 + 3);
                    let sway = (9.0 + Self::hash01(s * 5 + 4) * 22.0) * u;
                    let rad = (0.9 + Self::hash01(s * 5 + 5) * 1.7) * u;
                    let y = rect.bottom() - ((phase + time * speed).rem_euclid(1.0)) * rise_h;
                    let x = rect.left() + x0 * w + sway * (time * 0.45 + phase * TAU).sin();
                    let tw = 0.55 + 0.45 * (time * 1.8 + phase * TAU).sin();
                    let alpha = ((35.0 + Self::hash01(s * 5 + 6) * 70.0) * tw) as u8;
                    let color = if i % 6 == 0 {
                        egui::Color32::from_rgba_unmultiplied(255, 238, 170, alpha)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(255, 224, 140, alpha)
                    };
                    let pos = egui::pos2(x, y);
                    painter.circle_filled(pos, rad, color);
                    if i % 6 == 0 {
                        let arm = rad * 2.4;
                        let stroke = egui::Stroke::new((0.8 * u).clamp(0.5, 1.0), color);
                        painter.line_segment(
                            [pos - egui::vec2(arm, 0.0), pos + egui::vec2(arm, 0.0)],
                            stroke,
                        );
                        painter.line_segment(
                            [pos - egui::vec2(0.0, arm), pos + egui::vec2(0.0, arm)],
                            stroke,
                        );
                    }
                }
            }
            season::Season::Autumn => {
                // Тёплое сияние и кружащийся листопад по всему окну.
                Self::paint_soft_glow(
                    painter,
                    egui::pos2(rect.left() + 120.0 * u, rect.bottom() - 80.0 * u),
                    165.0 * u,
                    egui::Color32::from_rgb(245, 158, 90),
                );
                let leaf_colors = [
                    egui::Color32::from_rgb(245, 158, 66),
                    egui::Color32::from_rgb(251, 191, 36),
                    egui::Color32::from_rgb(239, 108, 77),
                    egui::Color32::from_rgb(250, 204, 90),
                    egui::Color32::from_rgb(196, 112, 58),
                ];
                let count = (area / 15_500.0).round().clamp(22.0, 72.0) as u32;
                let span_h = h + 30.0 * u;
                for i in 0..count {
                    let s = i + 1;
                    let speed = 0.034 + Self::hash01(s * 9 + 1) * 0.048;
                    let phase = Self::hash01(s * 9 + 2);
                    let x0 = Self::hash01(s * 9 + 3);
                    let sway = (14.0 + Self::hash01(s * 9 + 4) * 34.0) * u;
                    let len = (4.4 + Self::hash01(s * 9 + 5) * 3.6) * u;
                    let wid = len * 0.46;
                    let spin = 0.4 + Self::hash01(s * 9 + 6) * 0.9;
                    let wobble = 0.55 + Self::hash01(s * 9 + 7) * 0.75;
                    let y =
                        rect.top() - 16.0 * u + ((phase + time * speed).rem_euclid(1.0)) * span_h;
                    let x = rect.left() + x0 * w + sway * (time * wobble + phase * TAU).sin();
                    let pos = egui::pos2(x.clamp(rect.left() + 4.0, rect.right() - 4.0), y);
                    let angle = phase * TAU + time * spin;
                    let dir = egui::vec2(angle.cos(), angle.sin());
                    let perp = egui::vec2(-dir.y, dir.x);
                    let pts = vec![
                        pos + dir * len,
                        pos + dir * (len * 0.35) + perp * wid,
                        pos - dir * (len * 0.35) + perp * (wid * 0.85),
                        pos - dir * len,
                        pos - dir * (len * 0.35) - perp * (wid * 0.85),
                        pos + dir * (len * 0.35) - perp * wid,
                    ];
                    let base = leaf_colors[i as usize % leaf_colors.len()];
                    let alpha = (64.0 + Self::hash01(s * 9 + 8) * 76.0) as u8;
                    let color =
                        egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
                    painter.add(egui::Shape::convex_polygon(
                        pts,
                        color,
                        egui::Stroke::new(
                            (0.5 * u).clamp(0.35, 0.8),
                            egui::Color32::from_rgba_unmultiplied(60, 28, 12, alpha / 2),
                        ),
                    ));
                    painter.line_segment(
                        [pos - dir * (len * 0.72), pos + dir * (len * 0.72)],
                        egui::Stroke::new(
                            (0.5 * u).clamp(0.35, 0.8),
                            egui::Color32::from_rgba_unmultiplied(60, 28, 12, alpha / 2),
                        ),
                    );
                }
            }
        }

        // Праздничный салют 31 декабря и 1 января (при включённом новогоднем виджете).
        if show_holiday {
            let bursts = [
                (
                    0.16_f32,
                    0.20_f32,
                    0.0_f32,
                    egui::Color32::from_rgb(255, 120, 170),
                ),
                (0.38, 0.13, 1.2, egui::Color32::from_rgb(120, 220, 255)),
                (0.72, 0.18, 2.1, egui::Color32::from_rgb(255, 214, 110)),
                (0.88, 0.26, 3.0, egui::Color32::from_rgb(186, 150, 255)),
            ];
            for (bx, by, offset, color) in bursts {
                let center = egui::pos2(rect.left() + w * bx, rect.top() + h * by);
                let progress = ((time * 0.30 + offset * 0.27) % 1.0 + 1.0) % 1.0;
                let max_r = (h * 0.16).clamp(26.0, 92.0);
                let radius = max_r * (0.30 + 0.70 * progress);
                let fade = (1.0 - progress * 0.75).clamp(0.18, 1.0);
                Self::paint_soft_glow(painter, center, radius * 0.65, color);
                let rays = 12;
                for k in 0..rays {
                    let a = k as f32 * TAU / rays as f32 + offset;
                    let dir = egui::vec2(a.cos(), a.sin());
                    let outer = radius
                        * (0.74 + 0.26 * Self::hash01(k as u32 * 19 + offset.to_bits() % 821 + 7));
                    let ray_color = egui::Color32::from_rgba_unmultiplied(
                        color.r(),
                        color.g(),
                        color.b(),
                        (175.0 * fade) as u8,
                    );
                    let inner = center + dir * (radius * 0.22);
                    let tip = center + dir * outer;
                    painter.line_segment(
                        [inner, tip],
                        egui::Stroke::new((1.3 * u).clamp(0.9, 1.8), ray_color),
                    );
                    painter.circle_filled(tip, (1.3 * u).clamp(0.8, 1.6), ray_color);
                }
            }
        }
    }

    /// Рисует новогоднюю сцену: звёздное небо, салют в праздничные дни,
    /// снежную поляну, ёлку с гирляндами, игрушками и звездой, снегопад.
    /// Размеры относительны высоте сцены, поэтому сцена корректно выглядит и
    /// в компактном виджете бокового меню (132×88), и в широкой карточке.
    fn paint_newyear_scene(
        painter: &egui::Painter,
        rect: egui::Rect,
        phase: newyear::NewYearPhase,
        time: f32,
    ) {
        use std::f32::consts::{FRAC_PI_2, PI, TAU};

        let corner = (rect.height() * 0.085).clamp(6.0, 12.0);
        painter.rect_filled(rect, corner, egui::Color32::from_rgb(13, 18, 38));
        let pad_x = (rect.width() * 0.055).clamp(4.0, 14.0);
        let pad_y = (rect.height() * 0.07).clamp(4.0, 10.0);
        let area = rect.shrink2(egui::vec2(pad_x, pad_y));
        let w = area.width();
        let h = area.height();
        let unit = (rect.height() / 140.0).clamp(0.62, 1.25);
        let small = unit.clamp(0.65, 1.0);
        let ground_bottom = rect.bottom() - (rect.height() * 0.045).clamp(3.0, 7.0);
        let ground_h = (rect.height() * 0.115).clamp(8.0, 16.0);
        let ground_y = ground_bottom - ground_h;

        // Холодное сияние ночного неба.
        Self::paint_soft_glow(
            painter,
            egui::pos2(area.left() + w * 0.5, area.top() + h * 0.18),
            (w * 0.42).max(80.0 * unit),
            egui::Color32::from_rgb(70, 86, 190),
        );

        // Мерцающие звёзды и искорки.
        let sky_bottom = (ground_y - area.top()).max(16.0);
        let star_count = ((w * h) / 1700.0).round().clamp(14.0, 34.0) as u32;
        for i in 0..star_count {
            let s = i + 1;
            let x = area.left() + Self::hash01(s * 3 + 1) * w;
            let y = area.top() + Self::hash01(s * 3 + 2) * sky_bottom * 0.74;
            let rad = (0.8 + Self::hash01(s * 3 + 3) * 1.7) * small;
            let twinkle =
                0.5 + 0.5 * (time * (1.2 + Self::hash01(s * 3 + 4) * 2.0) + s as f32 * 1.7).sin();
            let alpha = (60.0 + twinkle * 180.0) as u8;
            let color = if i % 5 == 0 {
                egui::Color32::from_rgba_unmultiplied(255, 232, 170, alpha)
            } else {
                egui::Color32::from_rgba_unmultiplied(225, 236, 255, alpha)
            };
            let center = egui::pos2(x, y);
            painter.circle_filled(center, rad, color);
            if i % 7 == 0 {
                let arm = rad * 2.6 * twinkle;
                let spark = egui::Stroke::new((0.8_f32 * unit).clamp(0.5, 0.8), color);
                painter.line_segment(
                    [center - egui::vec2(arm, 0.0), center + egui::vec2(arm, 0.0)],
                    spark,
                );
                painter.line_segment(
                    [center - egui::vec2(0.0, arm), center + egui::vec2(0.0, arm)],
                    spark,
                );
            }
        }

        // Праздничный салют 31 декабря и 1 января.
        if phase.is_holiday() {
            let bursts = [
                (0.18, 0.30, 0.0_f32, egui::Color32::from_rgb(255, 120, 170)),
                (0.40, 0.20, 1.3_f32, egui::Color32::from_rgb(120, 220, 255)),
                (0.84, 0.26, 2.4_f32, egui::Color32::from_rgb(255, 214, 110)),
                (0.58, 0.37, 3.1_f32, egui::Color32::from_rgb(186, 150, 255)),
            ];
            for (bx, by, offset, color) in bursts {
                let center = egui::pos2(area.left() + w * bx, area.top() + h * by);
                let progress = ((time * 0.32 + offset * 0.23) % 1.0 + 1.0) % 1.0;
                let max_r = (h * 0.38).clamp(14.0, 86.0);
                let radius = max_r * (0.34 + 0.66 * progress);
                let fade = (1.0 - progress * 0.72).clamp(0.2, 1.0);
                Self::paint_soft_glow(painter, center, radius * 0.72, color);
                let rays = 12;
                for k in 0..rays {
                    let a = k as f32 * TAU / rays as f32 + offset;
                    let dir = egui::vec2(a.cos(), a.sin());
                    let outer = radius
                        * (0.76 + 0.24 * Self::hash01(k as u32 * 17 + offset.to_bits() % 997 + 3));
                    let ray_color = egui::Color32::from_rgba_unmultiplied(
                        color.r(),
                        color.g(),
                        color.b(),
                        (225.0 * fade) as u8,
                    );
                    let inner = center + dir * (radius * 0.24);
                    let tip = center + dir * outer;
                    painter.line_segment(
                        [inner, tip],
                        egui::Stroke::new((1.8_f32 * unit).clamp(1.0, 1.8), ray_color),
                    );
                    painter.circle_filled(tip, (1.7 * unit).clamp(0.9, 1.7), ray_color);
                }
                painter.circle_filled(
                    center,
                    (2.6 * unit).clamp(1.4, 2.6),
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, (205.0 * fade) as u8),
                );
            }
        }

        // Снежная поляна.
        let snow_inset = (rect.width() * 0.015).clamp(5.0, 8.0);
        let snow = egui::Rect::from_min_max(
            egui::pos2(rect.left() + snow_inset, ground_y),
            egui::pos2(rect.right() - snow_inset, ground_bottom),
        );
        painter.rect_filled(
            snow,
            (10.0 * unit).clamp(5.0, 10.0),
            egui::Color32::from_rgb(214, 228, 247),
        );
        let snow_crest = egui::Rect::from_min_max(
            egui::pos2(rect.left() + snow_inset + 4.0, ground_y),
            egui::pos2(
                rect.right() - snow_inset - 4.0,
                ground_y + (ground_h * 0.32).clamp(2.5, 5.0),
            ),
        );
        painter.rect_filled(snow_crest, 2.5, egui::Color32::from_rgb(240, 247, 255));

        // Ёлка: ствол, три яруса ветвей и снежные полосы на лапах.
        let cx = area.left() + w * 0.68;
        let base_y = ground_y + 3.0 * unit;
        let tree_h = ((base_y - area.top()) * 0.88).clamp(34.0, 168.0);
        let top_y = base_y - tree_h;
        let half_w = tree_h * 0.36;
        Self::paint_soft_glow(
            painter,
            egui::pos2(cx, top_y + tree_h * 0.52),
            tree_h * 0.58,
            egui::Color32::from_rgb(64, 150, 108),
        );
        let trunk_w = (tree_h * 0.085).max(3.0);
        let trunk_h = (tree_h * 0.13).max(4.0);
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(cx - trunk_w * 0.5, base_y - trunk_h),
                egui::pos2(cx + trunk_w * 0.5, base_y + trunk_h * 0.35),
            ),
            (1.5 * unit).clamp(0.8, 1.5),
            egui::Color32::from_rgb(104, 68, 42),
        );
        let tiers: [(f32, f32, f32, egui::Color32); 3] = [
            (0.10, 0.50, 0.52, egui::Color32::from_rgb(32, 122, 82)),
            (0.31, 0.74, 0.76, egui::Color32::from_rgb(24, 106, 72)),
            (0.53, 1.00, 1.00, egui::Color32::from_rgb(17, 88, 62)),
        ];
        for (top_f, bottom_f, width_f, color) in tiers {
            let tier_top = top_y + tree_h * top_f;
            let tier_bottom = top_y + tree_h * bottom_f;
            let hw = half_w * width_f;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(cx, tier_top),
                    egui::pos2(cx + hw, tier_bottom),
                    egui::pos2(cx - hw, tier_bottom),
                ],
                color,
                egui::Stroke::new(
                    (0.8_f32 * unit).clamp(0.5, 0.8),
                    egui::Color32::from_rgb(9, 44, 32),
                ),
            ));
            painter.line_segment(
                [
                    egui::pos2(cx - hw, tier_bottom),
                    egui::pos2(cx + hw, tier_bottom),
                ],
                egui::Stroke::new(
                    (2.0_f32 * unit).clamp(1.0, 2.0),
                    egui::Color32::from_rgba_unmultiplied(228, 240, 255, 150),
                ),
            );
        }

        // Гирлянды с разноцветными лампочками.
        let bulb_colors = [
            egui::Color32::from_rgb(255, 112, 112),
            egui::Color32::from_rgb(255, 214, 102),
            egui::Color32::from_rgb(120, 224, 255),
            egui::Color32::from_rgb(255, 150, 220),
            egui::Color32::from_rgb(150, 240, 160),
        ];
        for (tier_idx, (top_f, bottom_f, width_f)) in
            tiers.iter().map(|(t, b, wf, _)| (*t, *b, *wf)).enumerate()
        {
            let tier_top = top_y + tree_h * top_f;
            let tier_bottom = top_y + tree_h * bottom_f;
            let hw = half_w * width_f;
            let steps = 14usize;
            let mut points = Vec::with_capacity(steps + 1);
            for step in 0..=steps {
                let s = step as f32 / steps as f32;
                let t = 0.32 + s * 0.50;
                let y = tier_top + (tier_bottom - tier_top) * t;
                let avail = hw * t * 0.86;
                let x = cx - avail + 2.0 * s * avail;
                let wave =
                    ((s * TAU * 1.5) + time * 0.9 + tier_idx as f32 * 1.3).sin() * (tree_h * 0.018);
                points.push(egui::pos2(x, y + wave));
            }
            painter.add(egui::Shape::line(
                points.clone(),
                egui::Stroke::new(
                    (1.2_f32 * unit).clamp(0.8, 1.2),
                    egui::Color32::from_rgba_unmultiplied(255, 224, 150, 170),
                ),
            ));
            for (step, point) in points.iter().enumerate().skip(1).step_by(2) {
                let color = bulb_colors[(step / 2 + tier_idx * 2) % bulb_colors.len()];
                let pulse = 0.5 + 0.5 * (time * 2.4 + step as f32 * 0.9 + tier_idx as f32).sin();
                let alpha = (110.0 + 140.0 * pulse) as u8;
                painter.circle_filled(
                    *point,
                    (4.0 * unit).clamp(2.0, 4.0),
                    egui::Color32::from_rgba_unmultiplied(
                        color.r(),
                        color.g(),
                        color.b(),
                        alpha / 3,
                    ),
                );
                painter.circle_filled(
                    *point,
                    (2.1 * unit).clamp(1.1, 2.1),
                    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
                );
            }
        }

        // Ёлочные игрушки.
        let ornament_colors = [
            egui::Color32::from_rgb(255, 120, 140),
            egui::Color32::from_rgb(255, 216, 112),
            egui::Color32::from_rgb(130, 208, 255),
            egui::Color32::from_rgb(196, 160, 255),
            egui::Color32::from_rgb(255, 160, 96),
        ];
        let ornaments = [
            (-0.55_f32, 0.82_f32),
            (0.42, 0.88),
            (-0.22, 0.71),
            (0.30, 0.64),
            (-0.35, 0.54),
            (0.15, 0.49),
            (-0.12, 0.40),
            (0.20, 0.36),
            (-0.02, 0.67),
            (0.05, 0.86),
        ];
        for (i, (dx_f, dy_f)) in ornaments.iter().enumerate() {
            let pos = egui::pos2(cx + half_w * dx_f, top_y + tree_h * dy_f);
            let color = ornament_colors[i % ornament_colors.len()];
            let pulse = 0.7 + 0.3 * (time * 1.8 + i as f32 * 1.4).sin();
            painter.circle_filled(
                pos,
                (4.2 * unit).clamp(2.1, 4.2),
                egui::Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    (60.0 * pulse) as u8,
                ),
            );
            painter.circle_filled(pos, (2.8 * unit).clamp(1.4, 2.8), color);
            painter.circle_filled(
                egui::pos2(pos.x - 0.8 * small, pos.y - 0.9 * small),
                (0.8 * small).max(0.4),
                egui::Color32::from_rgba_unmultiplied(255, 255, 255, 190),
            );
        }

        // Звезда на макушке: веер из десяти треугольников.
        let star = egui::pos2(cx, top_y + tree_h * 0.06);
        let star_r = (tree_h * 0.10).clamp(4.0, 13.0);
        Self::paint_soft_glow(
            painter,
            star,
            star_r * 2.6,
            egui::Color32::from_rgb(255, 214, 110),
        );
        let mut star_pts = Vec::with_capacity(10);
        for k in 0..10 {
            let r = if k % 2 == 0 { star_r } else { star_r * 0.45 };
            let a = -FRAC_PI_2 + k as f32 * PI / 5.0;
            star_pts.push(star + egui::vec2(a.cos(), a.sin()) * r);
        }
        for k in 0..10 {
            painter.add(egui::Shape::convex_polygon(
                vec![star, star_pts[k], star_pts[(k + 1) % 10]],
                egui::Color32::from_rgb(255, 216, 102),
                egui::Stroke::new(0.5_f32, egui::Color32::from_rgb(255, 238, 176)),
            ));
        }

        // Снегопад поверх сцены.
        let fall_h = (ground_y - area.top()).max(16.0);
        let snow_count = ((w * h) / 480.0).round().clamp(14.0, 30.0) as u32;
        for i in 0..snow_count {
            let s = i + 1;
            let speed = 0.05 + Self::hash01(s * 7 + 1) * 0.07;
            let phase_t = Self::hash01(s * 7 + 2);
            let x0 = Self::hash01(s * 7 + 3);
            let sway = (3.0 + Self::hash01(s * 7 + 4) * 10.0) * small;
            let rad = (0.9 + Self::hash01(s * 7 + 5) * 1.8) * small;
            let y = area.top() + ((phase_t + time * speed).rem_euclid(1.0)) * fall_h;
            let x = (area.left() + x0 * w + sway * (time * 0.8 + phase_t * TAU).sin())
                .clamp(area.left() + 2.0, area.right() - 2.0);
            let alpha = (120.0 + Self::hash01(s * 7 + 6) * 110.0) as u8;
            let color = egui::Color32::from_rgba_unmultiplied(240, 246, 255, alpha);
            let pos = egui::pos2(x, y);
            if i % 5 == 0 {
                let arm = rad * 1.9;
                let rot = time * 0.35 + phase_t * TAU;
                for k in 0..3 {
                    let a = rot + k as f32 * PI / 3.0;
                    let d = egui::vec2(a.cos(), a.sin()) * arm;
                    painter.line_segment(
                        [pos - d, pos + d],
                        egui::Stroke::new((1.0_f32 * unit).clamp(0.6, 1.0), color),
                    );
                }
            } else {
                painter.circle_filled(pos, rad, color);
            }
        }

        painter.rect_stroke(
            rect,
            corner,
            egui::Stroke::new(
                (1.0_f32 * unit).clamp(0.7, 1.0),
                egui::Color32::from_rgba_unmultiplied(255, 214, 120, 80),
            ),
            egui::StrokeKind::Inside,
        );
    }

    /// Детерминированное псевдослучайное число 0..1 для частиц (без rand-зависимости).
    fn hash01(seed: u32) -> f32 {
        let mut x = seed.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        x = (x ^ (x >> 16)).wrapping_mul(2_246_822_519);
        x = (x ^ (x >> 13)).wrapping_mul(3_266_489_917);
        x ^= x >> 16;
        (x & 0x00FF_FFFF) as f32 / 16_777_216.0
    }

    /// Мягкое радиальное свечение из нескольких полупрозрачных кругов.
    fn paint_soft_glow(
        painter: &egui::Painter,
        center: egui::Pos2,
        radius: f32,
        color: egui::Color32,
    ) {
        for step in 0..6 {
            let f = (6 - step) as f32 / 6.0;
            let alpha = 8 + step as u8 * 4;
            painter.circle_filled(
                center,
                radius * f,
                egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
            );
        }
    }

    /// Рисует сезонную сцену: фон, свечение, землю/снег и анимированные частицы.
    /// Сцена строго соответствует поре года: межсезонье — нейтральный фон, весна — зелёные
    /// листья распускаются на ветвях и цветы раскрываются (без падающих
    /// лепестков), лето — солнце, осень — падающие листья. Размеры относительны
    /// высоте сцены, поэтому сцена работает и в компактном виджете (132×88),
    /// и в широкой карточке.
    fn paint_season_scene(
        painter: &egui::Painter,
        rect: egui::Rect,
        season: season::Season,
        time: f32,
    ) {
        use std::f32::consts::{FRAC_PI_2, TAU};

        let base = match season {
            season::Season::Neutral => egui::Color32::from_rgb(15, 25, 43),
            season::Season::Spring => egui::Color32::from_rgb(21, 27, 38),
            season::Season::Summer => egui::Color32::from_rgb(33, 29, 34),
            season::Season::Autumn => egui::Color32::from_rgb(31, 24, 22),
        };
        let corner = (rect.height() * 0.085).clamp(6.0, 12.0);
        painter.rect_filled(rect, corner, base);
        let pad_x = (rect.width() * 0.07).clamp(5.0, 14.0);
        let pad_y = (rect.height() * 0.10).clamp(4.0, 10.0);
        let area = rect.shrink2(egui::vec2(pad_x, pad_y));
        let w = area.width();
        let h = area.height();
        let s = (h / 120.0).clamp(0.58, 1.0);
        let accent_color = season_accent(season);
        let ground_inset = (rect.width() * 0.02).clamp(6.0, 10.0);
        let ground_bottom = rect.bottom() - (rect.height() * 0.057).clamp(3.0, 8.0);
        let ground_h = (rect.height() * 0.185).clamp(11.0, 22.0);
        let ground_top = ground_bottom - ground_h;

        match season {
            season::Season::Neutral => {}
            season::Season::Spring => {
                // Весенняя поляна.
                let lawn = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + ground_inset, ground_top),
                    egui::pos2(rect.right() - ground_inset, ground_bottom),
                );
                painter.rect_filled(
                    lawn,
                    (ground_h * 0.42).clamp(4.0, 9.0),
                    egui::Color32::from_rgb(40, 92, 66),
                );
                let lawn_top = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + ground_inset + 6.0 * s, ground_top),
                    egui::pos2(
                        rect.right() - ground_inset - 6.0 * s,
                        ground_top + (ground_h * 0.28).clamp(2.0, 5.0),
                    ),
                );
                painter.rect_filled(lawn_top, 2.5, egui::Color32::from_rgb(66, 128, 88));

                // Дерево: ствол, ветви и распускающиеся молодые листья.
                let cx = area.left() + w * 0.42;
                let base_y = ground_top + 2.0 * s;
                let trunk_h = (h * 0.44).clamp(20.0, 56.0);
                let canopy = (h * 0.36).clamp(16.0, 44.0);
                let canopy_center = egui::pos2(cx, base_y - trunk_h);
                Self::paint_soft_glow(
                    painter,
                    canopy_center,
                    canopy * 1.35,
                    egui::Color32::from_rgb(96, 190, 130),
                );
                let tw = (canopy * 0.10).clamp(2.2, 4.8);
                let trunk = vec![
                    egui::pos2(cx - tw * 1.25, base_y),
                    egui::pos2(cx - tw * 0.55, canopy_center.y),
                    egui::pos2(cx + tw * 0.55, canopy_center.y),
                    egui::pos2(cx + tw * 1.25, base_y),
                ];
                painter.add(egui::Shape::convex_polygon(
                    trunk,
                    egui::Color32::from_rgb(108, 78, 56),
                    egui::Stroke::new((0.6_f32 * s).max(0.4), egui::Color32::from_rgb(78, 54, 38)),
                ));
                // Ветви, тянущиеся к кроне (слегка покачиваются).
                let branch_count = 6usize;
                let mut tips = Vec::with_capacity(branch_count);
                for i in 0..branch_count {
                    let a = -FRAC_PI_2 + (i as f32 - 2.5) * 0.52;
                    let sway = (time * 0.7 + i as f32 * 0.9).sin() * canopy * 0.03;
                    let tip = egui::pos2(
                        canopy_center.x + a.cos() * canopy * 0.95 + sway,
                        canopy_center.y + a.sin() * canopy * 0.85,
                    );
                    let frac = if i < 3 {
                        0.28 + i as f32 * 0.10
                    } else {
                        0.78 - (i - 3) as f32 * 0.10
                    };
                    let start = egui::pos2(cx, base_y - trunk_h * frac);
                    painter.line_segment(
                        [start, tip],
                        egui::Stroke::new(
                            (tw * 0.42).max(1.0),
                            egui::Color32::from_rgb(96, 70, 50),
                        ),
                    );
                    tips.push(tip);
                }
                // Молодые листья плавно раскрываются (растут) на ветвях.
                let leaf_colors = [
                    egui::Color32::from_rgb(134, 239, 172),
                    egui::Color32::from_rgb(74, 222, 128),
                    egui::Color32::from_rgb(163, 230, 53),
                    egui::Color32::from_rgb(52, 211, 153),
                    egui::Color32::from_rgb(190, 242, 100),
                ];
                let leaf_count = 16usize;
                let max_leaf = (canopy * 0.36).clamp(4.0, 13.0);
                for i in 0..leaf_count {
                    let (lx, ly, base_angle) = if i < branch_count {
                        let tip = tips[i];
                        let inward = (canopy_center - tip).normalized() * canopy * 0.18;
                        let a = (tip.y - canopy_center.y).atan2(tip.x - canopy_center.x);
                        (tip.x + inward.x, tip.y + inward.y, a)
                    } else {
                        let j = (i - branch_count) as f32;
                        let a = j * 2.399 + 0.6;
                        let rr = canopy * (0.24 + 0.58 * ((j * 0.37 + 0.2).fract()));
                        (
                            canopy_center.x + a.cos() * rr * 1.02,
                            canopy_center.y + a.sin() * rr * 0.86,
                            a,
                        )
                    };
                    // Плавное «раскрытие» листа: от маленького бутона до полного.
                    let speed = 0.72 + Self::hash01(i as u32 * 31 + 5) * 0.45;
                    let open = 0.5 - 0.5 * (time * speed + i as f32 * 0.61).cos();
                    let grow = 0.38 + 0.62 * open;
                    let ll = max_leaf * grow;
                    let lw = ll * 0.5;
                    let ang = base_angle + 0.35 + 0.14 * (time * 0.8 + i as f32).sin();
                    let dir = egui::vec2(ang.cos(), ang.sin());
                    let perp = egui::vec2(-dir.y, dir.x);
                    let pos = egui::pos2(lx, ly);
                    let pts = vec![
                        pos + dir * ll,
                        pos + dir * (ll * 0.3) + perp * lw,
                        pos - dir * (ll * 0.55) + perp * (lw * 0.72),
                        pos - dir * (ll * 0.85),
                        pos - dir * (ll * 0.55) - perp * (lw * 0.72),
                        pos + dir * (ll * 0.3) - perp * lw,
                    ];
                    let color = leaf_colors[i % leaf_colors.len()];
                    painter.add(egui::Shape::convex_polygon(
                        pts,
                        color,
                        egui::Stroke::new(
                            (0.5_f32 * s).max(0.3),
                            egui::Color32::from_rgb(22, 101, 52),
                        ),
                    ));
                    if ll > 3.0 {
                        painter.line_segment(
                            [pos - dir * (ll * 0.6), pos + dir * (ll * 0.75)],
                            egui::Stroke::new(
                                (0.45_f32 * s).max(0.3),
                                egui::Color32::from_rgba_unmultiplied(22, 101, 52, 120),
                            ),
                        );
                    }
                }
                // Цветы на поляне: бутоны плавно раскрываются.
                let flower_colors = [
                    egui::Color32::from_rgb(255, 183, 213),
                    egui::Color32::from_rgb(255, 232, 242),
                    egui::Color32::from_rgb(214, 188, 250),
                    egui::Color32::from_rgb(255, 214, 130),
                    egui::Color32::from_rgb(255, 160, 190),
                ];
                for i in 0..5u32 {
                    let hash = Self::hash01(i * 13 + 1);
                    let fx = area.left()
                        + w * (0.11 + i as f32 * 0.20)
                        + (Self::hash01(i * 13 + 5) - 0.5) * w * 0.04;
                    let stem_h = (12.0 + hash * 12.0) * s;
                    let sway = (time * 0.9 + i as f32 * 0.8).sin() * 2.0 * s;
                    let top = egui::pos2(fx + sway, ground_top - stem_h);
                    let root = egui::pos2(fx, ground_top + 2.0 * s);
                    painter.line_segment(
                        [root, top],
                        egui::Stroke::new(
                            (1.3_f32 * s).max(0.8),
                            egui::Color32::from_rgb(94, 168, 112),
                        ),
                    );
                    let color = flower_colors[i as usize % flower_colors.len()];
                    let bloom_speed = 0.75 + Self::hash01(i * 13 + 6) * 0.4;
                    let bloom = 0.5 - 0.5 * (time * bloom_speed + i as f32 * 1.15).cos();
                    let petal = ((2.6 + bloom * 1.8) * s).max(1.5);
                    for k in 0..5 {
                        let a = k as f32 * TAU / 5.0 + i as f32 * 0.7 + time * 0.15;
                        let c = top + egui::vec2(a.cos(), a.sin()) * (petal * 1.15);
                        painter.circle_filled(c, petal, color);
                    }
                    painter.circle_filled(top, petal * 0.62, egui::Color32::from_rgb(255, 210, 96));
                }
                // Восходящие лёгкие искорки (пыльца/свет).
                let rise_h = (ground_top - area.top()).max(12.0);
                let mote_count = ((w * h) / 520.0).round().clamp(9.0, 22.0) as u32;
                for i in 0..mote_count {
                    let si = i + 1;
                    let speed = 0.025 + Self::hash01(si * 5 + 1) * 0.045;
                    let phase = Self::hash01(si * 5 + 2);
                    let x0 = Self::hash01(si * 5 + 3);
                    let sway = (4.0 + Self::hash01(si * 5 + 4) * 9.0) * s;
                    let rad = (0.8 + Self::hash01(si * 5 + 5) * 1.3) * s.max(0.7);
                    let y = ground_top - ((phase + time * speed).rem_euclid(1.0)) * rise_h;
                    let x = (area.left() + x0 * w + sway * (time * 0.6 + phase * TAU).sin())
                        .clamp(area.left() + 2.0, area.right() - 2.0);
                    let alpha = (60.0 + Self::hash01(si * 5 + 6) * 120.0) as u8;
                    painter.circle_filled(
                        egui::pos2(x, y),
                        rad,
                        egui::Color32::from_rgba_unmultiplied(214, 250, 170, alpha),
                    );
                }
            }
            season::Season::Summer => {
                let sun_r = (24.0 * s).max(10.0);
                let sun = egui::pos2(area.left() + w * 0.78, area.top() + h * 0.317);
                Self::paint_soft_glow(
                    painter,
                    sun,
                    (96.0 * s).max(42.0),
                    egui::Color32::from_rgb(255, 205, 100),
                );
                // Вращающиеся солнечные лучи.
                let ray_count = 14;
                for i in 0..ray_count {
                    let base_angle = time * 0.22 + i as f32 * TAU / ray_count as f32;
                    let pulse = 0.5 + 0.5 * (time * 1.6 + i as f32 * 1.9).sin();
                    let inner = sun_r * 1.25;
                    let outer = sun_r * (1.58 + pulse * 0.42);
                    let d1 = egui::vec2(base_angle.cos(), base_angle.sin()) * inner;
                    let d2 = egui::vec2(base_angle.cos(), base_angle.sin()) * outer;
                    painter.line_segment(
                        [sun + d1, sun + d2],
                        egui::Stroke::new(
                            (2.6_f32 * s).max(1.2),
                            egui::Color32::from_rgba_unmultiplied(255, 211, 112, 210),
                        ),
                    );
                }
                // Солнечный диск.
                painter.circle_filled(sun, sun_r, egui::Color32::from_rgb(255, 210, 94));
                painter.circle_filled(sun, sun_r * 0.71, egui::Color32::from_rgb(255, 231, 156));
                // Тёплая полоса земли и парящие искорки.
                let earth = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + ground_inset, ground_top),
                    egui::pos2(rect.right() - ground_inset, ground_bottom),
                );
                painter.rect_filled(
                    earth,
                    (ground_h * 0.42).clamp(4.0, 9.0),
                    egui::Color32::from_rgb(74, 78, 48),
                );
                let earth_top = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + ground_inset + 6.0 * s, ground_top),
                    egui::pos2(
                        rect.right() - ground_inset - 6.0 * s,
                        ground_top + (ground_h * 0.28).clamp(2.0, 5.0),
                    ),
                );
                painter.rect_filled(earth_top, 2.5, egui::Color32::from_rgb(124, 126, 70));
                let rise_h = (ground_top - area.top()).max(12.0);
                let mote_count = ((w * h) / 590.0).round().clamp(10.0, 20.0) as u32;
                for i in 0..mote_count {
                    let si = i + 1;
                    let speed = 0.018 + Self::hash01(si * 5 + 1) * 0.03;
                    let phase = Self::hash01(si * 5 + 2);
                    let x0 = Self::hash01(si * 5 + 3);
                    let sway = (5.0 + Self::hash01(si * 5 + 4) * 12.0) * s;
                    let rad = (0.9 + Self::hash01(si * 5 + 5) * 1.5) * s;
                    let y = ground_top - ((phase + time * speed).rem_euclid(1.0)) * rise_h;
                    let x = (area.left() + x0 * w + sway * (time * 0.6 + phase * TAU).sin())
                        .clamp(area.left() + 2.0, area.right() - 2.0);
                    let alpha = (55.0 + Self::hash01(si * 5 + 6) * 100.0) as u8;
                    painter.circle_filled(
                        egui::pos2(x, y),
                        rad,
                        egui::Color32::from_rgba_unmultiplied(255, 224, 140, alpha),
                    );
                }
            }
            season::Season::Autumn => {
                let glow = egui::pos2(area.left() + w * 0.24, area.top() + h * 0.26);
                Self::paint_soft_glow(
                    painter,
                    glow,
                    (82.0 * s).max(34.0),
                    egui::Color32::from_rgb(245, 158, 90),
                );
                // Земля с опавшей листвой.
                let ground = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + ground_inset, ground_top),
                    egui::pos2(rect.right() - ground_inset, ground_bottom),
                );
                painter.rect_filled(
                    ground,
                    (ground_h * 0.42).clamp(4.0, 9.0),
                    egui::Color32::from_rgb(82, 49, 28),
                );
                let ground_top_band = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + ground_inset + 6.0 * s, ground_top),
                    egui::pos2(
                        rect.right() - ground_inset - 6.0 * s,
                        ground_top + (ground_h * 0.28).clamp(2.0, 5.0),
                    ),
                );
                painter.rect_filled(ground_top_band, 2.5, egui::Color32::from_rgb(126, 76, 38));
                let leaf_colors = [
                    egui::Color32::from_rgb(245, 158, 66),
                    egui::Color32::from_rgb(251, 191, 36),
                    egui::Color32::from_rgb(239, 108, 77),
                    egui::Color32::from_rgb(250, 204, 90),
                    egui::Color32::from_rgb(196, 112, 58),
                ];
                for i in 0..10u32 {
                    let fx = area.left()
                        + w * (0.04 + i as f32 * 0.1)
                        + (Self::hash01(i * 17 + 3) - 0.5) * (18.0 * s);
                    let fy = ground_top + ground_h * (0.34 + Self::hash01(i * 17 + 1) * 0.26);
                    let color = leaf_colors[i as usize % leaf_colors.len()];
                    let rad = (2.6 + Self::hash01(i * 17 + 2) * 2.0) * s;
                    painter.add(egui::Shape::ellipse_filled(
                        egui::pos2(fx, fy),
                        egui::vec2(rad * 1.8, rad),
                        color,
                    ));
                }
                // Листопад: кружащиеся листья разного размера и цвета.
                let fall_ground = ground_top - 2.0 * s;
                let fall_h = (fall_ground - area.top()).max(12.0);
                let fall_count = ((w * h) / 300.0).round().clamp(12.0, 26.0) as u32;
                for i in 0..fall_count {
                    let si = i + 1;
                    let speed = 0.038 + Self::hash01(si * 9 + 1) * 0.05;
                    let phase = Self::hash01(si * 9 + 2);
                    let x0 = Self::hash01(si * 9 + 3);
                    let sway = (8.0 + Self::hash01(si * 9 + 4) * 18.0) * s;
                    let len = (4.6 + Self::hash01(si * 9 + 5) * 3.6) * s;
                    let wid = len * 0.46;
                    let spin = 0.45 + Self::hash01(si * 9 + 6) * 0.9;
                    let wobble = 0.6 + Self::hash01(si * 9 + 7) * 0.8;
                    let y = area.top() + ((phase + time * speed).rem_euclid(1.0)) * fall_h;
                    let x = (area.left() + x0 * w + sway * (time * wobble + phase * TAU).sin())
                        .clamp(area.left() + 5.0 * s, area.right() - 5.0 * s);
                    let pos = egui::pos2(x, y);
                    let angle = phase * TAU + time * spin;
                    let dir = egui::vec2(angle.cos(), angle.sin());
                    let perp = egui::vec2(-dir.y, dir.x);
                    let pts = vec![
                        pos + dir * len,
                        pos + dir * (len * 0.35) + perp * wid,
                        pos - dir * (len * 0.35) + perp * (wid * 0.85),
                        pos - dir * len,
                        pos - dir * (len * 0.35) - perp * (wid * 0.85),
                        pos + dir * (len * 0.35) - perp * wid,
                    ];
                    let color = leaf_colors[i as usize % leaf_colors.len()];
                    painter.add(egui::Shape::convex_polygon(
                        pts,
                        color,
                        egui::Stroke::new(
                            (0.6_f32 * s).max(0.35),
                            egui::Color32::from_black_alpha(70),
                        ),
                    ));
                    painter.line_segment(
                        [pos - dir * (len * 0.75), pos + dir * (len * 0.75)],
                        egui::Stroke::new(
                            (0.7_f32 * s).max(0.4),
                            egui::Color32::from_black_alpha(60),
                        ),
                    );
                }
            }
        }
        // Тонкая сезонная рамка сцены.
        painter.rect_stroke(
            rect,
            corner,
            egui::Stroke::new(
                (1.0_f32 * s).max(0.7),
                egui::Color32::from_rgba_unmultiplied(
                    accent_color.r(),
                    accent_color.g(),
                    accent_color.b(),
                    70,
                ),
            ),
            egui::StrokeKind::Inside,
        );
    }

    /// Дополнительные виджеты обычного (расширенного) обзора: здоровье ПК,
    /// Корзина, последний чек, история диска, сведения о системе и топ процессов.
    fn ui_dashboard_extras(&mut self, ui: &mut egui::Ui) {
        let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let disk_root = format!("{}\\", system_drive.trim_end_matches('\\'));
        let mut disk = system::disk_space(&disk_root);
        let mut refresh_requested = false;
        let mut refresh_procs = false;

        ui.add_space(20.0);
        ui.horizontal(|ui| {
            ui.strong(i18n::tr("Забота о ПК"));
            if ui
                .small_button(i18n::tr("🔄 Обновить данные"))
                .on_hover_text(i18n::tr("Перечитать Корзину, сведения о системе, чеки и записать снимок свободного места"))
                .clicked()
            {
                refresh_requested = true;
            }
        });
        if refresh_requested {
            self.recycle_info = extras::recycle_bin_info();
            self.system_info = extras::system_info();
            self.latest_receipt = extras::load_latest_receipt();
            if let Some((free, total)) = disk {
                self.storage_history = extras::record_storage_snapshot(free, total);
            }
            disk = system::disk_space(&disk_root);
            self.status = i18n::tr("Данные обновлены.").to_string();
        }

        let health = extras::health_score(
            disk,
            &self.recycle_info,
            self.clean_history.last_run_unix,
            self.clean_history.runs,
        );
        let total = health.total();
        let (health_label, health_color) = if total >= 80 {
            (i18n::tr("Отлично"), green())
        } else if total >= 60 {
            (i18n::tr("Хорошо"), accent())
        } else if total >= 40 {
            (i18n::tr("Нормально"), amber())
        } else {
            (i18n::tr("Требует внимания"), red())
        };

        let recycle_loading = self.recycle_rx.is_some();
        let recycle_value = if recycle_loading {
            "…".to_string()
        } else if self.recycle_info.ok {
            cleaner::format_bytes(self.recycle_info.bytes)
        } else {
            "—".to_string()
        };
        let recycle_sub = if recycle_loading {
            i18n::tr("Читаю...").to_string()
        } else if self.recycle_info.ok {
            crate::trf!("Элементов в Корзине: {}", self.recycle_info.items)
        } else {
            i18n::tr("нет данных").to_string()
        };
        let (receipt_value, receipt_sub) = match &self.latest_receipt {
            Some((_, r)) => (
                extras::format_unix_local(r.timestamp_unix),
                crate::trf!(
                    "В Корзину: {} файлов ({})",
                    r.files_deleted,
                    cleaner::format_bytes(r.bytes_deleted)
                ),
            ),
            None => ("—".to_string(), i18n::tr("Чеков пока нет").to_string()),
        };

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            Self::draw_card(
                ui,
                &i18n::tr("Здоровье ПК"),
                &format!("{total} / 100"),
                &health_label,
                health_color,
            );
            ui.add_space(10.0);
            Self::draw_card(
                ui,
                &i18n::tr("Корзина"),
                &recycle_value,
                &recycle_sub,
                if recycle_loading {
                    accent()
                } else if self.recycle_info.ok && self.recycle_info.bytes == 0 {
                    green()
                } else {
                    amber()
                },
            );
            ui.add_space(10.0);
            Self::draw_card(
                ui,
                &i18n::tr("Последний чек очистки"),
                &receipt_value,
                &receipt_sub,
                accent(),
            );
        });
        ui.add_space(6.0);
        ui.colored_label(
            muted(),
            crate::trf!(
                "Оценка: диск {} / 40 • Корзина {} / 25 • давность очистки {} / 20 • история {} / 15",
                health.disk,
                health.recycle,
                health.cleanup,
                health.history
            ),
        );
        ui.horizontal(|ui| {
            if ui
                .small_button(i18n::tr("📂 Открыть папку чеков"))
                .clicked()
            {
                let dir = extras::receipts_dir();
                let _ = fs::create_dir_all(&dir);
                let _ = Command::new("explorer").arg(&dir).spawn();
            }
            ui.colored_label(
                muted(),
                egui::RichText::new(extras::receipts_dir().display().to_string()).small(),
            );
        });

        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("История свободного места"));
                    if let Some(delta) = extras::storage_delta_7d(&self.storage_history) {
                        let delta_text = if delta >= 0 {
                            crate::trf!("За 7 дней: +{}", cleaner::format_bytes(delta as u64))
                        } else {
                            crate::trf!("За 7 дней: −{}", cleaner::format_bytes(delta.unsigned_abs()))
                        };
                        ui.colored_label(if delta >= 0 { green() } else { amber() }, delta_text);
                    } else {
                        ui.colored_label(
                            muted(),
                            i18n::tr("Нужно хотя бы два снимка за разные дни — данные копятся автоматически."),
                        );
                    }
                    ui.colored_label(
                        muted(),
                        crate::trf!("Снимков: {}", self.storage_history.len()),
                    );
                });
                ui.add_space(6.0);
                let width = ui.available_width().max(120.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 56.0), egui::Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 6.0, bg_sidebar());
                if self.storage_history.len() >= 2 {
                    let min_v = self
                        .storage_history
                        .iter()
                        .map(|s| s.free_bytes)
                        .min()
                        .unwrap_or(0);
                    let max_v = self
                        .storage_history
                        .iter()
                        .map(|s| s.free_bytes)
                        .max()
                        .unwrap_or(1);
                    let span = max_v.saturating_sub(min_v).max(1) as f32;
                    let n = self.storage_history.len();
                    let pts: Vec<egui::Pos2> = self
                        .storage_history
                        .iter()
                        .enumerate()
                        .map(|(i, s)| {
                            let x = rect.left()
                                + 8.0
                                + (rect.width() - 16.0) * (i as f32 / (n - 1).max(1) as f32);
                            let y = rect.bottom()
                                - 6.0
                                - (rect.height() - 12.0)
                                    * ((s.free_bytes.saturating_sub(min_v)) as f32 / span);
                            egui::pos2(x, y)
                        })
                        .collect();
                    for w in pts.windows(2) {
                        painter.line_segment([w[0], w[1]], egui::Stroke::new(2.0_f32, accent()));
                    }
                    if let Some(last) = pts.last() {
                        painter.circle_filled(*last, 3.5, accent());
                    }
                    // Подписи минимального и максимального значения.
                    if let Some(first) = self.storage_history.first() {
                        painter.text(
                            egui::pos2(rect.left() + 6.0, rect.top() + 2.0),
                            egui::Align2::LEFT_TOP,
                            format!(
                                "{} — {}",
                                first.date,
                                cleaner::format_bytes(first.free_bytes)
                            ),
                            egui::FontId::proportional(9.5),
                            muted(),
                        );
                    }
                    if let Some(last) = self.storage_history.last() {
                        painter.text(
                            egui::pos2(rect.right() - 6.0, rect.top() + 2.0),
                            egui::Align2::RIGHT_TOP,
                            format!(
                                "{} — {}",
                                last.date,
                                cleaner::format_bytes(last.free_bytes)
                            ),
                            egui::FontId::proportional(9.5),
                            muted(),
                        );
                    }
                } else {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        i18n::tr("Пока один снимок — график появится позже."),
                        egui::FontId::proportional(11.0),
                        muted(),
                    );
                }
            });

        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong(i18n::tr("Сведения о системе"));
                ui.add_space(6.0);
                egui::Grid::new("dashboard_sysinfo_grid")
                    .num_columns(2)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        ui.colored_label(muted(), i18n::tr("Операционная система"));
                        let os_text = if self.system_info.version.is_empty() {
                            self.system_info.os_name.clone()
                        } else {
                            format!(
                                "{} ({})",
                                self.system_info.os_name, self.system_info.version
                            )
                        };
                        ui.label(os_text);
                        ui.end_row();
                        ui.colored_label(muted(), i18n::tr("Сборка Windows"));
                        ui.label(if self.system_info.build.is_empty() {
                            "—".to_string()
                        } else {
                            self.system_info.build.clone()
                        });
                        ui.end_row();
                        ui.colored_label(muted(), i18n::tr("Оперативная память"));
                        let ram_text = if self.system_info.ram_total_mb > 0 {
                            crate::trf!(
                                "{} ГБ • занято {}%",
                                format!("{:.1}", self.system_info.ram_total_mb as f64 / 1024.0),
                                self.system_info.ram_used_pct
                            )
                        } else {
                            "—".to_string()
                        };
                        ui.label(ram_text);
                        ui.end_row();
                        ui.colored_label(muted(), i18n::tr("Время работы"));
                        ui.label(self.system_info.uptime_text());
                        ui.end_row();
                        ui.colored_label(muted(), i18n::tr("Компьютер / пользователь"));
                        ui.label(format!(
                            "{} / {}",
                            if self.system_info.computer_name.is_empty() {
                                "—"
                            } else {
                                &self.system_info.computer_name
                            },
                            if self.system_info.user_name.is_empty() {
                                "—"
                            } else {
                                &self.system_info.user_name
                            }
                        ));
                        ui.end_row();
                    });
            });

        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.strong(i18n::tr("Топ процессов по памяти"));
                    let busy = self.processes_rx.is_some();
                    if ui
                        .add_enabled(!busy, egui::Button::new(i18n::tr("🔄 Обновить процессы")))
                        .clicked()
                    {
                        refresh_procs = true;
                    }
                    if busy {
                        ui.spinner();
                        ui.colored_label(muted(), i18n::tr("Читаю..."));
                    }
                });
                if self.top_processes.is_empty() {
                    ui.add_space(4.0);
                    ui.colored_label(
                        muted(),
                        i18n::tr("Нажми «Обновить процессы» — список читается через tasklist без изменений в системе."),
                    );
                } else {
                    ui.add_space(6.0);
                    egui::Grid::new("dashboard_processes_grid")
                        .striped(true)
                        .spacing([14.0, 4.0])
                        .show(ui, |ui| {
                            ui.strong(i18n::tr("Процесс"));
                            ui.strong("PID");
                            ui.strong(i18n::tr("Память"));
                            ui.end_row();
                            for p in &self.top_processes {
                                ui.label(&p.name);
                                ui.colored_label(muted(), p.pid.to_string());
                                ui.colored_label(amber(), cleaner::format_bytes(p.mem_bytes));
                                ui.end_row();
                            }
                        });
                }
            });

        if refresh_procs {
            self.refresh_processes();
        }

        self.ui_dashboard_borrowed(ui);
    }

    /// Расширенные карточки из BCUninstaller/Kudu: монитор производительности,
    /// диски, S.M.A.R.T., WinRE, блокировщики, сеть, контекстное меню, среда
    /// разработки, кэши приложений, аудит реестра и локальный HTML-отчёт.
    fn ui_dashboard_borrowed(&mut self, ui: &mut egui::Ui) {
        self.ensure_borrowed_data();
        let mut pending_action: Option<ConfirmAction> = None;
        let opt_num = |value: Option<i64>, suffix: &str| match value {
            Some(v) => format!("{v}{suffix}"),
            None => "—".to_string(),
        };

        ui.add_space(22.0);
        let mut refresh_all = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong(i18n::tr("Расширенная диагностика и инструменты"));
            if ui
                .small_button(i18n::tr("🔄 Обновить всё"))
                .on_hover_text(i18n::tr(
                    "Перечитать диски, блокировщики, контекстное меню, среду разработки, аудит реестра, сеть и WinRE",
                ))
                .clicked()
            {
                refresh_all = true;
            }
            ui.colored_label(
                muted(),
                i18n::tr("Идеи из BCUninstaller и Kudu: только чтение и обратимые действия с подтверждением."),
            );
        });
        if refresh_all {
            self.drives = borrowed::list_drives();
            self.blockers = borrowed::detect_cleaner_blockers();
            self.context_entries = borrowed::list_context_menu_entries();
            self.dev_env = borrowed::audit_dev_environment();
            self.registry_issues = borrowed::audit_registry_issues();
            self.app_notes = borrowed::load_app_notes();
            self.app_ratings = borrowed::load_app_ratings();
            if !self.network_busy {
                self.start_network_check();
            }
            if !self.winre_busy {
                self.start_winre_check();
            }
            self.status = i18n::tr("Данные расширенной диагностики обновлены.").to_string();
        }

        // Живой монитор производительности.
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Монитор производительности"));
                    ui.colored_label(
                        muted(),
                        i18n::tr(
                            "обновляется автоматически раз в секунду, пока открыта эта вкладка",
                        ),
                    );
                });
                ui.add_space(6.0);
                let cpu = self.perf_sample.cpu_pct.clamp(0.0, 100.0);
                let ram_pct = self.perf_sample.ram_pct.min(100);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        accent(),
                        egui::RichText::new(crate::trf!("Процессор: {:.1}%", cpu)).strong(),
                    );
                    ui.add(
                        egui::ProgressBar::new(cpu / 100.0)
                            .desired_width(140.0)
                            .fill(accent()),
                    );
                    ui.add_space(10.0);
                    ui.colored_label(
                        green(),
                        egui::RichText::new(crate::trf!(
                            "Память: {} / {} ({}%)",
                            cleaner::format_bytes(self.perf_sample.ram_used_bytes),
                            cleaner::format_bytes(self.perf_sample.ram_total_bytes),
                            ram_pct
                        ))
                        .strong(),
                    );
                    ui.add(
                        egui::ProgressBar::new(ram_pct as f32 / 100.0)
                            .desired_width(140.0)
                            .fill(green()),
                    );
                });
                ui.add_space(4.0);
                ui.colored_label(
                    muted(),
                    crate::trf!(
                        "Время работы системы: {}",
                        borrowed::format_uptime(self.perf_sample.uptime_secs)
                    ),
                );
            });

        // Обзор дисков.
        let mut refresh_drives = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Диски и накопители"));
                    if ui.small_button(i18n::tr("🔄 Обновить диски")).clicked() {
                        refresh_drives = true;
                    }
                });
                ui.add_space(4.0);
                if self.drives.is_empty() {
                    ui.colored_label(muted(), i18n::tr("Логические диски не найдены."));
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("dashboard_drives_scroll")
                        .max_height(220.0)
                        .show(ui, |ui| {
                            egui::Grid::new("dashboard_drives_grid")
                                .striped(true)
                                .spacing([14.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong(i18n::tr("Диск"));
                                    ui.strong(i18n::tr("Тип носителя"));
                                    ui.strong(i18n::tr("ФС"));
                                    ui.strong(i18n::tr("Свободно / всего"));
                                    ui.strong(i18n::tr("Занято"));
                                    ui.end_row();
                                    for d in &self.drives {
                                        let title = if d.label.is_empty() {
                                            d.letter.clone()
                                        } else {
                                            format!("{} ({})", d.letter, d.label)
                                        };
                                        ui.colored_label(
                                            primary_text(),
                                            egui::RichText::new(title).strong(),
                                        );
                                        ui.colored_label(
                                            muted(),
                                            borrowed::drive_type_label(&d.drive_type),
                                        );
                                        ui.colored_label(
                                            muted(),
                                            if d.filesystem.is_empty() {
                                                "—".to_string()
                                            } else {
                                                d.filesystem.clone()
                                            },
                                        );
                                        if d.total_bytes > 0 {
                                            ui.colored_label(
                                                muted(),
                                                crate::trf!(
                                                    "{} / {}",
                                                    cleaner::format_bytes(d.free_bytes),
                                                    cleaner::format_bytes(d.total_bytes)
                                                ),
                                            );
                                            let pct = ((d.used_bytes as f64 / d.total_bytes as f64
                                                * 100.0)
                                                .round()
                                                as u32)
                                                .min(100);
                                            ui.add(
                                                egui::ProgressBar::new(pct as f32 / 100.0)
                                                    .desired_width(140.0)
                                                    .text(format!("{pct}%")),
                                            );
                                        } else {
                                            ui.colored_label(muted(), "—");
                                            ui.colored_label(muted(), "—");
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });
        if refresh_drives {
            self.drives = borrowed::list_drives();
            self.status = i18n::tr("Список дисков обновлён.").to_string();
        }

        // S.M.A.R.T.
        let mut check_smart = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Здоровье накопителей (S.M.A.R.T.)"));
                    if ui
                        .add_enabled(
                            !self.smart_busy,
                            egui::Button::new(i18n::tr("🔍 Проверить S.M.A.R.T.")),
                        )
                        .on_hover_text(i18n::tr(
                            "Только чтение: PowerShell Get-PhysicalDisk и Get-StorageReliabilityCounter",
                        ))
                        .clicked()
                    {
                        check_smart = true;
                    }
                    if self.smart_busy {
                        ui.spinner();
                        ui.colored_label(
                            muted(),
                            i18n::tr("Читаю через PowerShell Get-PhysicalDisk..."),
                        );
                    }
                });
                ui.add_space(4.0);
                match &self.smart_disks {
                    None => {
                        if !self.smart_busy {
                            ui.colored_label(
                                muted(),
                                i18n::tr("Нажми «Проверить S.M.A.R.T.» — состояние читается только на чтение и ничего не меняет."),
                            );
                        }
                    }
                    Some(Ok(disks)) => {
                        if disks.is_empty() {
                            ui.colored_label(
                                muted(),
                                i18n::tr("Накопители с доступным S.M.A.R.T. не найдены."),
                            );
                        } else {
                            for (idx, disk) in disks.iter().enumerate() {
                                if idx > 0 {
                                    ui.add_space(6.0);
                                }
                                let health_lower = disk.health.to_lowercase();
                                let health_color = if health_lower == "healthy"
                                    || health_lower.contains("здоров")
                                    || health_lower == "ok"
                                {
                                    green()
                                } else if health_lower == "warning"
                                    || health_lower.contains("предупр")
                                {
                                    amber()
                                } else {
                                    red()
                                };
                                ui.horizontal_wrapped(|ui| {
                                    let name = if disk.name.is_empty() {
                                        i18n::tr("Накопитель").to_string()
                                    } else {
                                        disk.name.clone()
                                    };
                                    ui.colored_label(
                                        primary_text(),
                                        egui::RichText::new(name).strong(),
                                    );
                                    if !disk.health.is_empty() {
                                        ui.colored_label(
                                            health_color,
                                            crate::trf!("Состояние: {}", disk.health),
                                        );
                                    }
                                    if !disk.media.is_empty() {
                                        ui.colored_label(
                                            muted(),
                                            crate::trf!("Носитель: {}", disk.media),
                                        );
                                    }
                                    if !disk.operational.is_empty() {
                                        ui.colored_label(
                                            muted(),
                                            crate::trf!("Работа: {}", disk.operational),
                                        );
                                    }
                                    if disk.size_bytes > 0 {
                                        ui.colored_label(
                                            muted(),
                                            crate::trf!(
                                                "Объём: {}",
                                                cleaner::format_bytes(disk.size_bytes)
                                            ),
                                        );
                                    }
                                });
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(crate::trf!(
                                            "Износ: {} • Температура: {} • Ошибки чтения: {} • Ошибки записи: {} • Часы работы: {}",
                                            opt_num(disk.wear, "%"),
                                            opt_num(disk.temperature, " °C"),
                                            opt_num(disk.read_errors, ""),
                                            opt_num(disk.write_errors, ""),
                                            opt_num(disk.power_on_hours, " ч")
                                        ))
                                        .size(11.0)
                                        .color(muted()),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    }
                    Some(Err(err)) => {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(crate::trf!(
                                    "Не удалось прочитать S.M.A.R.T.: {err}"
                                ))
                                .color(amber()),
                            )
                            .wrap(),
                        );
                    }
                }
            });
        if check_smart {
            self.start_smart_check();
        }

        // WinRE.
        let mut check_winre = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Среда восстановления Windows (WinRE)"));
                    if ui
                        .add_enabled(
                            !self.winre_busy,
                            egui::Button::new(i18n::tr("🔍 Проверить WinRE")),
                        )
                        .on_hover_text(i18n::tr("Только чтение: reagentc /info"))
                        .clicked()
                    {
                        check_winre = true;
                    }
                    if self.winre_busy {
                        ui.spinner();
                        ui.colored_label(muted(), i18n::tr("Читаю reagentc /info..."));
                    }
                });
                ui.add_space(4.0);
                match &self.winre_info {
                    None => {
                        if !self.winre_busy {
                            ui.colored_label(
                                muted(),
                                i18n::tr("Сведения WinRE ещё не загружены."),
                            );
                        }
                    }
                    Some(info) => {
                        if info.available {
                            match info.enabled {
                                Some(true) => {
                                    ui.colored_label(green(), i18n::tr("WinRE включена."));
                                }
                                Some(false) => {
                                    ui.colored_label(amber(), i18n::tr("WinRE отключена."));
                                }
                                None => {
                                    ui.colored_label(
                                        amber(),
                                        i18n::tr("Состояние WinRE не распознано — смотри подробности ниже."),
                                    );
                                }
                            }
                            if !info.location.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(crate::trf!(
                                            "Расположение: {}",
                                            info.location
                                        ))
                                        .monospace()
                                        .size(11.0),
                                    )
                                    .wrap(),
                                );
                            }
                            if !info.status_line.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(crate::trf!(
                                            "Строка состояния: {}",
                                            info.status_line
                                        ))
                                        .size(11.0)
                                        .color(muted()),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.colored_label(
                                muted(),
                                egui::RichText::new(i18n::tr(
                                    "Только чтение: WinRE не изменяется.",
                                ))
                                .size(10.5),
                            );
                        }
                        if !info.error.is_empty() {
                            ui.add_space(2.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&info.error)
                                        .color(amber())
                                        .size(11.0),
                                )
                                .wrap(),
                            );
                        }
                    }
                }
            });
        if check_winre {
            self.start_winre_check();
        }

        // Программы, которые могут мешать очистке.
        let mut refresh_blockers = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Что может мешать очистке"));
                    if ui
                        .button(i18n::tr("🔄 Проверить снова"))
                        .clicked()
                    {
                        refresh_blockers = true;
                    }
                    ui.colored_label(
                        muted(),
                        i18n::tr("Scrub только обнаруживает процессы и ничего не завершает."),
                    );
                });
                ui.add_space(4.0);
                if self.blockers.is_empty() {
                    ui.colored_label(
                        green(),
                        i18n::tr("Активных браузеров и программ, мешающих очистке, не найдено."),
                    );
                } else {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(crate::trf!(
                                "Найдено программ: {} — закрой их вручную перед очисткой, чтобы файлы не были заняты.",
                                self.blockers.len()
                            ))
                            .color(amber()),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    for b in &self.blockers {
                        let pids = if b.pids.is_empty() {
                            "—".to_string()
                        } else {
                            b.pids
                                .iter()
                                .map(|p| p.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                primary_text(),
                                egui::RichText::new(&b.label).strong(),
                            );
                            ui.colored_label(
                                muted(),
                                crate::trf!("{} • PID: {}", b.process, pids),
                            );
                        });
                    }
                }
            });
        if refresh_blockers {
            self.blockers = borrowed::detect_cleaner_blockers();
            self.status = crate::trf!(
                "Проверка блокировщиков: найдено программ — {}.",
                self.blockers.len()
            );
        }

        // Сеть: DNS/ARP-кэши, Wi-Fi профили, сброс ARP.
        let mut refresh_network = false;
        let mut flush_arp = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Сеть: DNS-кэш, ARP-кэш и профили Wi-Fi"));
                    if ui
                        .add_enabled(
                            !self.network_busy,
                            egui::Button::new(i18n::tr("🔄 Проверить сеть")),
                        )
                        .on_hover_text(i18n::tr(
                            "Только чтение: Get-DnsClientCache, arp -a, netsh wlan show profiles",
                        ))
                        .clicked()
                    {
                        refresh_network = true;
                    }
                    if self.network_busy {
                        ui.spinner();
                        ui.colored_label(muted(), i18n::tr("Читаю сетевые кэши..."));
                    }
                });
                ui.add_space(4.0);
                match &self.network_info {
                    None => {
                        if !self.network_busy {
                            ui.colored_label(
                                muted(),
                                i18n::tr("Сведения о сети ещё не загружены."),
                            );
                        }
                    }
                    Some(info) => {
                        let dns_text = match info.dns_count {
                            Some(n) => crate::trf!("DNS-кэш: записей — {n}"),
                            None => i18n::tr("DNS-кэш: не удалось прочитать").to_string(),
                        };
                        ui.colored_label(primary_text(), dns_text);
                        ui.colored_label(
                            primary_text(),
                            crate::trf!("ARP-кэш: записей — {}", info.arp_count),
                        );
                        if info.wifi_profiles.is_empty() {
                            ui.colored_label(
                                muted(),
                                i18n::tr("Профили Wi-Fi не найдены или служба WLAN недоступна."),
                            );
                        } else {
                            ui.add(
                                egui::Label::new(crate::trf!(
                                    "Профили Wi-Fi ({}): {}",
                                    info.wifi_profiles.len(),
                                    info.wifi_profiles.join(", ")
                                ))
                                .wrap(),
                            );
                        }
                        if !info.error.is_empty() {
                            ui.add_space(2.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(crate::trf!(
                                        "Замечания: {}",
                                        info.error
                                    ))
                                    .color(amber())
                                    .size(11.0),
                                )
                                .wrap(),
                            );
                        }
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            let btn = ui
                                .add_enabled(
                                    !self.network_busy && info.arp_count > 0,
                                    egui::Button::new(i18n::tr("🧹 Очистить ARP-кэш")),
                                )
                                .on_hover_text(i18n::tr(
                                    "После подтверждения выполнит netsh interface ip delete arpcache; кэш восстановится сам",
                                ));
                            if btn.clicked() {
                                flush_arp = true;
                            }
                            ui.colored_label(
                                muted(),
                                egui::RichText::new(i18n::tr(
                                    "Профили Wi-Fi и DNS-кэш показываются только для просмотра.",
                                ))
                                .size(10.5),
                            );
                        });
                    }
                }
            });
        if refresh_network {
            self.start_network_check();
        }
        if flush_arp {
            pending_action = Some(ConfirmAction::FlushArp);
        }

        // Контекстное меню Проводника.
        let mut refresh_context = false;
        let mut toggle_context: Option<ConfirmAction> = None;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let total = self.context_entries.len();
                let disabled = self.context_entries.iter().filter(|e| e.disabled).count();
                let protected_count = self
                    .context_entries
                    .iter()
                    .filter(|e| e.protection.is_some())
                    .count();
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Контекстное меню Проводника"));
                    if ui.button(i18n::tr("🔄 Обновить список")).clicked() {
                        refresh_context = true;
                    }
                    ui.colored_label(
                        muted(),
                        crate::trf!(
                            "Найдено команд: {total} • отключено: {disabled} • защищено: {protected_count}"
                        ),
                    );
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(i18n::tr(
                            "Отключение использует значение LegacyDisable с .reg-бэкапом ветки; системные и Microsoft-команды защищены от изменения.",
                        ))
                        .size(10.5)
                        .color(muted()),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                if self.context_entries.is_empty() {
                    ui.colored_label(muted(), i18n::tr("Команды контекстного меню не найдены."));
                } else {
                    egui::CollapsingHeader::new(i18n::tr("Показать команды"))
                        .id_salt("dashboard_context_menu_list")
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("dashboard_context_scroll")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    for entry in &self.context_entries {
                                        ui.horizontal_wrapped(|ui| {
                                            if entry.disabled {
                                                ui.colored_label(muted(), i18n::tr("[выкл]"));
                                            } else {
                                                ui.colored_label(green(), i18n::tr("[вкл]"));
                                            }
                                            ui.colored_label(
                                                primary_text(),
                                                egui::RichText::new(&entry.title).strong(),
                                            );
                                            let scope_short = entry
                                                .scope
                                                .split_once('\\')
                                                .map(|(left, _)| left)
                                                .unwrap_or(entry.scope.as_str());
                                            ui.colored_label(
                                                muted(),
                                                crate::trf!(
                                                    "{} • {} • {}",
                                                    scope_short,
                                                    entry.verb,
                                                    entry.key_path
                                                ),
                                            );
                                            if let Some(reason) = &entry.protection {
                                                ui.colored_label(
                                                    amber(),
                                                    i18n::tr("🔒 защищено"),
                                                )
                                                .on_hover_text(reason.as_str());
                                            } else {
                                                let label = if entry.disabled {
                                                    i18n::tr("Включить")
                                                } else {
                                                    i18n::tr("Отключить")
                                                };
                                                if ui.small_button(label).clicked() {
                                                    toggle_context = Some(
                                                        ConfirmAction::ContextMenuToggle {
                                                            entry: entry.clone(),
                                                            disable: !entry.disabled,
                                                        },
                                                    );
                                                }
                                            }
                                        });
                                        if !entry.command.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&entry.command)
                                                        .monospace()
                                                        .size(10.0)
                                                        .color(muted()),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        ui.add_space(3.0);
                                    }
                                });
                        });
                }
            });
        if refresh_context {
            self.context_entries = borrowed::list_context_menu_entries();
            self.status = crate::trf!(
                "Команды контекстного меню перечитаны: {}.",
                self.context_entries.len()
            );
        }
        if let Some(action) = toggle_context {
            pending_action = Some(action);
        }

        // Среда разработки.
        let mut refresh_dev_env = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Среда разработки: переменные окружения"));
                    if ui
                        .button(i18n::tr("🔄 Проверить снова"))
                        .clicked()
                    {
                        refresh_dev_env = true;
                    }
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(i18n::tr(
                            "Проверяются JAVA_HOME, CARGO_HOME, DOTNET_ROOT, GOPATH, NODE_PATH, ANDROID_HOME и другие переменные сред разработки в реестре пользователя и системы. Только чтение.",
                        ))
                        .size(10.5)
                        .color(muted()),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                if self.dev_env.is_empty() {
                    ui.colored_label(
                        muted(),
                        i18n::tr("Переменные окружения разработки не найдены."),
                    );
                } else {
                    let mut ok_count = 0usize;
                    let mut partial_count = 0usize;
                    let mut missing_count = 0usize;
                    let mut empty_count = 0usize;
                    let mut command_count = 0usize;
                    for v in &self.dev_env {
                        match v.status {
                            borrowed::DevEnvStatus::Ok => ok_count += 1,
                            borrowed::DevEnvStatus::Partial => partial_count += 1,
                            borrowed::DevEnvStatus::MissingPath => missing_count += 1,
                            borrowed::DevEnvStatus::Empty => empty_count += 1,
                            borrowed::DevEnvStatus::Command => command_count += 1,
                        }
                    }
                    ui.add(
                        egui::Label::new(
                            crate::trf!(
                                "Найдено переменных: {} • в порядке: {ok_count} • частично: {partial_count} • нет папки: {missing_count} • пустых: {empty_count} • команды: {command_count}",
                                self.dev_env.len()
                            ),
                        )
                        .wrap(),
                    );
                    egui::CollapsingHeader::new(i18n::tr("Показать переменные"))
                        .id_salt("dashboard_dev_env_list")
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("dashboard_dev_env_scroll")
                                .max_height(240.0)
                                .show(ui, |ui| {
                                    for v in &self.dev_env {
                                        let color = match v.status {
                                            borrowed::DevEnvStatus::Ok => green(),
                                            borrowed::DevEnvStatus::Partial => amber(),
                                            borrowed::DevEnvStatus::MissingPath => red(),
                                            borrowed::DevEnvStatus::Empty => muted(),
                                            borrowed::DevEnvStatus::Command => accent(),
                                        };
                                        ui.horizontal_wrapped(|ui| {
                                            ui.colored_label(
                                                primary_text(),
                                                egui::RichText::new(&v.name)
                                                    .monospace()
                                                    .strong(),
                                            );
                                            ui.colored_label(
                                                muted(),
                                                borrowed::dev_env_scope_label(&v.scope),
                                            );
                                            ui.colored_label(
                                                color,
                                                borrowed::dev_env_status_label(v.status),
                                            );
                                        });
                                        let text = if v.expanded.trim().is_empty() {
                                            v.raw.clone()
                                        } else {
                                            v.expanded.clone()
                                        };
                                        if !text.trim().is_empty() {
                                            let resp = ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&text)
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(muted()),
                                                )
                                                .wrap(),
                                            );
                                            resp.on_hover_text(text.as_str());
                                        }
                                        ui.add_space(2.0);
                                    }
                                });
                        });
                }
            });
        if refresh_dev_env {
            self.dev_env = borrowed::audit_dev_environment();
            self.status = crate::trf!(
                "Переменные среды разработки перечитаны: найдено {}.",
                self.dev_env.len()
            );
        }

        // Кэши браузеров и приложений (только просмотр).
        let mut scan_app_space = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Кэши браузеров, приложений и пакетных менеджеров"));
                    if ui
                        .add_enabled(
                            !self.app_space_busy,
                            egui::Button::new(i18n::tr("🔍 Анализировать кэши")),
                        )
                        .on_hover_text(i18n::tr(
                            "Считает размеры только каталогов кэша (Chrome, Edge, Firefox, Yandex, Discord, npm, pip и др.); ничего не удаляет",
                        ))
                        .clicked()
                    {
                        scan_app_space = true;
                    }
                    if self.app_space_busy {
                        ui.spinner();
                        ui.colored_label(muted(), i18n::tr("Считаю размеры папок кэша..."));
                    }
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(i18n::tr(
                            "Только просмотр: считаются каталоги кэша без профилей и пользовательских данных; ничего не удаляется.",
                        ))
                        .size(10.5)
                        .color(muted()),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                if self.app_space_scanned {
                    if self.app_space.is_empty() {
                        ui.colored_label(muted(), i18n::tr("Кэши не найдены или пусты."));
                    } else {
                        let total: u64 = self.app_space.iter().map(|e| e.bytes).sum();
                        let total_files: u64 = self.app_space.iter().map(|e| e.files).sum();
                        ui.add(
                            egui::Label::new(crate::trf!(
                                "Найдено групп: {} • суммарно {} в {} файлах",
                                self.app_space.len(),
                                cleaner::format_bytes(total),
                                total_files
                            ))
                            .wrap(),
                        );
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .id_salt("dashboard_app_space_scroll")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                for entry in &self.app_space {
                                    let header = crate::trf!(
                                        "{} — {} ({} файлов) • {}",
                                        entry.app,
                                        cleaner::format_bytes(entry.bytes),
                                        entry.files,
                                        borrowed::app_space_category_label(&entry.category)
                                    );
                                    egui::CollapsingHeader::new(header)
                                        .id_salt(format!("app_space_entry_{}", entry.app))
                                        .show(ui, |ui| {
                                            for folder in &entry.folders {
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.colored_label(
                                                        primary_text(),
                                                        cleaner::format_bytes(folder.bytes),
                                                    );
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&folder.path)
                                                                .monospace()
                                                                .size(10.5)
                                                                .color(muted()),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                            }
                                        });
                                }
                            });
                    }
                } else if !self.app_space_busy {
                    ui.colored_label(
                        muted(),
                        i18n::tr(
                            "Нажми «Анализировать кэши», чтобы оценить занимаемое место.",
                        ),
                    );
                }
            });
        if scan_app_space {
            self.start_app_space_scan();
        }

        // Аудит реестра.
        let mut refresh_registry = false;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Аудит реестра (только чтение)"));
                    if ui
                        .button(i18n::tr("🔄 Проверить снова"))
                        .clicked()
                    {
                        refresh_registry = true;
                    }
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(i18n::tr(
                            "Проверяются битые пути App Paths, отсутствующие файлы в SharedDLLs и устаревшие программы в Run/RunOnce. Scrub ничего не удаляет и не меняет.",
                        ))
                        .size(10.5)
                        .color(muted()),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                if self.registry_issues.is_empty() {
                    ui.colored_label(
                        green(),
                        i18n::tr("Явных проблем в проверенных ветках реестра не найдено."),
                    );
                } else {
                    ui.colored_label(
                        amber(),
                        crate::trf!(
                            "Найдено находок: {} (показаны первые 60).",
                            self.registry_issues.len()
                        ),
                    );
                    egui::CollapsingHeader::new(i18n::tr("Показать находки"))
                        .id_salt("dashboard_registry_audit_list")
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("dashboard_registry_audit_scroll")
                                .max_height(240.0)
                                .show(ui, |ui| {
                                    for issue in self.registry_issues.iter().take(60) {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.colored_label(
                                                amber(),
                                                egui::RichText::new(
                                                    borrowed::registry_issue_kind_label(
                                                        &issue.kind,
                                                    ),
                                                )
                                                .strong(),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&issue.location)
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(muted()),
                                                )
                                                .wrap(),
                                            );
                                        });
                                        if !issue.target.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(crate::trf!(
                                                        "Цель: {}",
                                                        issue.target
                                                    ))
                                                    .monospace()
                                                    .size(10.0)
                                                    .color(muted()),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if !issue.detail.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(crate::trf!(
                                                        "Детали: {}",
                                                        issue.detail
                                                    ))
                                                    .size(10.0)
                                                    .color(muted()),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        ui.add_space(3.0);
                                    }
                                });
                        });
                }
            });
        if refresh_registry {
            self.registry_issues = borrowed::audit_registry_issues();
            self.status = crate::trf!(
                "Аудит реестра завершён: находок — {}.",
                self.registry_issues.len()
            );
        }

        // Локальный HTML-отчёт диагностики.
        let mut make_report = false;
        let mut open_reports = false;
        let mut open_report_file: Option<PathBuf> = None;
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .stroke(egui::Stroke::new(1.0_f32, border()))
            .shadow(soft_shadow())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(i18n::tr("Диагностика ПК: локальный HTML-отчёт"));
                    if ui
                        .add_enabled(
                            !self.diag_busy,
                            egui::Button::new(i18n::tr("📄 Собрать HTML-отчёт")),
                        )
                        .clicked()
                    {
                        make_report = true;
                    }
                    if ui.button(i18n::tr("📂 Папка отчётов")).clicked() {
                        open_reports = true;
                    }
                    if self.diag_busy {
                        ui.spinner();
                        ui.colored_label(muted(), i18n::tr("Собираю отчёт..."));
                    }
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(i18n::tr(
                            "В отчёт попадут: система, производительность, диски, S.M.A.R.T., WinRE, сеть, блокировщики, среда разработки, контекстное меню и находки аудита реестра. Файл создаётся локально в папке data/reports, без сети и скриптов.",
                        ))
                        .size(10.5)
                        .color(muted()),
                    )
                    .wrap(),
                );
                if let Some(summary) = &self.diagnostics_summary {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(crate::trf!(
                                "Последний отчёт: {}",
                                summary.path.display()
                            ))
                            .size(11.0)
                            .color(green()),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(crate::trf!(
                                "В отчёте: дисков — {}, накопителей S.M.A.R.T. — {}, блокировщиков — {}, переменных среды — {}, команд меню — {}, находок реестра — {}.",
                                summary.drives,
                                summary.smart_disks,
                                summary.blockers,
                                summary.dev_vars,
                                summary.context_entries,
                                summary.registry_issues
                            ))
                            .size(10.5)
                            .color(muted()),
                        )
                        .wrap(),
                    );
                    if ui
                        .small_button(i18n::tr("🌐 Открыть отчёт в браузере"))
                        .clicked()
                    {
                        open_report_file = Some(summary.path.clone());
                    }
                }
            });
        if make_report {
            self.start_diag_report();
        }
        if open_reports {
            let dir = leftovers::data_dir().join("reports");
            let _ = fs::create_dir_all(&dir);
            let _ = Command::new("explorer").arg(&dir).spawn();
        }
        if let Some(path) = open_report_file {
            let _ = Command::new("explorer").arg(&path).spawn();
        }

        if let Some(action) = pending_action {
            self.pending_confirm = Some(action);
        }
    }

    fn ui_dashboard(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.ui_dashboard_content(ui);
            });
    }

    fn ui_dashboard_content(&mut self, ui: &mut egui::Ui) {
        ui.heading(i18n::tr("Обзор системы"));
        ui.colored_label(
            muted(),
            i18n::tr(
                "Глубокая очистка системы, деинсталлятор программ, поиск остатков и автозагрузка.",
            ),
        );
        // Сезонный и новогодний виджеты закреплены в боковом меню, поэтому
        // обзор начинается сразу с карточек (отступ-референс 16 px).
        ui.add_space(16.0);

        let rules_count = self.rules_file.as_ref().map_or(0, |r| r.rules.len());
        let selected_count = self.selected_rules.len();
        let (found_text, found_sub) = match &self.clean_report {
            Some(r) if r.mode == "apply" => (
                cleaner::format_bytes(r.total_bytes_deleted),
                crate::trf!("В Корзину: {} файлов", r.total_files_deleted),
            ),
            Some(r) => (
                cleaner::format_bytes(r.total_bytes_found),
                crate::trf!("{} файлов найдено", r.total_files_found),
            ),
            None => (
                "—".to_string(),
                i18n::tr("Ещё не сканировалось").to_string(),
            ),
        };
        let apps_text = if self.apps_list.is_empty() {
            "—".to_string()
        } else {
            self.apps_list.len().to_string()
        };
        let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let disk_root = format!("{}\\", system_drive.trim_end_matches('\\'));
        let (disk_free_text, disk_sub) = match system::disk_space(&disk_root) {
            Some((free, total)) => (
                cleaner::format_bytes(free),
                crate::trf!("из {} на {}", cleaner::format_bytes(total), system_drive),
            ),
            None => ("—".to_string(), i18n::tr("нет данных").to_string()),
        };

        ui.horizontal_wrapped(|ui| {
            Self::draw_card(
                ui,
                &i18n::tr("Правил очистки"),
                &rules_count.to_string(),
                &crate::trf!("Выбрано: {selected_count}"),
                accent(),
            );
            ui.add_space(10.0);
            Self::draw_card(
                ui,
                &i18n::tr("Найдено мусора"),
                &found_text,
                &found_sub,
                green(),
            );
            ui.add_space(10.0);
            Self::draw_card(
                ui,
                &i18n::tr("Свободно на диске"),
                &disk_free_text,
                &disk_sub,
                accent(),
            );
            ui.add_space(10.0);
            Self::draw_card(
                ui,
                &i18n::tr("Программ в реестре"),
                &apps_text,
                &i18n::tr("HKLM / HKCU (32 и 64 бит)"),
                amber(),
            );
        });

        ui.add_space(8.0);
        if self.clean_history.runs == 0 {
            ui.colored_label(
                muted(),
                i18n::tr("🧾 История очисток пока пуста — сделай первую очистку."),
            );
        } else {
            ui.colored_label(
                muted(),
                crate::trf!(
                    "🧾 Всего очищено: запусков — {}, в Корзину — {} файлов ({}), удалено пустых папок — {}.",
                    self.clean_history.runs,
                    self.clean_history.total_files_deleted,
                    cleaner::format_bytes(self.clean_history.total_bytes_deleted),
                    self.clean_history.total_dirs_deleted
                ),
            );
        }

        ui.add_space(20.0);
        ui.strong(i18n::tr("Быстрые действия"));
        ui.add_space(8.0);
        let busy_all = self.clean_busy || self.leftovers_busy || self.uninstalling_name.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy_all,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⚡  Очистить весь ПК (в Корзину)"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(green_fill())
                    .corner_radius(8.0)
                    .min_size(egui::vec2(260.0, 42.0)),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::CleanAll);
            }
            ui.add_space(8.0);
            if ui
                .add_enabled(
                    !busy_all,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⚡  Быстрая очистка (система)"))
                            .color(egui::Color32::BLACK),
                    )
                    .fill(amber())
                    .corner_radius(8.0)
                    .min_size(egui::vec2(240.0, 42.0)),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::CleanQuick);
            }
            ui.add_space(8.0);
            if ui
                .add_enabled(
                    !busy_all,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⚙  Оптимизировать ПК"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(teal_fill())
                    .corner_radius(8.0)
                    .min_size(egui::vec2(200.0, 42.0)),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::Optimize);
            }
            ui.add_space(8.0);
            if ui
                .add_enabled(
                    !self.clean_busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("🔍  Проверить весь ПК"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(accent_fill())
                    .corner_radius(8.0)
                    .min_size(egui::vec2(200.0, 42.0)),
                )
                .clicked()
            {
                self.select_all_rules();
                self.start_clean(false);
                self.tab = Tab::Clean;
            }
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(i18n::tr("📦  Программы и удаление"))
                        .corner_radius(8.0)
                        .min_size(egui::vec2(200.0, 42.0)),
                )
                .clicked()
            {
                self.apps_list = apps::list_installed_apps(self.include_system);
                self.status = crate::trf!("Найдено программ: {}", self.apps_list.len());
                self.tab = Tab::Apps;
            }
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(i18n::tr("🚀  Автозагрузка"))
                        .corner_radius(8.0)
                        .min_size(egui::vec2(160.0, 42.0)),
                )
                .clicked()
            {
                self.startup_items = startup::list_startup_items();
                self.status = crate::trf!("В автозагрузке найдено: {}", self.startup_items.len());
                self.tab = Tab::Startup;
            }
            ui.add_space(8.0);
            if ui
                .add_enabled(
                    !busy_all,
                    egui::Button::new(i18n::tr("🧺  Очистить Корзину"))
                        .corner_radius(8.0)
                        .min_size(egui::vec2(170.0, 42.0)),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::EmptyRecycleBin);
            }
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(i18n::tr("🌐  Сбросить DNS-кэш"))
                        .corner_radius(8.0)
                        .min_size(egui::vec2(180.0, 42.0)),
                )
                .clicked()
            {
                match system::flush_dns() {
                    Ok(msg) => self.status = msg,
                    Err(err) => self.status = err,
                }
            }
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(i18n::tr("🧰  Инструменты (дубликаты, большие файлы)"))
                        .corner_radius(8.0)
                        .min_size(egui::vec2(280.0, 42.0)),
                )
                .clicked()
            {
                self.tab = Tab::Tools;
                self.tools_result = None;
                self.tools_selected.clear();
                self.tools_progress.clear();
                self.status = crate::trf!(
                    "Инструменты: {}. Выбери папку и нажми «Сканировать».",
                    self.tools_mode.label()
                );
            }
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(i18n::tr("🎛  Твики Windows (winutil / MakuTweaker)"))
                        .corner_radius(8.0)
                        .min_size(egui::vec2(280.0, 42.0)),
                )
                .clicked()
            {
                self.tab = Tab::Tweaks;
                self.tweaks_state = tweaks::load_state();
                self.tweaks_category = "Все".to_string();
            }
        });

        if self.clean_busy {
            ui.add_space(10.0);
            self.ui_clean_progress(ui, 380.0);
        }

        self.ui_dashboard_extras(ui);

        ui.add_space(22.0);
        egui::Frame::new()
            .fill(bg_card())
            .corner_radius(10.0)
            .inner_margin(14.0)
            .show(ui, |ui| {
                ui.strong(i18n::tr("Безопасность"));
                ui.add_space(6.0);
                ui.label(i18n::tr("• Приложение запускается с правами администратора (UAC манифест)."));
                ui.label(i18n::tr("• Перед очисткой, оптимизацией, удалением программ, очисткой Корзины и действиями с автозагрузкой (отключить/включить, снять задачу, удалить) показывается подтверждение с оценкой важности."));
                ui.label(i18n::tr("• Системные и важные приложения (Windows/Microsoft, runtime, драйверы, антивирусы) и системные записи автозагрузки защищены; служебные процессы (explorer.exe, rundll32.exe, svchost.exe и др.) нельзя завершить кнопкой «Снять задачу»."));
                ui.label(i18n::tr("• «🔎 Остатки»: поиск по названию или «🌐 Найти все остатки» — папки в AppData/ProgramData и ветки реестра, не привязанные к установленным программам; системные пути исключаются, удаление HIGH — только после подтверждения."));
                ui.label(i18n::tr("• Все файлы и папки удаляются строго в Корзину Windows; старые .reg-бэкапы тоже отправляются в Корзину."));
                ui.label(i18n::tr("• Перед удалением любой ветки реестра создаётся .reg-бэкап в backups/."));
                ui.label(i18n::tr("• «⚙ Оптимизировать ПК» чистит только временные файлы/кэш, удаляет пустые папки и сбрасывает DNS-кэш; Корзина не очищается."));
                ui.label(i18n::tr("• Ошибки доступа и занятые файлы просто пропускаются, без падения программы."));
                ui.label(i18n::tr("• Системные папки (Windows, System32, Program Files, корни дисков) заблокированы."));
                ui.label(i18n::tr("• «🧰 Инструменты» (идеи из czkawka): поиск дубликатов по SHA-256, больших и пустых файлов, пустых папок; выбранное перемещается в Корзину только после подтверждения."));
                ui.label(i18n::tr("• «🎛 Твики Windows» (идеи из winutil и MakuTweaker): каждая настройка реестра применяется только после подтверждения, с .reg-бэкапом всех затронутых веток; при сбое бэкапа изменение отменяется, любой твик можно вернуть кнопкой «Вернуть как было»."));
            });
    }

    /// Простая вкладка «Очистка»: только большие кнопки и результат.
    fn ui_simple_clean_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    ui.colored_label(
                        accent(),
                        egui::RichText::new(i18n::tr("Очистка компьютера")).size(30.0).strong(),
                    );
                    ui.colored_label(
                        muted(),
                        egui::RichText::new(
                            i18n::tr("Выбери, что сделать. Всё удаляется только в Корзину и с подтверждением."),
                        )
                        .size(16.0),
                    );
                });
                ui.add_space(16.0);

                ui.vertical_centered(|ui| {
                    if ui
                        .add_enabled(
                            !self.clean_busy,
                            egui::Button::new(
                                egui::RichText::new(i18n::tr("🔍  Проверить компьютер (ничего не удалять)"))
                                    .size(18.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(accent_fill())
                            .corner_radius(14.0)
                            .min_size(egui::vec2(430.0, 54.0)),
                        )
                        .clicked()
                    {
                        self.select_all_rules();
                        self.start_clean(false);
                    }
                    ui.add_space(10.0);
                    if ui
                        .add_enabled(
                            !self.clean_busy,
                            egui::Button::new(
                                egui::RichText::new(i18n::tr("🧹  Очистить весь ПК (в Корзину)"))
                                    .size(20.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(green_fill())
                            .corner_radius(14.0)
                            .min_size(egui::vec2(430.0, 62.0)),
                        )
                        .clicked()
                    {
                        self.pending_confirm = Some(ConfirmAction::CleanAll);
                    }
                    ui.add_space(10.0);
                    if ui
                        .add_enabled(
                            !self.clean_busy,
                            egui::Button::new(
                                egui::RichText::new(i18n::tr("⚡  Быстрая очистка (система и кэш)"))
                                    .size(18.0)
                                    .strong()
                                    .color(egui::Color32::BLACK),
                            )
                            .fill(amber())
                            .corner_radius(14.0)
                            .min_size(egui::vec2(430.0, 54.0)),
                        )
                        .clicked()
                    {
                        self.pending_confirm = Some(ConfirmAction::CleanQuick);
                    }
                    ui.add_space(10.0);
                    if ui
                        .add_enabled(
                            !self.clean_busy,
                            egui::Button::new(
                                egui::RichText::new(i18n::tr("⚙  Оптимизировать ПК (кэш + DNS)"))
                                    .size(18.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(teal_fill())
                            .corner_radius(14.0)
                            .min_size(egui::vec2(430.0, 54.0)),
                        )
                        .clicked()
                    {
                        self.pending_confirm = Some(ConfirmAction::Optimize);
                    }
                });

                if self.clean_busy {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        self.ui_clean_progress(ui, 400.0);
                    });
                }

                if let Some(report) = &self.clean_report {
                    let text = self.clean_result_text(report);
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        egui::Frame::new()
                            .fill(bg_card())
                            .corner_radius(14.0)
                            .inner_margin(14.0)
                            .show(ui, |ui| {
                                ui.colored_label(
                                    green(),
                                    egui::RichText::new(text).size(17.0).strong(),
                                );
                            });
                    });
                }
            });
    }

    fn add_custom_folder(&mut self) {
        let raw = self.custom_folder_input.trim().to_string();
        match tools::validate_folder(&raw) {
            Ok(path) => {
                let normalized = path.to_string_lossy().trim_end_matches('\\').to_string();
                if self
                    .custom_folders
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(&normalized))
                {
                    self.status = crate::trf!("Папка уже в списке: {}", normalized);
                } else {
                    self.custom_folders.push(normalized.clone());
                    self.custom_folder_input.clear();
                    self.save_settings();
                    self.status = crate::trf!("Папка добавлена для очистки: {}", normalized);
                }
            }
            Err(err) => self.status = err,
        }
    }

    fn add_exclusion_folder(&mut self) {
        let raw = self.exclusion_input.trim().to_string();
        match tools::validate_exclusion_folder(&raw) {
            Ok(normalized) => {
                let key = normalized.to_lowercase();
                if self
                    .excluded_folders
                    .iter()
                    .any(|f| f.to_lowercase() == key)
                {
                    self.status = crate::trf!("Папка уже в исключениях: {}", normalized);
                } else {
                    self.excluded_folders.push(normalized.clone());
                    self.exclusion_input.clear();
                    self.save_settings();
                    self.status = crate::trf!("Папка добавлена в исключения: {}", normalized);
                }
            }
            Err(err) => self.status = err,
        }
    }

    /// Панель пользовательских папок в расширенной вкладке «Очистка».
    fn ui_custom_folders_panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.custom_busy;
        let selected_count = self.custom_folders.len();
        egui::CollapsingHeader::new(crate::trf!(
            "🧹 Пользовательские папки для очистки: {}",
            selected_count
        ))
        .id_salt("clean_custom_folders")
        .default_open(false)
        .show(ui, |ui| {
            ui.colored_label(
                muted(),
                i18n::tr("Добавь свои папки (например, папку со скачанными архивами): Scrub отправит их содержимое в Корзину. Сами корневые папки не удаляются, системные каталоги запрещены, папки-исключения пропускаются."),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(i18n::tr("Папка:"));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.custom_folder_input)
                        .desired_width(420.0)
                        .hint_text(i18n::tr("C:\\Users\\Имя\\Downloads\\Archive")),
                );
                if ui
                    .add_enabled(
                        !busy && !self.custom_folder_input.trim().is_empty(),
                        egui::Button::new(i18n::tr("➕ Добавить")),
                    )
                    .clicked()
                {
                    self.add_custom_folder();
                }
            });
            ui.add_space(4.0);
            if self.custom_folders.is_empty() {
                ui.colored_label(
                    muted(),
                    i18n::tr("Пользовательские папки пока не добавлены."),
                );
            } else {
                let mut remove_idx: Option<usize> = None;
                egui::ScrollArea::vertical()
                    .id_salt("custom_folders_scroll")
                    .max_height(130.0)
                    .show(ui, |ui| {
                        for (idx, folder) in self.custom_folders.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.monospace(folder);
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(i18n::tr("Убрать")).small(),
                                    )
                                    .clicked()
                                {
                                    remove_idx = Some(idx);
                                }
                            });
                        }
                    });
                if let Some(idx) = remove_idx {
                    let removed = self.custom_folders.remove(idx);
                    self.save_settings();
                    self.status = crate::trf!("Папка убрана из списка: {}", removed);
                }
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !busy && !self.custom_folders.is_empty(),
                        egui::Button::new(i18n::tr("🔍 Проверить папки (dry-run)")),
                    )
                    .clicked()
                {
                    self.start_custom_clean(false);
                }
                if ui
                    .add_enabled(
                        !busy && !self.custom_folders.is_empty(),
                        egui::Button::new(
                            egui::RichText::new(i18n::tr("🧹 Очистить папки в Корзину"))
                                .color(egui::Color32::WHITE),
                        )
                        .fill(red_fill())
                        .corner_radius(6.0),
                    )
                    .clicked()
                {
                    self.pending_confirm = Some(ConfirmAction::CustomFoldersClean {
                        folders: self.custom_folders.len(),
                    });
                }
                if busy {
                    if ui
                        .add_enabled(
                            !self.custom_cancel.load(Ordering::Relaxed),
                            egui::Button::new(i18n::tr("⏹ Остановить")),
                        )
                        .clicked()
                    {
                        self.custom_cancel.store(true, Ordering::SeqCst);
                        self.status =
                            i18n::tr("Останавливаю после текущего файла...").to_string();
                    }
                    ui.spinner();
                    ui.colored_label(muted(), self.custom_progress.clone());
                }
            });
            if let Some(report) = &self.custom_report {
                ui.add_space(6.0);
                let summary = if report.mode == "apply" {
                    crate::trf!(
                        "Итог по папкам: найдено {} файлов ({}), в Корзину — {} ({}), пустых папок удалено — {}, пропущено/занято — {}, исключено — {}.",
                        report.total_files_found,
                        cleaner::format_bytes(report.total_bytes_found),
                        report.total_files_deleted,
                        cleaner::format_bytes(report.total_bytes_deleted),
                        report.total_dirs_deleted,
                        report.total_failed,
                        report.total_skipped_excluded
                    )
                } else {
                    crate::trf!(
                        "Проверка: найдено {} файлов ({}). Ничего не удалено.",
                        report.total_files_found,
                        cleaner::format_bytes(report.total_bytes_found)
                    )
                };
                ui.colored_label(
                    if report.mode == "apply" { green() } else { amber() },
                    egui::RichText::new(summary).strong(),
                );
                egui::Grid::new("custom_folders_report_grid")
                    .striped(true)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        ui.strong(i18n::tr("Папка"));
                        ui.strong(i18n::tr("Файлов"));
                        ui.strong(i18n::tr("Размер"));
                        if report.mode == "apply" {
                            ui.strong(i18n::tr("В Корзину"));
                        }
                        ui.strong(i18n::tr("Примечание"));
                        ui.end_row();
                        for f in &report.folders {
                            ui.monospace(&f.folder);
                            ui.label(f.files_found.to_string());
                            ui.colored_label(green(), cleaner::format_bytes(f.bytes_found));
                            if report.mode == "apply" {
                                ui.label(crate::trf!(
                                    "{} шт. ({})",
                                    f.files_deleted,
                                    cleaner::format_bytes(f.bytes_deleted)
                                ));
                            }
                            let note = if !f.blocked_reason.is_empty() {
                                f.blocked_reason.clone()
                            } else if f.skipped_excluded > 0 {
                                crate::trf!("исключено: {}", f.skipped_excluded)
                            } else if f.failed_items > 0 {
                                crate::trf!("пропущено/занято: {}", f.failed_items)
                            } else {
                                "—".to_string()
                            };
                            ui.colored_label(
                                if !f.blocked_reason.is_empty() {
                                    amber()
                                } else {
                                    muted()
                                },
                                note,
                            );
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn ui_clean_tab(&mut self, ui: &mut egui::Ui) {
        if self.simple_mode {
            self.ui_simple_clean_tab(ui);
            return;
        }
        ui.heading(i18n::tr("Очистка системы и кешей"));
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label("rules.json:");
            ui.text_edit_singleline(&mut self.rules_path);
            if ui.button(i18n::tr("Перезагрузить")).clicked() {
                let res = if is_embedded_rules_path(&self.rules_path) {
                    cleaner::load_embedded_rules()
                } else {
                    cleaner::load_rules(Path::new(&self.rules_path))
                };
                match res {
                    Ok(r) => {
                        self.selected_rules.clear();
                        for rule in &r.rules {
                            self.selected_rules.insert(rule.id.clone());
                        }
                        self.status = crate::trf!("Загружено {} правил.", r.rules.len());
                        self.rules_file = Some(r);
                    }
                    Err(e) => self.status = crate::trf!("Ошибка: {e}"),
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.clean_busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("🔍 Сканировать (dry-run)")).color(egui::Color32::WHITE),
                    )
                    .fill(accent_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.start_clean(false);
            }

            let has_files = self
                .clean_report
                .as_ref()
                .is_some_and(|r| r.total_files_found > 0);
            if ui
                .add_enabled(
                    has_files && !self.clean_busy,
                    egui::Button::new(i18n::tr("🗑 Очистить выбранное в Корзину")).corner_radius(6.0),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::CleanSelected);
            }

            if ui
                .add_enabled(
                    !self.clean_busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⚡ Очистить весь ПК")).color(egui::Color32::WHITE),
                    )
                    .fill(green_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::CleanAll);
            }

            if ui
                .add_enabled(
                    !self.clean_busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⚡ Быстрая очистка (система)"))
                            .color(egui::Color32::BLACK),
                    )
                    .fill(amber())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::CleanQuick);
            }

            if ui
                .add_enabled(
                    !self.clean_busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("⚙ Оптимизировать ПК"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(teal_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::Optimize);
            }

            if ui
                .add_enabled(
                    self.clean_report.is_some(),
                    egui::Button::new(i18n::tr("📋 Копировать отчёт")).corner_radius(6.0),
                )
                .clicked()
                && let Some(report) = &self.clean_report
            {
                let text = crate::trf!(
                    "Scrub — отчёт ({})\nНайдено: {} файлов ({})\nВ Корзину: {} файлов ({})\nУдалено пустых папок: {}\nПропущено/занято: {}",
                    if report.mode == "apply" { i18n::tr("очистка") } else { i18n::tr("просмотр") },
                    report.total_files_found,
                    cleaner::format_bytes(report.total_bytes_found),
                    report.total_files_deleted,
                    cleaner::format_bytes(report.total_bytes_deleted),
                    report.total_dirs_deleted,
                    report.total_failed
                );
                ui.ctx().copy_text(text);
                self.status = i18n::tr("Сводка отчёта скопирована в буфер обмена.").to_string();
            }

            if ui
                .add_enabled(
                    self.clean_report.is_some() && !self.clean_busy,
                    egui::Button::new(i18n::tr("💾 Сохранить report.json")).corner_radius(6.0),
                )
                .clicked()
                && let Some(report) = &self.clean_report
            {
                match serde_json::to_string_pretty(report) {
                    Ok(json) => match fs::write("report.json", json) {
                        Ok(()) => self.status = i18n::tr("Отчёт сохранён в report.json").to_string(),
                        Err(e) => self.status = crate::trf!("Ошибка сохранения отчёта: {e}"),
                    },
                    Err(e) => self.status = crate::trf!("Ошибка JSON: {e}"),
                }
            }

            if ui
                .add_enabled(
                    self.clean_report.is_some() && !self.clean_busy,
                    egui::Button::new(i18n::tr("🌐 Сохранить report.html")).corner_radius(6.0),
                )
                .clicked()
                && let Some(report) = &self.clean_report
            {
                match extras::save_html_report(report, Path::new("report.html")) {
                    Ok(()) => self.status = i18n::tr("HTML-отчёт сохранён в report.html").to_string(),
                    Err(e) => self.status = crate::trf!("Ошибка сохранения HTML-отчёта: {e}"),
                }
            }
        });

        if self.clean_busy {
            ui.add_space(6.0);
            self.ui_clean_progress(ui, 380.0);
        }

        if self.clean_is_optimize
            && let Some(report) = &self.clean_report
            && report.mode == "apply"
        {
            let text = self.clean_result_text(report);
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(bg_card())
                .corner_radius(10.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.colored_label(green(), egui::RichText::new(text).strong());
                });
        }

        ui.add_space(8.0);
        self.ui_custom_folders_panel(ui);

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n::tr("Категория:"));
            for cat in ["all", "system", "apps", "gaming", "browser", "gpu-cache"] {
                let title = rule_category_display(cat);
                ui.selectable_value(&mut self.category_filter, cat.to_string(), title);
            }
            ui.separator();
            if ui.small_button(i18n::tr("Выбрать все")).clicked() {
                self.select_all_rules();
            }
            if ui.small_button(i18n::tr("Снять все")).clicked() {
                self.selected_rules.clear();
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n::tr("Поиск правил:"));
            ui.add(
                egui::TextEdit::singleline(&mut self.rule_search)
                    .desired_width(260.0)
                    .hint_text(i18n::tr("например: Chrome, Temp, кэш")),
            );
            if !self.rule_search.is_empty() && ui.small_button(i18n::tr("✕ Сбросить")).clicked()
            {
                self.rule_search.clear();
            }
        });

        let total_rules = self.rules_file.as_ref().map_or(0, |r| r.rules.len());
        let search_lower = self.rule_search.trim().to_lowercase();
        let browser_rules: Vec<(String, String, String, String)> = self
            .rules_file
            .as_ref()
            .map(|rf| {
                rf.rules
                    .iter()
                    .filter(|r| {
                        let cat_ok =
                            self.category_filter == "all" || r.category == self.category_filter;
                        let search_ok = search_lower.is_empty()
                            || r.name.to_lowercase().contains(&search_lower)
                            || r.id.to_lowercase().contains(&search_lower)
                            || r.category.to_lowercase().contains(&search_lower)
                            || rule_category_display(&r.category)
                                .to_lowercase()
                                .contains(&search_lower);
                        cat_ok && search_ok
                    })
                    .map(|r| {
                        (
                            r.id.clone(),
                            r.name.clone(),
                            r.category.clone(),
                            r.description.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let filtered_count = browser_rules.len();
        ui.add_space(2.0);
        ui.colored_label(
            muted(),
            crate::trf!(
                "Правил всего: {} • по фильтру: {} • выбрано: {}",
                total_rules,
                filtered_count,
                self.selected_rules.len()
            ),
        );
        egui::CollapsingHeader::new(crate::trf!(
            "📚 Список правил с поиском ({})",
            filtered_count
        ))
        .id_salt("clean_rule_browser")
        .default_open(false)
        .show(ui, |ui| {
            if browser_rules.is_empty() {
                ui.colored_label(muted(), i18n::tr("По этому запросу правила не найдены."));
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt("clean_rule_browser_scroll")
                .max_height(220.0)
                .show(ui, |ui| {
                    for (id, name, category, description) in &browser_rules {
                        ui.horizontal(|ui| {
                            let mut checked = self.selected_rules.contains(id);
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    self.selected_rules.insert(id.clone());
                                } else {
                                    self.selected_rules.remove(id);
                                }
                            }
                            ui.colored_label(muted(), rule_category_display(category));
                            ui.label(name);
                            if !description.is_empty() {
                                ui.colored_label(muted(), egui::RichText::new(description).small());
                            }
                        });
                    }
                });
        });

        ui.separator();

        if let Some(report) = &self.clean_report {
            ui.horizontal(|ui| {
                ui.colored_label(
                    green(),
                    egui::RichText::new(crate::trf!(
                        "Итого найдено: {} файлов ({})",
                        report.total_files_found,
                        cleaner::format_bytes(report.total_bytes_found)
                    ))
                    .strong(),
                );
                if report.mode == "apply" {
                    ui.colored_label(
                        amber(),
                        crate::trf!(
                            "  |  В Корзину: {} ({})  |  Пустых папок: {}  |  Пропущено: {}",
                            report.total_files_deleted,
                            cleaner::format_bytes(report.total_bytes_deleted),
                            report.total_dirs_deleted,
                            report.total_failed
                        ),
                    );
                }
            });
            ui.add_space(4.0);

            egui::ScrollArea::vertical().show(ui, |ui| {
                let is_apply = report.mode == "apply";
                let mut rows: Vec<&cleaner::RuleReport> = report
                    .rules
                    .iter()
                    .filter(|r| {
                        r.files_found > 0
                            && (self.category_filter == "all" || r.category == self.category_filter)
                    })
                    .collect();
                // Самые «тяжёлые» правила — наверх.
                rows.sort_by_key(|r| std::cmp::Reverse(r.bytes_found));
                egui::Grid::new("clean_results_grid")
                    .striped(true)
                    .min_col_width(60.0)
                    .show(ui, |ui| {
                        ui.strong(i18n::tr("Вкл"));
                        ui.strong(i18n::tr("Категория"));
                        ui.strong(i18n::tr("Правило"));
                        ui.strong(i18n::tr("Файлов"));
                        ui.strong(i18n::tr("Размер"));
                        if is_apply {
                            ui.strong(i18n::tr("Ошибок"));
                        }
                        ui.end_row();

                        for r in rows {
                            let mut checked = self.selected_rules.contains(&r.id);
                            if ui.checkbox(&mut checked, "").changed() {
                                if checked {
                                    self.selected_rules.insert(r.id.clone());
                                } else {
                                    self.selected_rules.remove(&r.id);
                                }
                            }
                            ui.colored_label(muted(), rule_category_display(&r.category));
                            ui.label(&r.name);
                            ui.label(r.files_found.to_string());
                            ui.colored_label(green(), cleaner::format_bytes(r.bytes_found));
                            if is_apply {
                                if r.failed_items > 0 {
                                    ui.colored_label(red(), r.failed_items.to_string());
                                } else {
                                    ui.colored_label(muted(), "0");
                                }
                            }
                            ui.end_row();
                        }
                    });
            });
        } else {
            ui.label(i18n::tr(
                "Нажми «Сканировать (dry-run)», чтобы увидеть, сколько места можно освободить.",
            ));
        }
    }

    /// Вкладка «Расписания»: только рекомендации по регулярному обслуживанию.
    /// Scrub не создаёт задач автоочистки и запускает очистку только после подтверждения.
    fn ui_schedules_tab(&mut self, ui: &mut egui::Ui) {
        let mut open_scheduler = false;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let max_w = ui.available_width().min(820.0);
                ui.scope(|ui| {
                    ui.set_max_width(max_w);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    ui.colored_label(
                        accent(),
                        egui::RichText::new(i18n::tr("РЕГУЛЯРНОЕ ОБСЛУЖИВАНИЕ"))
                            .size(10.0)
                            .strong(),
                    );
                    ui.add_space(4.0);
                    ui.colored_label(
                        primary_text(),
                        egui::RichText::new(i18n::tr("Пусть порядок станет привычкой"))
                            .size(24.0)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(i18n::tr(
                                "Scrub не запускает очистку сам и не создаёт задач автоочистки: любое удаление выполняется только после вашего подтверждения.",
                            ))
                            .size(11.5)
                            .color(muted()),
                        )
                        .wrap(),
                    );
                    ui.add_space(18.0);

                    ui.colored_label(
                        egui::Color32::from_rgb(148, 163, 184),
                        egui::RichText::new(i18n::tr("Рекомендуемый ритм"))
                            .size(10.0)
                            .strong(),
                    );
                    ui.add_space(8.0);

                    let paint_row = |ui: &mut egui::Ui,
                                     icon: SideIcon,
                                     title: &str,
                                     desc: &str,
                                     cadence: &str| {
                        let width = ui.available_width();
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(width, 62.0), egui::Sense::hover());
                        let painter = ui.painter();
                        painter.rect_filled(rect, 12.0, bg_card());
                        painter.rect_stroke(
                            rect,
                            12.0,
                            egui::Stroke::new(1.0_f32, border()),
                            egui::StrokeKind::Inside,
                        );
                        Self::paint_icon_tile(
                            painter,
                            egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 16.0, rect.center().y - 16.0),
                                egui::vec2(32.0, 32.0),
                            ),
                            icon,
                            accent(),
                        );
                        // Плашка периодичности справа.
                        let cadence_galley = painter.layout_no_wrap(
                            cadence.to_string(),
                            egui::FontId::proportional(10.0),
                            accent(),
                        );
                        let pill_w = cadence_galley.size().x + 20.0;
                        let pill = egui::Rect::from_min_size(
                            egui::pos2(
                                rect.right() - 16.0 - pill_w,
                                rect.center().y - 11.0,
                            ),
                            egui::vec2(pill_w, 22.0),
                        );
                        painter.rect_filled(
                            pill,
                            11.0,
                            egui::Color32::from_rgba_unmultiplied(59, 130, 246, 34),
                        );
                        painter.rect_stroke(
                            pill,
                            11.0,
                            egui::Stroke::new(
                                1.0_f32,
                                egui::Color32::from_rgba_unmultiplied(96, 160, 255, 70),
                            ),
                            egui::StrokeKind::Inside,
                        );
                        let cadence_w = cadence_galley.size().x;
                        let cadence_h = cadence_galley.size().y;
                        painter.galley(
                            egui::pos2(
                                pill.center().x - cadence_w * 0.5,
                                pill.center().y - cadence_h * 0.5,
                            ),
                            cadence_galley,
                            accent(),
                        );
                        let text_x = rect.left() + 16.0 + 32.0 + 12.0;
                        let wrap = (pill.left() - 14.0 - text_x).max(120.0);
                        let title_galley = painter.layout(
                            title.to_string(),
                            egui::FontId::proportional(13.0),
                            primary_text(),
                            wrap,
                        );
                        let desc_galley = painter.layout(
                            desc.to_string(),
                            egui::FontId::proportional(10.5),
                            muted(),
                            wrap,
                        );
                        let title_h = title_galley.size().y;
                        let block_h = title_h + 3.0 + desc_galley.size().y;
                        let top = rect.center().y - block_h * 0.5;
                        painter.galley(
                            egui::pos2(text_x, top),
                            title_galley,
                            primary_text(),
                        );
                        painter.galley(
                            egui::pos2(text_x, top + title_h + 3.0),
                            desc_galley,
                            muted(),
                        );
                    };

                    paint_row(
                        ui,
                        SideIcon::Broom,
                        &i18n::tr("Быстрая очистка"),
                        &i18n::tr(
                            "Временные файлы, кэш и системные логи. Занимает пару минут и не трогает программы.",
                        ),
                        &i18n::tr("Каждую неделю"),
                    );
                    ui.add_space(8.0);
                    paint_row(
                        ui,
                        SideIcon::Sparkle,
                        &i18n::tr("Очистка всего ПК"),
                        &i18n::tr(
                            "Все правила очистки: кэши браузеров, игр и приложений, временные файлы и логи.",
                        ),
                        &i18n::tr("Раз в месяц"),
                    );
                    ui.add_space(8.0);
                    paint_row(
                        ui,
                        SideIcon::Search,
                        &i18n::tr("Проверка и порядок"),
                        &i18n::tr(
                            "Остатки удалённых программ, автозагрузка, дубликаты и большие файлы.",
                        ),
                        &i18n::tr("Раз в сезон"),
                    );
                    ui.add_space(18.0);

                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(18)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                primary_text(),
                                egui::RichText::new(i18n::tr("Как действовать"))
                                    .size(14.0)
                                    .strong(),
                            );
                            ui.add_space(10.0);
                            for bullet in [
                                i18n::tr(
                                    "• Выберите подходящий день и запускайте нужный раздел Scrub вручную — так вы всегда контролируете, что будет удалено.",
                                ),
                                i18n::tr(
                                    "• Для напоминания создайте задачу в Планировщике заданий Windows: она поможет не забыть о регулярном обслуживании.",
                                ),
                                i18n::tr(
                                    "• Автоматические задачи очистки Scrub не создаёт: очистка без подтверждения невозможна.",
                                ),
                            ] {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(bullet).size(11.0).color(muted()),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                            }
                            ui.add_space(8.0);
                            let btn = ui.add_sized(
                                [244.0, 32.0],
                                egui::Button::new(
                                    egui::RichText::new(i18n::tr(
                                        "Открыть Планировщик заданий",
                                    ))
                                    .size(12.0)
                                    .color(egui::Color32::WHITE),
                                )
                                .fill(accent_fill())
                                .corner_radius(8.0),
                            );
                            if btn.clicked() {
                                open_scheduler = true;
                            }
                            ui.add_space(8.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Откроется системная оснастка taskschd.msc. Scrub не добавляет в неё задачи и не выполняет очистку в фоне.",
                                    ))
                                    .size(10.5)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                        });
                });
            });

        if open_scheduler {
            // Открываем только системную оснастку Планировщика заданий — без создания задач.
            let system_root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let mmc = Path::new(&system_root).join("System32").join("mmc.exe");
            self.status = i18n::tr("Открываю Планировщик заданий Windows...").to_string();
            if let Err(e) = Command::new(&mmc).arg("taskschd.msc").spawn() {
                self.status = crate::trf!("Не удалось открыть Планировщик заданий: {e}");
            }
        }
    }

    /// Вкладка «Параметры»: Liquid Glass, язык интерфейса, системные компоненты
    /// в списке программ и сведения о приложении.
    fn ui_settings_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut pending_glass: Option<bool> = None;
        let mut pending_language: Option<LanguageSetting> = None;
        let mut pending_theme: Option<ThemeSetting> = None;
        let mut pending_newyear: Option<bool> = None;
        let mut relaunch_requested = false;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let max_w = ui.available_width().min(820.0);
                ui.scope(|ui| {
                    ui.set_max_width(max_w);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    ui.colored_label(
                        accent(),
                        egui::RichText::new(i18n::tr("НАСТРОЙКИ SCRUB"))
                            .size(10.0)
                            .strong(),
                    );
                    ui.add_space(4.0);
                    ui.colored_label(
                        primary_text(),
                        egui::RichText::new(i18n::tr("Настройте Scrub под себя"))
                            .size(24.0)
                            .strong(),
                    );
                    ui.add_space(6.0);
                    ui.colored_label(
                        muted(),
                        egui::RichText::new(i18n::tr(
                            "Изменения применяются сразу и сохраняются между запусками.",
                        ))
                        .size(11.5),
                    );
                    ui.add_space(18.0);

                    // Оформление и язык.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Оформление и язык"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            if let Some(choice) = Self::theme_row(ui, self.theme) {
                                pending_theme = Some(choice);
                            }
                            ui.add_space(2.0);
                            if Self::glass_toggle_row(ui, self.liquid_glass) {
                                pending_glass = Some(!self.liquid_glass);
                            }
                            ui.add_space(2.0);
                            let detected = i18n::resolve(LanguageSetting::Auto);
                            if let Some(choice) =
                                Self::language_row(ui, self.language_setting, detected)
                            {
                                pending_language = Some(choice);
                            }
                            ui.add_space(2.0);
                            if Self::newyear_toggle_row(ui, self.newyear_widget) {
                                pending_newyear = Some(!self.newyear_widget);
                            }
                        });
                    ui.add_space(12.0);

                    // Программы.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Программы"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(8.0);
                            if ui
                                .checkbox(
                                    &mut self.include_system,
                                    egui::RichText::new(i18n::tr(
                                        "Показывать в списке установленные компоненты Windows и служебные приложения.",
                                    ))
                                    .size(11.5),
                                )
                                .changed()
                            {
                                self.save_settings();
                                self.apps_list.clear();
                                self.status = i18n::tr("Настройки сохранены.").to_string();
                            }
                        });
                    ui.add_space(12.0);

                    // Чеки очистки.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Чеки очистки"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(8.0);
                            match &self.latest_receipt {
                                Some((path, receipt)) => {
                                    ui.colored_label(
                                        primary_text(),
                                        egui::RichText::new(crate::trf!(
                                            "Последний чек: {} — в Корзину {} файлов ({})",
                                            extras::format_unix_local(receipt.timestamp_unix),
                                            receipt.files_deleted,
                                            cleaner::format_bytes(receipt.bytes_deleted)
                                        ))
                                        .size(12.0)
                                        .strong(),
                                    );
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(path.display().to_string())
                                                .size(10.5)
                                                .color(muted()),
                                        )
                                        .wrap(),
                                    );
                                }
                                None => {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(i18n::tr(
                                                "Чеков пока нет — они появятся после первой реальной очистки.",
                                            ))
                                            .size(11.5)
                                            .color(muted()),
                                        )
                                        .wrap(),
                                    );
                                }
                            }
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(i18n::tr("📂 Открыть папку чеков")).clicked() {
                                    let dir = extras::receipts_dir();
                                    let _ = fs::create_dir_all(&dir);
                                    let _ = Command::new("explorer").arg(&dir).spawn();
                                }
                                if ui.button(i18n::tr("🔄 Обновить")).clicked() {
                                    self.latest_receipt = extras::load_latest_receipt();
                                    self.status = i18n::tr("Список чеков обновлён.").to_string();
                                }
                            });
                        });
                    ui.add_space(12.0);

                    // Пользовательские папки для очистки.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Пользовательские папки для очистки"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Папки, содержимое которых можно отправить в Корзину в расширенной вкладке «Очистка». Сами корневые папки не удаляются, системные каталоги запрещены.",
                                    ))
                                    .size(11.0)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                            ui.add_space(8.0);
                            let mut add_custom = false;
                            ui.horizontal_wrapped(|ui| {
                                let busy = self.custom_busy;
                                let resp = ui.add_enabled(
                                    !busy,
                                    egui::TextEdit::singleline(&mut self.custom_folder_input)
                                        .desired_width(420.0)
                                        .hint_text(i18n::tr("C:\\Users\\Имя\\Downloads\\Archive")),
                                );
                                if resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    add_custom = true;
                                }
                                if ui
                                    .add_enabled(
                                        !busy && !self.custom_folder_input.trim().is_empty(),
                                        egui::Button::new(i18n::tr("➕ Добавить")),
                                    )
                                    .clicked()
                                {
                                    add_custom = true;
                                }
                            });
                            if add_custom {
                                self.add_custom_folder();
                            }
                            ui.add_space(4.0);
                            if self.custom_folders.is_empty() {
                                ui.colored_label(
                                    muted(),
                                    egui::RichText::new(i18n::tr("Пользовательские папки пока не добавлены."))
                                        .size(11.0),
                                );
                            } else {
                                let mut remove_idx: Option<usize> = None;
                                egui::ScrollArea::vertical()
                                    .id_salt("settings_custom_folders_scroll")
                                    .max_height(120.0)
                                    .show(ui, |ui| {
                                        for (idx, folder) in self.custom_folders.iter().enumerate() {
                                            ui.horizontal(|ui| {
                                                ui.monospace(folder);
                                                if ui
                                                    .add_enabled(
                                                        !self.custom_busy,
                                                        egui::Button::new(i18n::tr("Убрать")).small(),
                                                    )
                                                    .clicked()
                                                {
                                                    remove_idx = Some(idx);
                                                }
                                            });
                                        }
                                    });
                                if let Some(idx) = remove_idx {
                                    let removed = self.custom_folders.remove(idx);
                                    self.save_settings();
                                    self.status = crate::trf!("Папка убрана из списка: {}", removed);
                                }
                            }
                        });
                    ui.add_space(12.0);

                    // Исключения из очистки.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Исключения: папки, которые не трогать"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Содержимое этих папок (и вложенных папок) пропускается как при обычной очистке по правилам, так и при очистке пользовательских папок.",
                                    ))
                                    .size(11.0)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                            ui.add_space(8.0);
                            let mut add_excl = false;
                            ui.horizontal_wrapped(|ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.exclusion_input)
                                        .desired_width(420.0)
                                        .hint_text(i18n::tr("C:\\Users\\Имя\\Documents\\Важное")),
                                );
                                if resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    add_excl = true;
                                }
                                if ui
                                    .add_enabled(
                                        !self.exclusion_input.trim().is_empty(),
                                        egui::Button::new(i18n::tr("➕ Добавить")),
                                    )
                                    .clicked()
                                {
                                    add_excl = true;
                                }
                            });
                            if add_excl {
                                self.add_exclusion_folder();
                            }
                            ui.add_space(4.0);
                            if self.excluded_folders.is_empty() {
                                ui.colored_label(
                                    muted(),
                                    egui::RichText::new(i18n::tr("Исключений пока нет."))
                                        .size(11.0),
                                );
                            } else {
                                let mut remove_idx: Option<usize> = None;
                                egui::ScrollArea::vertical()
                                    .id_salt("settings_excluded_folders_scroll")
                                    .max_height(120.0)
                                    .show(ui, |ui| {
                                        for (idx, folder) in self.excluded_folders.iter().enumerate() {
                                            ui.horizontal(|ui| {
                                                ui.monospace(folder);
                                                if ui
                                                    .add_enabled(
                                                        !self.custom_busy,
                                                        egui::Button::new(i18n::tr("Убрать")).small(),
                                                    )
                                                    .clicked()
                                                {
                                                    remove_idx = Some(idx);
                                                }
                                            });
                                        }
                                    });
                                if let Some(idx) = remove_idx {
                                    let removed = self.excluded_folders.remove(idx);
                                    self.save_settings();
                                    self.status = crate::trf!(
                                        "Папка убрана из исключений: {}",
                                        removed
                                    );
                                }
                            }
                        });
                    ui.add_space(12.0);

                    // PATH пользователя.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Переменная PATH пользователя"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Scrub проверит HKCU\\Environment\\Path: пустые записи, дубликаты и папки, которых нет на диске. Перед очисткой делается .reg-бэкап ветки HKCU\\Environment; системный PATH не изменяется.",
                                    ))
                                    .size(11.0)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                            ui.add_space(8.0);
                            let mut path_refresh = false;
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(i18n::tr("🔍 Проверить PATH")).clicked() {
                                    path_refresh = true;
                                }
                                if let Some(audit) = &self.path_audit {
                                    let bad = audit.problem_count();
                                    if ui
                                        .add_enabled(
                                            bad > 0,
                                            egui::Button::new(crate::trf!(
                                                "🧹 Очистить PATH ({bad})"
                                            )),
                                        )
                                        .clicked()
                                    {
                                        self.pending_confirm =
                                            Some(ConfirmAction::PathCleanup { bad_count: bad });
                                    }
                                }
                            });
                            if path_refresh {
                                self.refresh_path_audit();
                            }
                            if let Some(audit) = &self.path_audit {
                                ui.add_space(8.0);
                                ui.colored_label(
                                    primary_text(),
                                    egui::RichText::new(crate::trf!(
                                        "Записей: {} • проблемных: {} (нет папки: {}, дубликатов: {}, пустых: {})",
                                        audit.entries.len(),
                                        audit.problem_count(),
                                        audit.missing_count(),
                                        audit.duplicate_count(),
                                        audit.empty_count()
                                    ))
                                    .size(12.0)
                                    .strong(),
                                );
                                if audit.entries.is_empty() {
                                    ui.add_space(4.0);
                                    ui.colored_label(
                                        muted(),
                                        egui::RichText::new(i18n::tr(
                                            "Пользовательский PATH пуст или не задан.",
                                        ))
                                        .size(11.0),
                                    );
                                } else {
                                    ui.add_space(6.0);
                                    egui::ScrollArea::vertical()
                                        .id_salt("path_audit_scroll")
                                        .max_height(160.0)
                                        .show(ui, |ui| {
                                            for e in &audit.entries {
                                                let (kind_text, kind_color) = match e.kind {
                                                    extras::PathEntryKind::Valid => {
                                                        (i18n::tr("ок"), green())
                                                    }
                                                    extras::PathEntryKind::Missing => {
                                                        (i18n::tr("нет папки"), red())
                                                    }
                                                    extras::PathEntryKind::Duplicate => {
                                                        (i18n::tr("дубликат"), amber())
                                                    }
                                                    extras::PathEntryKind::Empty => {
                                                        (i18n::tr("пусто"), muted())
                                                    }
                                                };
                                                ui.horizontal(|ui| {
                                                    ui.colored_label(
                                                        kind_color,
                                                        egui::RichText::new(kind_text).strong(),
                                                    );
                                                    if e.raw.is_empty() {
                                                        ui.colored_label(muted(), "—");
                                                    } else {
                                                        let resp = ui.monospace(&e.raw);
                                                        if !e.expanded.is_empty()
                                                            && e.expanded != e.raw
                                                        {
                                                            resp.on_hover_text(&e.expanded);
                                                        }
                                                    }
                                                });
                                            }
                                        });
                                }
                            }
                        });
                    ui.add_space(12.0);

                    // Точка восстановления Windows.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Точка восстановления Windows"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Перед серьёзной очисткой или правкой реестра можно создать точку восстановления системы (Checkpoint-Computer). Это ничего не удаляет и не меняет в программах.",
                                    ))
                                    .size(11.0)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                            if !self.is_admin {
                                ui.add_space(4.0);
                                ui.colored_label(
                                    amber(),
                                    egui::RichText::new(i18n::tr(
                                        "⚠️ Scrub запущен без прав администратора — Windows может отклонить создание точки восстановления.",
                                    ))
                                    .size(11.0),
                                );
                            }
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                let busy = self.restore_rx.is_some();
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(
                                            egui::RichText::new(i18n::tr(
                                                "🛡 Создать точку восстановления",
                                            ))
                                            .color(egui::Color32::WHITE),
                                        )
                                        .fill(teal_fill())
                                        .corner_radius(6.0),
                                    )
                                    .clicked()
                                {
                                    self.pending_confirm = Some(ConfirmAction::RestorePoint);
                                }
                                if busy {
                                    ui.spinner();
                                    ui.colored_label(
                                        muted(),
                                        i18n::tr("Создаю точку восстановления..."),
                                    );
                                }
                            });
                        });
                    ui.add_space(12.0);

                    // Перезапуск с правами администратора (только если запущено без прав).
                    if !self.is_admin {
                        egui::Frame::new()
                            .fill(bg_card())
                            .corner_radius(14.0)
                            .inner_margin(16)
                            .stroke(egui::Stroke::new(1.0_f32, amber()))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.set_width(ui.available_width());
                                ui.colored_label(
                                    accent(),
                                    egui::RichText::new(i18n::tr("Права администратора"))
                                        .size(10.0)
                                        .strong(),
                                );
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(i18n::tr(
                                            "Scrub запущен без прав администратора. Часть операций Windows (очистка системных папок, .reg-бэкапы, твики, точки восстановления) может быть недоступна. Перезапусти Scrub с повышением прав через запрос UAC.",
                                        ))
                                        .size(11.0)
                                        .color(muted()),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(8.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(i18n::tr(
                                                "🛡 Перезапустить от имени администратора",
                                            ))
                                            .color(egui::Color32::WHITE),
                                        )
                                        .fill(accent_fill())
                                        .corner_radius(6.0),
                                    )
                                    .clicked()
                                {
                                    relaunch_requested = true;
                                }
                            });
                        ui.add_space(12.0);
                    }

                    // Сброс интерфейса.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Обслуживание интерфейса"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.colored_label(
                                muted(),
                                egui::RichText::new(i18n::tr("История очисток и пользовательские папки не изменяются."))
                                    .size(10.5),
                            );
                            ui.add_space(8.0);
                            if ui.button(i18n::tr("Сбросить настройки интерфейса")).clicked() {
                                self.reset_interface_settings(&ctx);
                            }
                        });
                    ui.add_space(12.0);
                    // Резервная копия настроек.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(accent(), egui::RichText::new(i18n::tr("Резервная копия настроек")).size(10.0).strong());
                            ui.add_space(6.0);
                            ui.colored_label(muted(), egui::RichText::new(i18n::tr("Сохранит текущие настройки отдельным локальным файлом.")).size(10.5));
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(i18n::tr("Создать резервную копию")).clicked() {
                                    self.backup_settings();
                                }
                                if ui.button(i18n::tr("Открыть папку копий")).clicked() {
                                    self.open_settings_backups();
                                }
                            });
                        });
                    ui.add_space(12.0);
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(accent(), egui::RichText::new(i18n::tr("Оптимизация питания")).size(10.0).strong());
                            ui.add_space(6.0);
                            ui.colored_label(muted(), egui::RichText::new(i18n::tr("Проверка выполняется только для чтения и ничего не меняет.")).size(10.5));
                            ui.add_space(8.0);
                            if ui.button(i18n::tr("Проверить активный план питания")).clicked() {
                                self.check_power_plan();
                            }
                        });
                    ui.add_space(12.0);
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(accent(), egui::RichText::new(i18n::tr("Целостность Windows")).size(10.0).strong());
                            ui.add_space(6.0);
                            ui.colored_label(muted(), egui::RichText::new(i18n::tr("DISM проверит хранилище компонентов в режиме только чтения.")).size(10.5));
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(i18n::tr("Проверить целостность Windows")).clicked() {
                                    self.check_windows_health();
                                }
                                if ui.button(i18n::tr("Проверить системные файлы")).clicked() {
                                    self.verify_system_files();
                                }
                            });
                        });
                    ui.add_space(12.0);                    // О программе.
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(14.0)
                        .inner_margin(16)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(ui.available_width());
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("О программе"))
                                    .size(10.0)
                                    .strong(),
                            );
                            ui.add_space(8.0);
                            ui.colored_label(
                                primary_text(),
                                egui::RichText::new(format!(
                                    "Scrub v{}  •  Windows 11",
                                    env!("CARGO_PKG_VERSION")
                                ))
                                .size(13.0)
                                .strong(),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Scrub бережно очищает Windows: удаление только в Корзину и только после подтверждения.",
                                    ))
                                    .size(11.0)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(i18n::tr(
                                        "Настройки сохраняются в settings.json рядом с историей очисток.",
                                    ))
                                    .size(10.5)
                                    .color(muted()),
                                )
                                .wrap(),
                            );
                        });
                });
            });

        if let Some(enabled) = pending_glass {
            self.switch_glass(&ctx, enabled);
        }
        if let Some(theme) = pending_theme {
            self.switch_theme(&ctx, theme);
        }
        if let Some(setting) = pending_language {
            self.switch_language(&ctx, setting);
        }
        if let Some(enabled) = pending_newyear {
            self.switch_newyear_widget(&ctx, enabled);
        }
        if relaunch_requested {
            match borrowed::relaunch_elevated() {
                Ok(()) => {
                    self.status =
                        i18n::tr("Scrub перезапускается с правами администратора...").to_string();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(err) => self.status = err,
            }
        }
    }

    fn ui_apps_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading(i18n::tr("Установленные программы"));
        ui.add_space(4.0);
        ui.colored_label(
            muted(),
            i18n::tr("🔒 Системные и важные приложения (Windows/Microsoft, runtime, драйверы, антивирусы) защищены от удаления."),
        );
        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("🔄 Обновить список"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(accent_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.apps_list = apps::list_installed_apps(self.include_system);
                self.status = crate::trf!("Найдено программ: {}", self.apps_list.len());
            }
            ui.label(i18n::tr("Поиск:"));
            ui.text_edit_singleline(&mut self.apps_search);
            if ui
                .add_enabled(
                    !self.apps_list.is_empty(),
                    egui::Button::new(i18n::tr("💾 Экспорт CSV")).corner_radius(6.0),
                )
                .clicked()
            {
                match apps::export_apps_csv(&self.apps_list, Path::new("apps.csv")) {
                    Ok(n) => self.status = crate::trf!("Экспортировано программ в apps.csv: {n}"),
                    Err(e) => self.status = crate::trf!("Ошибка экспорта CSV: {e}"),
                }
            }
            if ui
                .add_enabled(
                    !self.apps_list.is_empty(),
                    egui::Button::new(i18n::tr("💾 Экспорт JSON")).corner_radius(6.0),
                )
                .clicked()
            {
                match apps::export_apps_json(&self.apps_list, Path::new("apps.json")) {
                    Ok(n) => self.status = crate::trf!("Экспортировано программ в apps.json: {n}"),
                    Err(e) => self.status = crate::trf!("Ошибка экспорта JSON: {e}"),
                }
            }
        });

        ui.add_space(4.0);
        let kind_choices = [
            "all",
            "msi",
            "inno",
            "nsis",
            "installshield",
            "squirrel",
            "store",
            "steam",
            "other",
        ];
        let kind_selected_text = if self.apps_filter_kind == "all" {
            i18n::tr("Все типы установщиков").to_string()
        } else {
            apps::installer_kind_label(&self.apps_filter_kind)
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n::tr("Тип установщика:"));
            egui::ComboBox::from_id_salt("apps_filter_kind_combo")
                .selected_text(kind_selected_text)
                .width(180.0)
                .show_ui(ui, |ui| {
                    for kind in kind_choices {
                        let label = if kind == "all" {
                            i18n::tr("Все типы установщиков").to_string()
                        } else {
                            apps::installer_kind_label(kind)
                        };
                        ui.selectable_value(&mut self.apps_filter_kind, kind.to_string(), label);
                    }
                });
            ui.separator();
            ui.label(i18n::tr("Архитектура:"));
            let arch_selected_text = if self.apps_filter_arch == "all" {
                i18n::tr("Все архитектуры").to_string()
            } else {
                apps::architecture_label(&self.apps_filter_arch)
            };
            egui::ComboBox::from_id_salt("apps_filter_arch_combo")
                .selected_text(arch_selected_text)
                .width(150.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.apps_filter_arch,
                        "all".to_string(),
                        i18n::tr("Все архитектуры"),
                    );
                    for arch in ["x64", "x86", "unknown"] {
                        ui.selectable_value(
                            &mut self.apps_filter_arch,
                            arch.to_string(),
                            apps::architecture_label(arch),
                        );
                    }
                });
            ui.separator();
            ui.checkbox(&mut self.apps_only_orphaned, i18n::tr("Только «брошенные»"))
                .on_hover_text(i18n::tr(
                    "Показать записи, у которых не найдена папка установки или деинсталлятор",
                ));
        });

        if let Some(name) = &self.uninstalling_name {
            ui.add_space(4.0);
            ui.colored_label(amber(), crate::trf!("⏳ Выполняется удаление «{name}»..."));
        }

        ui.separator();

        if self.apps_list.is_empty() {
            ui.label(i18n::tr(
                "Нажми «Обновить список», чтобы загрузить программы из реестра Windows.",
            ));
            return;
        }

        let total_apps = self.apps_list.len();
        let protected_count = self
            .apps_list
            .iter()
            .filter(|a| apps::protection_reason(a).is_some())
            .count();
        let orphaned_count = self
            .apps_list
            .iter()
            .filter(|a| !a.orphan_reason.is_empty())
            .count();

        let query = self.apps_search.trim().to_lowercase();
        let filtered_count = self
            .apps_list
            .iter()
            .filter(|app| {
                let query_ok = query.is_empty()
                    || app.display_name.to_lowercase().contains(&query)
                    || app.publisher.to_lowercase().contains(&query);
                let kind_ok =
                    self.apps_filter_kind == "all" || app.installer_kind == self.apps_filter_kind;
                let arch_ok =
                    self.apps_filter_arch == "all" || app.architecture == self.apps_filter_arch;
                let orphan_ok = !self.apps_only_orphaned || !app.orphan_reason.is_empty();
                query_ok && kind_ok && arch_ok && orphan_ok
            })
            .count();

        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                muted(),
                crate::trf!(
                    "Всего программ: {} • показано: {} • защищено: {} • «брошенных»: {}",
                    total_apps,
                    filtered_count,
                    protected_count,
                    orphaned_count
                ),
            );
            if orphaned_count > 0 {
                ui.colored_label(
                    amber(),
                    i18n::tr("⚠️ «Брошенные» записи можно удалить вручную — сначала проверь, что программа действительно не нужна."),
                );
            }
        });
        ui.add_space(4.0);

        let busy = self.uninstalling_name.is_some();
        let mut jump_to_leftovers: Option<(String, String)> = None;
        let mut pending_action: Option<ConfirmAction> = None;
        let mut copied_uninstall: Option<String> = None;
        let mut open_details: Option<InstalledApp> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            if filtered_count == 0 {
                ui.add_space(8.0);
                ui.colored_label(
                    muted(),
                    i18n::tr("По текущим фильтрам программы не найдены."),
                );
                return;
            }
            egui::Grid::new("apps_table_grid")
                .striped(true)
                .min_col_width(55.0)
                .show(ui, |ui| {
                    ui.strong(i18n::tr("Программа"));
                    ui.strong(i18n::tr("Версия"));
                    ui.strong(i18n::tr("Издатель"));
                    ui.strong(i18n::tr("Размер"));
                    ui.strong(i18n::tr("Установлена"));
                    ui.strong(i18n::tr("Тип"));
                    ui.strong(i18n::tr("Арх."));
                    ui.strong(i18n::tr("Действия"));
                    ui.end_row();

                    for app in &self.apps_list {
                        let key = borrowed::app_key(app);
                        let query_ok = query.is_empty()
                            || app.display_name.to_lowercase().contains(&query)
                            || app.publisher.to_lowercase().contains(&query);
                        let kind_ok = self.apps_filter_kind == "all"
                            || app.installer_kind == self.apps_filter_kind;
                        let arch_ok = self.apps_filter_arch == "all"
                            || app.architecture == self.apps_filter_arch;
                        let orphan_ok =
                            !self.apps_only_orphaned || !app.orphan_reason.is_empty();
                        if !(query_ok && kind_ok && arch_ok && orphan_ok) {
                            continue;
                        }
                        let protection = apps::protection_reason(app);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(&app.display_name);
                            if protection.is_some() {
                                ui.colored_label(amber(), i18n::tr("🔒 важное"));
                            }
                            if !app.orphan_reason.is_empty() {
                                let reason = apps::orphan_reason_label(&app.orphan_reason);
                                ui.colored_label(
                                    red(),
                                    crate::trf!("⚠️ брошено: {reason}"),
                                );
                            }
                            if app.has_startup {
                                ui.colored_label(green(), i18n::tr("🚀 автозапуск"))
                                    .on_hover_text(i18n::tr(
                                        "В реестре автозагрузки или папке «Автозагрузка» есть запись, похожая на эту программу",
                                    ));
                            }
                            let rating = self.app_ratings.get(&key).copied().unwrap_or(0);
                            if (1..=5).contains(&rating) {
                                let stars = "★".repeat(rating as usize);
                                ui.colored_label(
                                    amber(),
                                    format!("{stars} {rating}/5"),
                                )
                                .on_hover_text(i18n::tr(
                                    "Личная оценка программы (хранится локально)",
                                ));
                            }
                            if let Some(note) = self
                                .app_notes
                                .get(&key)
                                .filter(|n| !n.trim().is_empty())
                            {
                                ui.colored_label(accent(), "📝")
                                    .on_hover_text(note.as_str());
                            }
                        });
                        ui.colored_label(muted(), &app.display_version);
                        ui.colored_label(muted(), &app.publisher);
                        if app.estimated_size_kb > 0 {
                            ui.colored_label(
                                primary_text(),
                                cleaner::format_bytes(app.estimated_size_kb.saturating_mul(1024)),
                            );
                        } else {
                            ui.colored_label(muted(), "—");
                        }
                        if app.install_date.is_empty() {
                            ui.colored_label(muted(), "—");
                        } else {
                            ui.colored_label(muted(), &app.install_date);
                        }
                        ui.colored_label(muted(), apps::installer_kind_label(&app.installer_kind));
                        ui.colored_label(muted(), apps::architecture_label(&app.architecture));
                        ui.horizontal(|ui| {
                            let can_uninstall = !busy
                                && !app.uninstall_string.is_empty()
                                && protection.is_none();
                            let delete_hover = match &protection {
                                Some(reason) => Some(crate::trf!("🔒 Защищено: {reason}")),
                                None if app.uninstall_string.is_empty() => {
                                    Some(i18n::tr("Нет команды удаления (UninstallString)").to_string())
                                }
                                None => None,
                            };

                            let mut del_btn = ui.add_enabled(
                                can_uninstall,
                                egui::Button::new(i18n::tr("Удалить")).small(),
                            );
                            if let Some(hover) = &delete_hover {
                                del_btn = del_btn.on_disabled_hover_text(hover.as_str());
                            }
                            if del_btn.clicked() {
                                pending_action = Some(ConfirmAction::Uninstall {
                                    app: app.clone(),
                                    with_leftovers: false,
                                    quiet: false,
                                });
                            }

                            let mut del_all_btn = ui.add_enabled(
                                can_uninstall,
                                egui::Button::new(
                                    egui::RichText::new(i18n::tr("Удалить с остатками")).color(red()),
                                )
                                .small(),
                            );
                            if let Some(hover) = &delete_hover {
                                del_all_btn = del_all_btn.on_disabled_hover_text(hover.as_str());
                            }
                            if del_all_btn.clicked() {
                                pending_action = Some(ConfirmAction::Uninstall {
                                    app: app.clone(),
                                    with_leftovers: true,
                                    quiet: false,
                                });
                            }

                            if !app.quiet_uninstall_string.trim().is_empty() {
                                let mut quiet_btn = ui.add_enabled(
                                    !busy && protection.is_none(),
                                    egui::Button::new(i18n::tr("Тихая")).small(),
                                );
                                match &protection {
                                    Some(reason) => {
                                        quiet_btn = quiet_btn.on_disabled_hover_text(
                                            crate::trf!("🔒 Защищено: {reason}"),
                                        );
                                    }
                                    None => {
                                        quiet_btn = quiet_btn.on_hover_text(crate::trf!(
                                            "Тихая деинсталляция командой QuietUninstallString:\n{}",
                                            app.quiet_uninstall_string
                                        ));
                                    }
                                }
                                if quiet_btn.clicked() {
                                    pending_action = Some(ConfirmAction::Uninstall {
                                        app: app.clone(),
                                        with_leftovers: false,
                                        quiet: true,
                                    });
                                }
                            }

                            if !app.orphan_reason.is_empty()
                                && protection.is_none()
                                && apps::is_uninstall_registry_key(&app.registry_key)
                            {
                                let mut remove_btn = ui.add_enabled(
                                    !busy,
                                    egui::Button::new(
                                        egui::RichText::new(i18n::tr("Убрать запись"))
                                            .color(red()),
                                    )
                                    .small(),
                                );
                                if busy {
                                    remove_btn = remove_btn.on_disabled_hover_text(
                                        i18n::tr("Дождись завершения текущей операции"),
                                    );
                                } else {
                                    remove_btn = remove_btn.on_hover_text(i18n::tr(
                                        "Удалить только ветку реестра брошенной программы (с .reg-бэкапом); файлы не трогаются",
                                    ));
                                }
                                if remove_btn.clicked() {
                                    pending_action =
                                        Some(ConfirmAction::RemoveOrphanEntry {
                                            app: app.clone(),
                                        });
                                }
                            }

                            if ui
                                .add_enabled(
                                    !self.leftovers_busy,
                                    egui::Button::new(i18n::tr("Хвосты")).small(),
                                )
                                .clicked()
                            {
                                jump_to_leftovers =
                                    Some((app.display_name.clone(), app.publisher.clone()));
                            }
                            if !app.install_location.is_empty()
                                && ui.small_button(i18n::tr("Папка")).clicked()
                            {
                                let _ = Command::new("explorer").arg(&app.install_location).spawn();
                            }
                            let copy_btn = ui
                                .add_enabled(
                                    !app.uninstall_string.is_empty(),
                                    egui::Button::new(i18n::tr("📋 Команда")).small(),
                                )
                                .on_hover_text(i18n::tr(
                                    "Скопировать команду удаления (UninstallString) в буфер обмена",
                                ));
                            if copy_btn.clicked() {
                                ui.ctx().copy_text(app.uninstall_string.clone());
                                copied_uninstall = Some(app.display_name.clone());
                            }
                            if ui
                                .small_button(i18n::tr("Свойства"))
                                .on_hover_text(i18n::tr(
                                    "Подробные свойства: заметка, оценка, ключи реестра, файл деинсталлятора и проверка подписи",
                                ))
                                .clicked()
                            {
                                open_details = Some(app.clone());
                            }
                        });
                        ui.end_row();
                    }
                });
        });

        if let Some(app) = open_details {
            self.open_app_details(app);
        }
        if let Some(name) = copied_uninstall {
            self.status = crate::trf!("Команда удаления «{}» скопирована в буфер обмена.", name);
        }
        if let Some(action) = pending_action {
            self.pending_confirm = Some(action);
        }

        if let Some((name, pub_name)) = jump_to_leftovers {
            self.leftover_name = name;
            self.leftover_publisher = pub_name;
            self.tab = Tab::Leftovers;
            self.start_leftover_scan();
        }
    }

    /// Открывает окно свойств программы, подгружая заметку, оценку, реестр и файл.
    fn open_app_details(&mut self, app: InstalledApp) {
        let key = borrowed::app_key(&app);
        let note = self.app_notes.get(&key).cloned().unwrap_or_default();
        let rating = self.app_ratings.get(&key).copied().unwrap_or(0);
        let registry_values = borrowed::registry_values(&app.registry_key);
        let file_path = borrowed::uninstaller_exe_path(&app);
        let file_details = file_path.as_deref().map(borrowed::file_details);
        self.app_details = Some(AppDetailsState {
            app,
            key,
            tab: AppDetailsTab::Overview,
            note,
            rating,
            registry_values,
            file_path,
            file_details,
            signature: None,
            signature_busy: false,
        });
    }

    /// Сохраняет заметку к программе в `app_notes.json`.
    fn store_app_note(&mut self, key: &str, note: &str) {
        let cleaned = note.trim();
        if cleaned.is_empty() {
            self.app_notes.remove(key);
        } else {
            self.app_notes.insert(key.to_string(), cleaned.to_string());
        }
        if let Err(err) = borrowed::save_app_notes(&self.app_notes) {
            self.status = crate::trf!("Не удалось сохранить заметку: {err}");
        }
    }

    /// Сохраняет личную оценку программы (0 — сбросить) в `app_ratings.json`.
    fn set_app_rating(&mut self, key: &str, rating: u8) {
        if rating == 0 || rating > 5 {
            self.app_ratings.remove(key);
        } else {
            self.app_ratings.insert(key.to_string(), rating);
        }
        if let Err(err) = borrowed::save_app_ratings(&self.app_ratings) {
            self.status = crate::trf!("Не удалось сохранить оценку: {err}");
        }
    }

    /// Модальное окно свойств программы: обзор, реестр, файл и подпись.
    fn ui_app_details_modal(&mut self, ctx: &egui::Context) {
        let Some(mut details) = self.app_details.take() else {
            return;
        };
        let screen = ctx.screen_rect();

        let overlay_clicked = egui::Area::new(egui::Id::new("app_details_overlay"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(170));
                response.clicked()
            })
            .inner;

        let mut close = false;
        let mut toggle_tab: Option<AppDetailsTab> = None;
        let mut save_note = false;
        let mut set_rating: Option<u8> = None;
        let mut signature_request: Option<(String, PathBuf)> = None;

        egui::Window::new(i18n::tr("Свойства программы"))
            .id(egui::Id::new("app_details_window"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .title_bar(false)
            .movable(false)
            .default_width(660.0)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(bg_card())
                    .stroke(egui::Stroke::new(1.0_f32, border()))
                    .corner_radius(12.0)
                    .inner_margin(18.0)
                    .shadow(soft_shadow()),
            )
            .show(ctx, |ui| {
                ui.set_max_width(660.0);
                ui.horizontal(|ui| {
                    ui.colored_label(
                        accent(),
                        egui::RichText::new(&details.app.display_name)
                            .size(20.0)
                            .strong(),
                    );
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui
                                .add(
                                    egui::Button::new(i18n::tr("✖ Закрыть"))
                                        .corner_radius(6.0),
                                )
                                .clicked()
                            {
                                close = true;
                            }
                        },
                    );
                });
                let mut subtitle = details.app.display_version.clone();
                if !details.app.publisher.is_empty() {
                    if !subtitle.is_empty() {
                        subtitle.push_str(" • ");
                    }
                    subtitle.push_str(&details.app.publisher);
                }
                if !subtitle.is_empty() {
                    ui.colored_label(muted(), subtitle);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (AppDetailsTab::Overview, i18n::tr("Обзор")),
                        (AppDetailsTab::Registry, i18n::tr("Реестр")),
                        (AppDetailsTab::FileSignature, i18n::tr("Файл и подпись")),
                    ] {
                        if ui.selectable_label(details.tab == tab, label).clicked() {
                            toggle_tab = Some(tab);
                        }
                    }
                });
                ui.separator();

                egui::ScrollArea::vertical()
                    .id_salt("app_details_scroll")
                    .max_height(440.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match details.tab {
                        AppDetailsTab::Overview => {
                            let overview_row =
                                |ui: &mut egui::Ui, label: &str, value: &str| {
                                    ui.colored_label(muted(), label);
                                    if value.trim().is_empty() {
                                        ui.colored_label(muted(), "—");
                                    } else {
                                        ui.add(egui::Label::new(value).wrap());
                                    }
                                    ui.end_row();
                                };
                            egui::Grid::new("app_details_overview_grid")
                                .num_columns(2)
                                .spacing([14.0, 5.0])
                                .show(ui, |ui| {
                                    overview_row(
                                        ui,
                                        &i18n::tr("Версия"),
                                        &details.app.display_version,
                                    );
                                    overview_row(
                                        ui,
                                        &i18n::tr("Издатель"),
                                        &details.app.publisher,
                                    );
                                    overview_row(
                                        ui,
                                        &i18n::tr("Тип установщика"),
                                        &apps::installer_kind_label(&details.app.installer_kind),
                                    );
                                    overview_row(
                                        ui,
                                        &i18n::tr("Архитектура"),
                                        &apps::architecture_label(&details.app.architecture),
                                    );
                                    ui.colored_label(muted(), i18n::tr("Папка установки"));
                                    if details.app.install_location.trim().is_empty() {
                                        ui.colored_label(muted(), "—");
                                    } else {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    &details.app.install_location,
                                                )
                                                .monospace()
                                                .size(11.5),
                                            )
                                            .wrap(),
                                        );
                                    }
                                    ui.end_row();
                                    ui.colored_label(muted(), i18n::tr("Размер (оценка)"));
                                    if details.app.estimated_size_kb > 0 {
                                        ui.label(cleaner::format_bytes(
                                            details.app.estimated_size_kb.saturating_mul(1024),
                                        ));
                                    } else {
                                        ui.colored_label(muted(), "—");
                                    }
                                    ui.end_row();
                                    overview_row(
                                        ui,
                                        &i18n::tr("Дата установки"),
                                        &details.app.install_date,
                                    );
                                    let startup_text = if details.app.has_startup {
                                        i18n::tr("Да — есть запись в автозагрузке")
                                    } else {
                                        i18n::tr("Нет")
                                    };
                                    overview_row(
                                        ui,
                                        &i18n::tr("Автозапуск"),
                                        &startup_text,
                                    );
                                    ui.colored_label(muted(), i18n::tr("Защита от удаления"));
                                    if let Some(reason) = apps::protection_reason(&details.app) {
                                        ui.colored_label(amber(), format!("🔒 {reason}"));
                                    } else {
                                        ui.colored_label(muted(), i18n::tr("Не защищено"));
                                    }
                                    ui.end_row();
                                    ui.colored_label(muted(), i18n::tr("Брошенная запись"));
                                    if details.app.orphan_reason.is_empty() {
                                        ui.colored_label(muted(), i18n::tr("Нет"));
                                    } else {
                                        ui.colored_label(
                                            red(),
                                            apps::orphan_reason_label(&details.app.orphan_reason),
                                        );
                                    }
                                    ui.end_row();
                                    ui.colored_label(muted(), i18n::tr("Команда удаления"));
                                    if details.app.uninstall_string.trim().is_empty() {
                                        ui.colored_label(muted(), "—");
                                    } else {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    &details.app.uninstall_string,
                                                )
                                                .monospace()
                                                .size(11.5),
                                            )
                                            .wrap(),
                                        );
                                    }
                                    ui.end_row();
                                    ui.colored_label(muted(), i18n::tr("Тихая команда"));
                                    if details.app.quiet_uninstall_string.trim().is_empty() {
                                        ui.colored_label(muted(), "—");
                                    } else {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    &details.app.quiet_uninstall_string,
                                                )
                                                .monospace()
                                                .size(11.5),
                                            )
                                            .wrap(),
                                        );
                                    }
                                    ui.end_row();
                                    ui.colored_label(muted(), i18n::tr("Ключ реестра"));
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&details.app.registry_key)
                                                .monospace()
                                                .size(11.0),
                                        )
                                        .wrap(),
                                    );
                                    ui.end_row();
                                });

                            ui.add_space(10.0);
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Личная заметка")).strong(),
                            );
                            ui.add_space(2.0);
                            ui.add(
                                egui::TextEdit::multiline(&mut details.note)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(3)
                                    .hint_text(i18n::tr(
                                        "Например: не удалять — нужен для работы; или можно снести после переноса проектов",
                                    )),
                            );
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(i18n::tr("💾 Сохранить заметку")).clicked() {
                                    save_note = true;
                                }
                                ui.colored_label(
                                    muted(),
                                    i18n::tr("Хранится локально в app_notes.json"),
                                );
                            });
                            ui.add_space(10.0);
                            ui.colored_label(
                                accent(),
                                egui::RichText::new(i18n::tr("Оценка")).strong(),
                            );
                            ui.horizontal_wrapped(|ui| {
                                for star in 1..=5u8 {
                                    let selected = details.rating >= star;
                                    let label = if selected { "★" } else { "☆" };
                                    let btn = ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(label)
                                                .size(20.0)
                                                .color(if selected { amber() } else { muted() }),
                                        )
                                        .frame(false),
                                    );
                                    if btn
                                        .on_hover_text(crate::trf!(
                                            "Поставить оценку {star} из 5"
                                        ))
                                        .clicked()
                                    {
                                        set_rating = Some(star);
                                    }
                                }
                                if details.rating > 0
                                    && ui
                                        .button(i18n::tr("Сбросить"))
                                        .on_hover_text(i18n::tr("Убрать оценку"))
                                        .clicked()
                                {
                                    set_rating = Some(0);
                                }
                                if details.rating > 0 {
                                    ui.colored_label(
                                        muted(),
                                        crate::trf!(
                                            "{}/5 • хранится локально в app_ratings.json",
                                            details.rating
                                        ),
                                    );
                                } else {
                                    ui.colored_label(
                                        muted(),
                                        i18n::tr(
                                            "Без оценки • хранится локально в app_ratings.json",
                                        ),
                                    );
                                }
                            });
                        }
                        AppDetailsTab::Registry => {
                            ui.add_space(6.0);
                            if details.registry_values.is_empty() {
                                ui.colored_label(
                                    muted(),
                                    i18n::tr("Ветка реестра пуста или недоступна для чтения."),
                                );
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&details.app.registry_key)
                                            .monospace()
                                            .size(11.0)
                                            .color(muted()),
                                    )
                                    .wrap(),
                                );
                            } else {
                                ui.colored_label(
                                    muted(),
                                    crate::trf!("Ветка: {}", details.app.registry_key),
                                );
                                ui.add_space(4.0);
                                egui::Grid::new("app_details_registry_grid")
                                    .striped(true)
                                    .num_columns(2)
                                    .spacing([12.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.strong(i18n::tr("Параметр"));
                                        ui.strong(i18n::tr("Значение"));
                                        ui.end_row();
                                        for (name, value) in &details.registry_values {
                                            let name_text = if name.is_empty() {
                                                i18n::tr("(По умолчанию)")
                                            } else {
                                                name.clone()
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(name_text)
                                                        .monospace()
                                                        .size(11.5),
                                                )
                                                .wrap(),
                                            );
                                            let single_line = value.replace(['\r', '\n'], " ");
                                            let preview: String =
                                                single_line.chars().take(220).collect();
                                            let resp = ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&preview)
                                                        .monospace()
                                                        .size(11.0),
                                                )
                                                .wrap(),
                                            );
                                            if single_line.chars().count() > 220 {
                                                resp.on_hover_text(value.as_str());
                                            }
                                            ui.end_row();
                                        }
                                    });
                            }
                        }
                        AppDetailsTab::FileSignature => {
                            ui.add_space(6.0);
                            match &details.file_path {
                                Some(path) => {
                                    ui.colored_label(
                                        muted(),
                                        i18n::tr("Исполняемый файл деинсталлятора:"),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(
                                                path.display().to_string(),
                                            )
                                            .monospace()
                                            .size(11.5),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(4.0);
                                    match &details.file_details {
                                        Some(fd) if fd.exists => {
                                            ui.colored_label(
                                                green(),
                                                crate::trf!(
                                                    "Файл существует • размер: {}",
                                                    cleaner::format_bytes(fd.size_bytes)
                                                ),
                                            );
                                            if fd.modified_unix > 0 {
                                                ui.colored_label(
                                                    muted(),
                                                    crate::trf!(
                                                        "Изменён: {}",
                                                        extras::format_unix_local(
                                                            fd.modified_unix
                                                        )
                                                    ),
                                                );
                                            }
                                        }
                                        _ => {
                                            ui.colored_label(
                                                amber(),
                                                i18n::tr(
                                                    "Файл не найден на диске (путь из команды удаления).",
                                                ),
                                            );
                                        }
                                    }
                                    ui.add_space(10.0);
                                    ui.horizontal(|ui| {
                                        let btn = ui
                                            .add_enabled(
                                                !details.signature_busy,
                                                egui::Button::new(i18n::tr(
                                                    "🔏 Проверить подпись",
                                                )),
                                            )
                                            .on_hover_text(i18n::tr(
                                                "PowerShell Get-AuthenticodeSignature: проверка Authenticode только для чтения, без сети",
                                            ));
                                        if btn.clicked() {
                                            signature_request = Some((
                                                details.key.clone(),
                                                path.clone(),
                                            ));
                                        }
                                        if details.signature_busy {
                                            ui.spinner();
                                            ui.colored_label(
                                                muted(),
                                                i18n::tr("Проверяю подпись..."),
                                            );
                                        }
                                    });
                                    if let Some(sig) = &details.signature {
                                        ui.add_space(6.0);
                                        let label = borrowed::signature_status_label(&sig.status);
                                        let color = match sig.status.as_str() {
                                            "Valid" => green(),
                                            "NotSigned" | "FileNotFound" | "Unavailable" => {
                                                muted()
                                            }
                                            _ => red(),
                                        };
                                        ui.colored_label(
                                            color,
                                            egui::RichText::new(label).strong(),
                                        );
                                        if !sig.signer.is_empty() {
                                            ui.add(
                                                egui::Label::new(crate::trf!(
                                                    "Подписант: {}",
                                                    sig.signer
                                                ))
                                                .wrap(),
                                            );
                                        }
                                        if !sig.thumbprint.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(crate::trf!(
                                                        "Отпечаток сертификата: {}",
                                                        sig.thumbprint
                                                    ))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(muted()),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if !sig.error.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&sig.error)
                                                        .color(red())
                                                        .size(11.0),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    } else if !details.signature_busy {
                                        ui.add_space(6.0);
                                        ui.colored_label(
                                            muted(),
                                            i18n::tr(
                                                "Подпись ещё не проверялась. Кнопка запускает проверку Authenticode только для чтения.",
                                            ),
                                        );
                                    }
                                }
                                None => {
                                    ui.colored_label(
                                        muted(),
                                        i18n::tr(
                                            "Не удалось определить исполняемый файл деинсталлятора: команда использует msiexec, системную утилиту или файл отсутствует.",
                                        ),
                                    );
                                    if !details.app.uninstall_string.trim().is_empty() {
                                        ui.add_space(6.0);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    &details.app.uninstall_string,
                                                )
                                                .monospace()
                                                .size(11.0),
                                            )
                                            .wrap(),
                                        );
                                    }
                                }
                            }
                        }
                    });
            });

        if let Some(tab) = toggle_tab {
            details.tab = tab;
        }
        if save_note {
            let note = details.note.clone();
            self.store_app_note(&details.key, &note);
            if details.note.trim().is_empty() {
                self.status = crate::trf!("Заметка к «{}» очищена.", details.app.display_name);
            } else {
                self.status = crate::trf!("Заметка к «{}» сохранена.", details.app.display_name);
            }
        }
        if let Some(rating) = set_rating {
            let key = details.key.clone();
            self.set_app_rating(&key, rating);
            details.rating = if (1..=5).contains(&rating) { rating } else { 0 };
            self.status = if details.rating == 0 {
                crate::trf!("Оценка «{}» сброшена.", details.app.display_name)
            } else {
                crate::trf!("Оценка «{}»: {rating} из 5.", details.app.display_name)
            };
        }
        if let Some((key, path)) = signature_request {
            details.signature_busy = true;
            details.signature = None;
            self.spawn_signature_check(key, path);
        }

        if close || overlay_clicked || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            let existing = self
                .app_notes
                .get(&details.key)
                .cloned()
                .unwrap_or_default();
            if existing != details.note.trim() {
                let note = details.note.clone();
                self.store_app_note(&details.key, &note);
            }
        } else {
            self.app_details = Some(details);
        }
    }

    fn ui_leftovers_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading(i18n::tr("Поиск остатков (диск и реестр)"));
        ui.add_space(4.0);
        ui.colored_label(
            muted(),
            i18n::tr("🔎 Введи название программы — или нажми «Найти все остатки» (можно просто оставить поля пустыми): Scrub проверит AppData, ProgramData и реестр и покажет папки/ветки, не привязанные к установленным программам. Системные и защищённые пути исключаются."),
        );
        ui.colored_label(
            muted(),
            i18n::tr("🔒 Удаление HIGH-остатков возможно только после подтверждения. Папки отправляются в Корзину, ветки реестра — после .reg-бэкапа. MEDIUM и LOW не удаляются автоматически."),
        );
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label(i18n::tr("Название:"));
            ui.text_edit_singleline(&mut self.leftover_name);
            ui.label(i18n::tr("Издатель:"));
            ui.text_edit_singleline(&mut self.leftover_publisher);
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(i18n::tr("Порог:"));
            ui.selectable_value(
                &mut self.leftover_min_conf,
                ConfidenceLevel::Low,
                i18n::tr("Все"),
            );
            ui.selectable_value(
                &mut self.leftover_min_conf,
                ConfidenceLevel::Medium,
                "Medium+",
            );
            ui.selectable_value(
                &mut self.leftover_min_conf,
                ConfidenceLevel::High,
                i18n::tr("Только High"),
            );
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.leftovers_busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("🔍 Найти остатки (dry-run)"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(accent_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.start_leftover_scan();
            }

            if ui
                .add_enabled(
                    !self.leftovers_busy,
                    egui::Button::new(i18n::tr("🌐 Найти все остатки (без названия)"))
                        .corner_radius(6.0),
                )
                .on_hover_text(
                    i18n::tr("Проверить AppData/ProgramData и реестр на папки и ветки, не привязанные к установленным программам"),
                )
                .clicked()
            {
                self.start_leftover_scan_all();
            }

            let high_count = self
                .leftover_items
                .iter()
                .filter(|i| i.confidence == ConfidenceLevel::High)
                .count();
            if ui
                .add_enabled(
                    high_count > 0 && !self.leftovers_busy,
                    egui::Button::new(crate::trf!("🗑 Удалить HIGH ({high_count}) с бэкапом"))
                        .corner_radius(6.0),
                )
                .clicked()
            {
                self.pending_confirm = Some(ConfirmAction::LeftoversHigh { count: high_count });
            }

            if ui.button(i18n::tr("📂 Папка backups")).clicked() {
                let dir = leftovers::backups_dir();
                let _ = Command::new("explorer").arg(dir).spawn();
            }
        });

        if self.leftovers_busy {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.colored_label(
                    muted(),
                    i18n::tr("Ищу/удаляю остатки в фоне — окно можно не ждать..."),
                );
            });
        }

        ui.separator();

        let backups = leftovers::list_backups();
        let mut restore_path: Option<PathBuf> = None;
        let mut prune_old: Option<usize> = None;
        egui::CollapsingHeader::new(crate::trf!(
            "💾 Бэкапы реестра (.reg): {}",
            backups.len()
        ))
        .show(ui, |ui| {
            if backups.is_empty() {
                ui.colored_label(
                    muted(),
                    i18n::tr("Бэкапов пока нет — они создаются автоматически перед изменением реестра."),
                );
            } else {
                if backups.len() > 20
                    && ui
                        .add_enabled(
                            !self.leftovers_busy,
                            egui::Button::new(crate::trf!(
                                "🧹 Оставить 20 самых свежих (удалить {})",
                                backups.len() - 20
                            ))
                            .small(),
                        )
                        .clicked()
                {
                    prune_old = Some(backups.len() - 20);
                }
                egui::ScrollArea::vertical()
                    .id_salt("backups_list_scroll")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for path in backups.iter().take(60) {
                            ui.horizontal(|ui| {
                                let name = path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                                ui.monospace(name);
                                if ui
                                    .add_enabled(
                                        !self.leftovers_busy,
                                        egui::Button::new(i18n::tr("Восстановить")).small(),
                                    )
                                    .clicked()
                                {
                                    restore_path = Some(path.clone());
                                }
                            });
                        }
                    });
            }
        });

        if let Some(remove_count) = prune_old {
            self.pending_confirm = Some(ConfirmAction::PruneBackups { remove_count });
        }

        if let Some(path) = restore_path {
            match leftovers::restore_registry_backup(&path) {
                Ok(msg) => {
                    self.leftover_log.push(format!("OK: {msg}"));
                    self.status = msg;
                }
                Err(err) => {
                    self.leftover_log.push(format!("ERR: {err}"));
                    self.status = err;
                }
            }
        }

        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.leftover_items.is_empty() {
                ui.label(i18n::tr("Нажми «🌐 Найти все остатки» (поля можно оставить пустыми) или введи название программы (например, 7-Zip) и нажми «Найти остатки»."));
            } else {
                for item in &self.leftover_items {
                    let kind = match item.kind {
                        LeftoverKind::Directory => i18n::tr("ПАПКА"),
                        LeftoverKind::RegistryKey => i18n::tr("РЕЕСТР"),
                    };
                    let color = match item.confidence {
                        ConfidenceLevel::High => green(),
                        ConfidenceLevel::Medium => amber(),
                        ConfidenceLevel::Low => red(),
                    };
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(6.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    color,
                                    format!("[{}]", item.confidence.label().trim()),
                                );
                                ui.colored_label(muted(), format!("[{kind}]"));
                                ui.monospace(&item.path);
                            });
                            ui.colored_label(muted(), egui::RichText::new(&item.reason).small());
                        });
                    ui.add_space(4.0);
                }
            }

            if !self.leftover_log.is_empty() {
                ui.separator();
                ui.strong(i18n::tr("Журнал операций:"));
                for line in &self.leftover_log {
                    ui.monospace(line);
                }
            }
        });
    }

    /// Инструменты анализа диска (идеи из czkawka): дубликаты, большие/пустые файлы, пустые папки.
    fn ui_tools_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading(i18n::tr("Инструменты анализа диска"));
        ui.colored_label(
            muted(),
            i18n::tr("Идеи из czkawka (Rust) и других утилит: дубликаты, большие и пустые файлы, пустые папки, старые загрузки, битые ярлыки и размеры папок. Всё найденное перемещается только в Корзину и только после подтверждения; размеры папок — только просмотр."),
        );
        ui.add_space(8.0);

        let busy = self.tools_busy;
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n::tr("Режим:"));
            let modes = [
                (ToolMode::Duplicates, i18n::tr("🧬 Дубликаты")),
                (ToolMode::BigFiles, i18n::tr("🐘 Большие файлы")),
                (ToolMode::EmptyFiles, i18n::tr("🫙 Пустые файлы")),
                (ToolMode::EmptyFolders, i18n::tr("📁 Пустые папки")),
                (ToolMode::OldDownloads, i18n::tr("🕰 Старые загрузки")),
                (ToolMode::BrokenShortcuts, i18n::tr("🔗 Битые ярлыки")),
                (ToolMode::FolderSizes, i18n::tr("📊 Размеры папок")),
            ];
            for (mode, label) in modes {
                if ui
                    .add_enabled(
                        !busy,
                        egui::SelectableLabel::new(self.tools_mode == mode, label),
                    )
                    .clicked()
                    && self.tools_mode != mode
                {
                    self.tools_mode = mode;
                    self.tools_result = None;
                    self.tools_selected.clear();
                    self.tools_log.clear();
                    self.tools_progress.clear();
                    self.status = crate::trf!(
                        "Режим: {}. Выбери папку и нажми «Сканировать».",
                        mode.label()
                    );
                }
            }
        });
        ui.add_space(6.0);

        if self.tools_mode == ToolMode::BrokenShortcuts {
            ui.colored_label(
                muted(),
                i18n::tr("Папка не нужна: проверяются ярлыки (.lnk) на рабочем столе (пользователя, OneDrive и общем) и в меню «Пуск». Ссылки на отсутствующие файлы и папки попадают в список."),
            );
        } else {
            ui.horizontal(|ui| {
                ui.label(i18n::tr("Папка:"));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.tools_folder).desired_width(520.0),
                );
                if ui
                    .add_enabled(!busy, egui::Button::new(i18n::tr("🏠 Загрузки")))
                    .clicked()
                {
                    let d = tools::default_folder();
                    if d.is_empty() {
                        self.status = i18n::tr(
                            "Не удалось определить папку «Загрузки» — впиши путь вручную.",
                        )
                        .to_string();
                    } else {
                        self.tools_folder = d;
                    }
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| match self.tools_mode {
            ToolMode::Duplicates => {
                ui.label(i18n::tr("Мин. размер файла, МБ:"));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.tools_dup_min_mb).desired_width(70.0),
                );
                ui.colored_label(
                    muted(),
                    i18n::tr("файлы меньше порога не сравниваются; 0 — сравнивать все непустые"),
                );
            }
            ToolMode::BigFiles => {
                ui.label(i18n::tr("Мин. размер файла, МБ:"));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.tools_big_min_mb).desired_width(70.0),
                );
                ui.colored_label(muted(), i18n::tr("показываются топ-200 самых тяжёлых файлов"));
            }
            ToolMode::EmptyFiles => {
                ui.colored_label(
                    muted(),
                    i18n::tr("Ищутся файлы размером 0 байт (системные каталоги не сканируются)."),
                );
            }
            ToolMode::EmptyFolders => {
                ui.colored_label(
                    muted(),
                    i18n::tr("Ищутся папки без файлов, включая папки только с пустыми подпапками; корень сканирования не удаляется."),
                );
            }
            ToolMode::OldDownloads => {
                ui.label(i18n::tr("Старше, дней:"));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.tools_old_days).desired_width(60.0),
                );
                ui.colored_label(
                    muted(),
                    i18n::tr("файлы, не изменявшиеся дольше указанного срока; показываются самые тяжёлые из найденных"),
                );
            }
            ToolMode::BrokenShortcuts => {
                ui.colored_label(
                    muted(),
                    i18n::tr("Ищутся ярлыки, ведущие на несуществующие файлы или папки (включая отключённые диски и флешки)."),
                );
            }
            ToolMode::FolderSizes => {
                ui.colored_label(
                    muted(),
                    i18n::tr("Показываются папки верхнего уровня внутри выбранной папки и их размер. Только просмотр — удаление в этом режиме недоступно."),
                );
            }
        });
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("🔍 Сканировать")).color(egui::Color32::WHITE),
                    )
                    .fill(accent_fill())
                    .corner_radius(6.0)
                    .min_size(egui::vec2(150.0, 34.0)),
                )
                .clicked()
            {
                self.start_tools_scan();
            }
            if busy {
                let can_cancel = !self.tools_cancel.load(Ordering::Relaxed);
                if ui
                    .add_enabled(
                        can_cancel,
                        egui::Button::new(i18n::tr("⏹ Остановить")).corner_radius(6.0),
                    )
                    .clicked()
                {
                    self.tools_cancel.store(true, Ordering::SeqCst);
                    self.status = i18n::tr("Останавливаю после текущего файла...").to_string();
                }
                ui.spinner();
                let text = if self.tools_progress.is_empty() {
                    i18n::tr("Работаю...")
                } else {
                    self.tools_progress.clone()
                };
                ui.colored_label(muted(), text);
            }
        });

        ui.separator();

        // Считаем выбранное до отрисовки списков, чтобы кнопка «В Корзину» была актуальной.
        let (selected_count, selected_bytes) = self.tools_selection_stats();
        let mut delete_requested = false;
        let mut clear_selection = false;
        let mut select_dupes = false;
        let mut select_all_listed = false;
        let mut toggled: Vec<PathBuf> = Vec::new();

        let result_ref = self.tools_result.as_ref();
        let selected_ref = &mut self.tools_selected;
        let log_ref = &self.tools_log;

        egui::ScrollArea::vertical()
            .id_salt("tools_results_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if result_ref.is_some_and(|r| !r.mode.allows_delete()) {
                    ui.colored_label(
                        amber(),
                        i18n::tr("👁 Режим «Размеры папок» — только просмотр: удаление и выбор файлов недоступны."),
                    );
                } else {
                    ui.horizontal_wrapped(|ui| {
                        match result_ref.map(|r| r.mode) {
                            Some(ToolMode::Duplicates) => {
                                if ui
                                    .add_enabled(
                                        !busy,
                                        egui::Button::new(
                                            i18n::tr("✅ Выбрать дубликаты (оставить самый старый в группе)"),
                                        ),
                                    )
                                    .clicked()
                                {
                                    select_dupes = true;
                                }
                            }
                            Some(ToolMode::EmptyFiles)
                            | Some(ToolMode::EmptyFolders)
                            | Some(ToolMode::OldDownloads)
                            | Some(ToolMode::BrokenShortcuts)
                                if ui
                                    .add_enabled(!busy, egui::Button::new(i18n::tr("✅ Выбрать все из списка")))
                                    .clicked()
                                => {
                                    select_all_listed = true;
                                }
                            _ => {}
                        }
                        if ui
                            .add_enabled(!busy && selected_count > 0, egui::Button::new(i18n::tr("Снять выбор")))
                            .clicked()
                        {
                            clear_selection = true;
                        }
                        ui.add_enabled_ui(!busy && selected_count > 0, |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(crate::trf!(
                                            "🗑 Переместить в Корзину: {selected_count} ({})",
                                            cleaner::format_bytes(selected_bytes)
                                        ))
                                        .color(egui::Color32::WHITE),
                                    )
                                    .fill(red_fill())
                                    .corner_radius(6.0),
                                )
                                .clicked()
                            {
                                delete_requested = true;
                            }
                        });
                    });
                }

                let Some(res) = result_ref else {
                    ui.add_space(10.0);
                    ui.colored_label(
                        muted(),
                        i18n::tr("Выбери папку и нажми «Сканировать». Найденное можно отметить и отправить в Корзину."),
                    );
                    return;
                };

                ui.add_space(6.0);
                let summary = match res.mode {
                    ToolMode::Duplicates => {
                        if res.groups.is_empty() {
                            i18n::tr("Дубликатов не найдено.").to_string()
                        } else {
                            crate::trf!(
                                "Найдено групп: {} • лишних копий: {} • можно освободить: {} • просмотрено файлов: {}",
                                res.groups.len(),
                                res.duplicate_extra_count(),
                                cleaner::format_bytes(res.total_bytes),
                                res.scanned_files
                            )
                        }
                    }
                    ToolMode::BigFiles => crate::trf!(
                        "Файлов не меньше порога: {} ({}); в списке: {} • просмотрено файлов: {}",
                        res.total_found,
                        cleaner::format_bytes(res.total_bytes),
                        res.items.len(),
                        res.scanned_files
                    ),
                    ToolMode::EmptyFiles => crate::trf!(
                        "Пустых файлов: {}; в списке: {} • просмотрено файлов: {}",
                        res.total_found,
                        res.items.len(),
                        res.scanned_files
                    ),
                    ToolMode::EmptyFolders => crate::trf!(
                        "Пустых папок: {}; в списке: {} • просмотрено папок: {}",
                        res.total_found,
                        res.items.len(),
                        res.scanned_dirs
                    ),
                    ToolMode::OldDownloads => crate::trf!(
                        "Старых файлов: {} ({}); в списке: {} • просмотрено файлов: {}",
                        res.total_found,
                        cleaner::format_bytes(res.total_bytes),
                        res.items.len(),
                        res.scanned_files
                    ),
                    ToolMode::BrokenShortcuts => crate::trf!(
                        "Битых ярлыков: {} • проверено ярлыков: {}",
                        res.items.len(),
                        res.scanned_files
                    ),
                    ToolMode::FolderSizes => crate::trf!(
                        "Папок: {} • суммарный размер: {} • просмотрено файлов: {}",
                        res.items.len(),
                        cleaner::format_bytes(res.total_bytes),
                        res.scanned_files
                    ),
                };
                ui.strong(summary);
                if res.cancelled {
                    ui.colored_label(
                        amber(),
                        i18n::tr("⏹ Сканирование остановлено досрочно — показаны частичные результаты."),
                    );
                }
                if res.errors > 0 {
                    ui.colored_label(
                        muted(),
                        crate::trf!(
                            "Пропущено из-за ошибок доступа/чтения: {}",
                            res.errors
                        ),
                    );
                }
                ui.colored_label(muted(), crate::trf!("Папка: {}", res.folder));
                ui.add_space(8.0);

                match res.mode {
                    ToolMode::Duplicates => {
                        if res.groups.is_empty() {
                            ui.colored_label(muted(), i18n::tr("В этой папке дубликатов не найдено."));
                        } else {
                            let shown_groups = 200usize;
                            if res.groups.len() > shown_groups {
                                ui.colored_label(
                                    muted(),
                                    crate::trf!(
                                        "Показаны первые {shown_groups} групп из {}; авто-выбор учитывает все группы.",
                                        res.groups.len()
                                    ),
                                );
                            }
                            for group in res.groups.iter().take(shown_groups) {
                                egui::Frame::new()
                                    .fill(bg_card())
                                    .corner_radius(8.0)
                                    .inner_margin(10.0)
                                    .show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.colored_label(
                                                amber(),
                                                egui::RichText::new(cleaner::format_bytes(
                                                    group.size,
                                                ))
                                                .strong(),
                                            );
                                            ui.colored_label(
                                                muted(),
                                                crate::trf!("• копий: {}", group.files.len()),
                                            );
                                            ui.colored_label(
                                                muted(),
                                                format!(
                                                    "• SHA-256: {}…",
                                                    &group.hash[..group.hash.len().min(16)]
                                                ),
                                            );
                                        });
                                        ui.add_space(4.0);
                                        for path in &group.files {
                                            let mut checked = selected_ref.contains(path);
                                            ui.horizontal(|ui| {
                                                if ui.checkbox(&mut checked, "").changed() {
                                                    toggled.push(path.clone());
                                                }
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(
                                                            path.to_string_lossy(),
                                                        )
                                                        .monospace(),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                        }
                                    });
                                ui.add_space(6.0);
                            }
                        }
                    }
                    ToolMode::BigFiles => {
                        if res.items.is_empty() {
                            ui.colored_label(muted(), i18n::tr("Файлов не меньше порога не найдено."));
                        } else {
                            egui::Grid::new("tools_big_grid")
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong("");
                                    ui.strong(i18n::tr("Размер"));
                                    ui.strong(i18n::tr("Файл"));
                                    ui.end_row();
                                    for it in &res.items {
                                        let mut checked = selected_ref.contains(&it.path);
                                        if ui.checkbox(&mut checked, "").changed() {
                                            toggled.push(it.path.clone());
                                        }
                                        ui.colored_label(amber(), cleaner::format_bytes(it.size));
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(it.path.to_string_lossy())
                                                    .monospace(),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    ToolMode::EmptyFiles => {
                        if res.items.is_empty() {
                            ui.colored_label(muted(), i18n::tr("Пустых файлов не найдено."));
                        } else {
                            egui::Grid::new("tools_empty_files_grid")
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong("");
                                    ui.strong(i18n::tr("Файл (0 байт)"));
                                    ui.end_row();
                                    for it in &res.items {
                                        let mut checked = selected_ref.contains(&it.path);
                                        if ui.checkbox(&mut checked, "").changed() {
                                            toggled.push(it.path.clone());
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(it.path.to_string_lossy())
                                                    .monospace(),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    ToolMode::EmptyFolders => {
                        if res.items.is_empty() {
                            ui.colored_label(muted(), i18n::tr("Пустых папок не найдено."));
                        } else {
                            egui::Grid::new("tools_empty_dirs_grid")
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong("");
                                    ui.strong(i18n::tr("Папка"));
                                    ui.end_row();
                                    for it in &res.items {
                                        let mut checked = selected_ref.contains(&it.path);
                                        if ui.checkbox(&mut checked, "").changed() {
                                            toggled.push(it.path.clone());
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(it.path.to_string_lossy())
                                                    .monospace(),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    ToolMode::OldDownloads => {
                        if res.items.is_empty() {
                            ui.colored_label(muted(), i18n::tr("Старых файлов не найдено."));
                        } else {
                            egui::Grid::new("tools_old_files_grid")
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong("");
                                    ui.strong(i18n::tr("Размер"));
                                    ui.strong(i18n::tr("Изменён"));
                                    ui.strong(i18n::tr("Файл"));
                                    ui.end_row();
                                    for it in &res.items {
                                        let mut checked = selected_ref.contains(&it.path);
                                        if ui.checkbox(&mut checked, "").changed() {
                                            toggled.push(it.path.clone());
                                        }
                                        ui.colored_label(amber(), cleaner::format_bytes(it.size));
                                        ui.colored_label(muted(), &it.note);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(it.path.to_string_lossy())
                                                    .monospace(),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    ToolMode::BrokenShortcuts => {
                        if res.items.is_empty() {
                            ui.colored_label(muted(), i18n::tr("Битых ярлыков не найдено."));
                        } else {
                            egui::Grid::new("tools_broken_shortcuts_grid")
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong("");
                                    ui.strong(i18n::tr("Причина"));
                                    ui.strong(i18n::tr("Ярлык"));
                                    ui.end_row();
                                    for it in &res.items {
                                        let mut checked = selected_ref.contains(&it.path);
                                        if ui.checkbox(&mut checked, "").changed() {
                                            toggled.push(it.path.clone());
                                        }
                                        ui.colored_label(amber(), &it.note);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(it.path.to_string_lossy())
                                                    .monospace(),
                                            )
                                            .wrap(),
                                        );
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                    ToolMode::FolderSizes => {
                        if res.items.is_empty() {
                            ui.colored_label(
                                muted(),
                                i18n::tr("Вложенных папок для подсчёта не найдено."),
                            );
                        } else {
                            egui::Grid::new("tools_folder_sizes_grid")
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.strong(i18n::tr("Папка"));
                                    ui.strong(i18n::tr("Размер"));
                                    ui.strong(i18n::tr("Содержимое"));
                                    ui.end_row();
                                    for it in &res.items {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(it.path.to_string_lossy())
                                                    .monospace(),
                                            )
                                            .wrap(),
                                        );
                                        ui.colored_label(amber(), cleaner::format_bytes(it.size));
                                        ui.colored_label(muted(), &it.note);
                                        ui.end_row();
                                    }
                                });
                        }
                    }
                }

                if !log_ref.is_empty() {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.strong(i18n::tr("Журнал:"));
                    for line in log_ref.iter().rev().take(15) {
                        ui.monospace(line);
                    }
                }
            });

        // Применяем изменения выбора после закрытия заимствований.
        for path in toggled {
            if !self.tools_selected.remove(&path) {
                self.tools_selected.insert(path);
            }
        }
        if clear_selection {
            self.tools_selected.clear();
        }
        if select_dupes {
            self.tools_select_duplicates_keep_one();
        }
        if select_all_listed {
            self.tools_select_all_listed();
        }
        if delete_requested && selected_count > 0 && !self.tools_busy {
            self.pending_confirm = Some(ConfirmAction::ToolsDelete {
                count: selected_count,
                bytes: selected_bytes,
            });
        }
    }

    /// Твики Windows (идеи из winutil и MakuTweaker): реестр + .reg-бэкапы.
    fn ui_tweaks_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading(i18n::tr("Твики Windows"));
        ui.colored_label(
            muted(),
            i18n::tr("Настройки из winutil (config/tweaks.json) и полезные мелочи в духе MakuTweaker. Каждое изменение — только после подтверждения и с .reg-бэкапом; всё обратимо."),
        );
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            if ui
                .add(egui::Button::new(i18n::tr("🔄 Обновить состояние")))
                .on_hover_text(i18n::tr(
                    "Перечитать текущие значения реестра и сохранённые снимки",
                ))
                .clicked()
            {
                self.tweaks_state = tweaks::load_state();
                self.status = i18n::tr("Состояние твиков обновлено.").to_string();
            }
            if ui
                .add(egui::Button::new(i18n::tr("🔋 Отчёт о батарее (powercfg)")))
                .clicked()
            {
                match system::battery_report() {
                    Ok((msg, path)) => {
                        self.battery_report_path = Some(path);
                        self.tweaks_log.push(format!("OK: {msg}"));
                        self.status = msg;
                    }
                    Err(err) => {
                        self.tweaks_log.push(format!("ERR: {err}"));
                        self.status = err;
                    }
                }
            }
            if let Some(path) = &self.battery_report_path {
                if ui
                    .add(egui::Button::new(i18n::tr("📂 Открыть отчёт")))
                    .on_hover_text(path.display().to_string())
                    .clicked()
                    && let Err(e) = Command::new("explorer").arg(path).spawn()
                {
                    self.status = crate::trf!("Не удалось открыть отчёт: {e}");
                }
                ui.colored_label(muted(), path.display().to_string());
            }
        });
        ui.colored_label(
            muted(),
            i18n::tr("Изменения Проводника и панели задач подействуют после перезапуска Проводника или выхода из сеанса. Состояние перечитывается из реестра по кнопке «Обновить состояние»."),
        );
        ui.add_space(6.0);

        let cats = tweaks::categories();
        let mut new_cat: Option<String> = None;
        ui.horizontal_wrapped(|ui| {
            for cat in cats {
                let label = if cat == "Все" {
                    i18n::tr("Все")
                } else {
                    i18n::tr(cat)
                };
                if ui
                    .add(egui::SelectableLabel::new(
                        self.tweaks_category == cat,
                        label,
                    ))
                    .clicked()
                {
                    new_cat = Some(cat.to_string());
                }
            }
        });
        if let Some(c) = new_cat {
            self.tweaks_category = c;
        }
        ui.separator();

        let mut pending: Option<(String, bool)> = None;
        let filter = self.tweaks_category.clone();
        let state = &self.tweaks_state;
        let log = &self.tweaks_log;
        egui::ScrollArea::vertical()
            .id_salt("tweaks_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut shown = 0usize;
                for tw in tweaks::all_tweaks() {
                    if filter != "Все" && tw.category != filter {
                        continue;
                    }
                    shown += 1;
                    let status = tweaks::tweak_status(tw, state);
                    let has_snapshot = state.snapshots.contains_key(tw.id);
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(10.0)
                        .inner_margin(12.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(i18n::tr(tw.title));
                                ui.colored_label(muted(), format!("• {}", i18n::tr(tw.category)));
                                ui.colored_label(muted(), crate::trf!("• идея: {}", tw.source));
                                let (stext, scolor) = match status {
                                    TweakStatus::Applied => (i18n::tr("✅ Применено"), green()),
                                    TweakStatus::Default => (i18n::tr("⚪ По умолчанию"), muted()),
                                    TweakStatus::Modified => (i18n::tr("✏️ Изменено вручную"), amber()),
                                };
                                ui.colored_label(scolor, stext);
                            });
                            ui.colored_label(muted(), i18n::tr(tw.description));
                            ui.colored_label(
                                muted(),
                                egui::RichText::new(crate::trf!(
                                    "Реестр: {}",
                                    tweaks::ops_summary(tw)
                                ))
                                .small(),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| match status {
                                TweakStatus::Applied => {
                                    if ui
                                        .add(
                                            egui::Button::new(i18n::tr("↩ Вернуть как было"))
                                                .corner_radius(6.0),
                                        )
                                        .on_hover_text(
                                            i18n::tr("Вернуть значения, которые были до применения твика"),
                                        )
                                        .clicked()
                                    {
                                        pending = Some((tw.id.to_string(), false));
                                    }
                                }
                                _ => {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(i18n::tr("✅ Применить"))
                                                    .color(egui::Color32::WHITE),
                                            )
                                            .fill(accent_fill())
                                            .corner_radius(6.0),
                                        )
                                        .clicked()
                                    {
                                        pending = Some((tw.id.to_string(), true));
                                    }
                                    if has_snapshot || status == TweakStatus::Modified {
                                        let hover = if has_snapshot {
                                            i18n::tr("Вернуть значения, которые были до применения твика")
                                        } else {
                                            i18n::tr("Вернуть значения Windows по умолчанию")
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(i18n::tr("↩ Вернуть как было"))
                                                    .corner_radius(6.0),
                                            )
                                            .on_hover_text(hover)
                                            .clicked()
                                        {
                                            pending = Some((tw.id.to_string(), false));
                                        }
                                    }
                                }
                            });
                        });
                    ui.add_space(8.0);
                }
                if shown == 0 {
                    ui.colored_label(muted(), i18n::tr("В этой категории твиков нет."));
                }
                if !log.is_empty() {
                    ui.separator();
                    ui.strong(i18n::tr("Журнал:"));
                    for line in log.iter().rev().take(15) {
                        ui.monospace(line);
                    }
                }
            });

        if let Some((id, apply)) = pending {
            self.pending_confirm = Some(ConfirmAction::TweakChange {
                tweak_id: id,
                apply,
            });
        }
    }

    fn ui_startup_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading(i18n::tr("Автозагрузка Windows"));
        ui.add_space(4.0);
        ui.colored_label(
            muted(),
            i18n::tr("🔒 Записи Windows, Microsoft, безопасности, обновлений, драйверов и системные задачи планировщика защищены. Источники: реестр Run/RunOnce (HKCU/HKLM, 64 и 32 бит), папки Startup, задачи планировщика с триггером входа в систему и расширения браузеров (BHO). Для обычных записей доступны: ⏸ отключить / ▶ включить (с .reg- или XML-бэкапом), ⛔ снять запущенную задачу и 🗑 удалить — каждое действие только после подтверждения."),
        );
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(i18n::tr("🔄 Обновить автозагрузку"))
                            .color(egui::Color32::WHITE),
                    )
                    .fill(accent_fill())
                    .corner_radius(6.0),
                )
                .clicked()
            {
                self.startup_items = startup::list_startup_items();
                self.status = crate::trf!("Элементов в автозагрузке: {}", self.startup_items.len());
            }
            if ui.button(i18n::tr("📂 Папка backups")).clicked() {
                let dir = leftovers::backups_dir();
                let _ = Command::new("explorer").arg(dir).spawn();
            }
            ui.label(i18n::tr("Поиск:"));
            ui.text_edit_singleline(&mut self.startup_search);
        });

        if !self.startup_items.is_empty() {
            let disabled = self.startup_items.iter().filter(|i| i.is_disabled).count();
            let protected = self
                .startup_items
                .iter()
                .filter(|i| startup::protection_reason(i).is_some())
                .count();
            ui.add_space(4.0);
            ui.colored_label(
                muted(),
                crate::trf!(
                    "Всего: {} • снято с автозагрузки: {} • защищено: {}",
                    self.startup_items.len(),
                    disabled,
                    protected
                ),
            );
        }

        ui.separator();

        if self.startup_items.is_empty() {
            ui.label(i18n::tr("Нажми «Обновить автозагрузку», чтобы увидеть программы, запускающиеся вместе с Windows."));
            return;
        }

        let mut pending_remove: Option<StartupItem> = None;
        let mut pending_toggle: Option<(StartupItem, bool)> = None;
        let mut pending_task: Option<(StartupItem, String)> = None;
        let mut local_log: Vec<String> = Vec::new();
        let mut local_status: Option<String> = None;
        let startup_query = self.startup_search.trim().to_lowercase();

        egui::ScrollArea::vertical()
            .id_salt("startup_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in self.startup_items.iter().filter(|item| {
                    startup_query.is_empty()
                        || item.name.to_lowercase().contains(&startup_query)
                        || item.command.to_lowercase().contains(&startup_query)
                        || item.source.to_lowercase().contains(&startup_query)
                }) {
                    let protection = startup::protection_reason(item);
                    egui::Frame::new()
                        .fill(bg_card())
                        .corner_radius(8.0)
                        .stroke(egui::Stroke::new(1.0_f32, border()))
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.strong(&item.name);
                                if item.is_disabled {
                                    ui.colored_label(amber(), i18n::tr("⏸ снята с автозагрузки"));
                                } else {
                                    ui.colored_label(green(), i18n::tr("● включена"));
                                }
                                if let Some(reason) = &protection {
                                    ui.colored_label(red(), crate::trf!("🔒 защищено: {reason}"));
                                }
                                ui.colored_label(muted(), format!("• {}", item.source));
                            });
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&item.command).monospace().color(muted()),
                                )
                                .wrap(),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                let toggle_label = if item.is_disabled {
                                    i18n::tr("▶ Включить")
                                } else {
                                    i18n::tr("⏸ Отключить")
                                };
                                let mut toggle_btn = ui.add_enabled(
                                    protection.is_none(),
                                    egui::Button::new(toggle_label).small().corner_radius(6.0),
                                );
                                if let Some(reason) = &protection {
                                    toggle_btn = toggle_btn
                                        .on_disabled_hover_text(crate::trf!("🔒 Защищено: {reason}"));
                                } else {
                                    toggle_btn = toggle_btn.on_hover_text(
                                        i18n::tr("Снять с автозагрузки или включить обратно (StartupApproved; задачи — через Планировщик задач, BHO — AutorunsDisabled)"),
                                    );
                                }
                                if toggle_btn.clicked() {
                                    pending_toggle = Some((item.clone(), item.is_disabled));
                                }

                                let is_bho = item.kind == StartupKind::BrowserHelper;
                                let mut task_btn = ui.add_enabled(
                                    protection.is_none() && !is_bho,
                                    egui::Button::new(i18n::tr("⛔ Снять задачу")).small().corner_radius(6.0),
                                );
                                if let Some(reason) = &protection {
                                    task_btn = task_btn
                                        .on_disabled_hover_text(crate::trf!("🔒 Защищено: {reason}"));
                                } else if is_bho {
                                    task_btn = task_btn.on_disabled_hover_text(
                                        i18n::tr("BHO — это DLL-расширение браузера, а не отдельный процесс: снять задачу нельзя"),
                                    );
                                } else {
                                    task_btn = task_btn.on_hover_text(
                                        i18n::tr("Завершить запущенный сейчас процесс программы (как «Снять задачу» в Диспетчере задач)"),
                                    );
                                }
                                if task_btn.clicked() {
                                    match startup::resolve_task_image(item) {
                                        Ok(image) => pending_task = Some((item.clone(), image)),
                                        Err(err) => {
                                            local_log.push(format!("ERR: {err}"));
                                            local_status = Some(err);
                                        }
                                    }
                                }

                                let del_color = if protection.is_none() { red() } else { muted() };
                                let mut del_btn = ui.add_enabled(
                                    protection.is_none(),
                                    egui::Button::new(
                                        egui::RichText::new(i18n::tr("🗑 Удалить")).color(del_color),
                                    )
                                    .small()
                                    .corner_radius(6.0),
                                );
                                if let Some(reason) = &protection {
                                    del_btn = del_btn
                                        .on_disabled_hover_text(crate::trf!("🔒 Защищено: {reason}"));
                                }
                                if del_btn.clicked() {
                                    pending_remove = Some(item.clone());
                                }
                            });
                        });
                    ui.add_space(6.0);
                }

                if !self.startup_log.is_empty() {
                    ui.separator();
                    ui.strong(i18n::tr("Журнал:"));
                    for line in self.startup_log.iter().rev().take(15) {
                        ui.monospace(line);
                    }
                }
            });

        if !local_log.is_empty() {
            self.startup_log.extend(local_log);
        }
        if let Some(st) = local_status {
            self.status = st;
        }
        if let Some((item, enabled)) = pending_toggle {
            self.pending_confirm = Some(ConfirmAction::StartupSetEnabled { item, enabled });
        }
        if let Some((item, image)) = pending_task {
            self.pending_confirm = Some(ConfirmAction::StartupEndTask { item, image });
        }
        if let Some(item) = pending_remove {
            self.pending_confirm = Some(ConfirmAction::StartupRemove(item));
        }
    }
}

impl eframe::App for CleanerApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // Нативный эффект Liquid Glass (DWM acrylic backdrop / Win10 accent fallback).
        if self.glass_applied != Some(self.liquid_glass) {
            glass::apply(frame, self.liquid_glass);
            self.glass_applied = Some(self.liquid_glass);
        }
        self.poll_uninstall_events();
        self.poll_clean_events(ctx);
        self.poll_custom_events(ctx);
        self.poll_leftovers_events(ctx);
        self.poll_tools_events(ctx);
        self.poll_extras_events(ctx);
        self.poll_borrowed_events(ctx);
        if self.uninstalling_name.is_some()
            || self.clean_busy
            || self.custom_busy
            || self.leftovers_busy
            || self.tools_busy
            || self.processes_rx.is_some()
            || self.restore_rx.is_some()
            || self.recycle_rx.is_some()
            || !self.borrowed_rx.is_empty()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.tab == Tab::Dashboard && !self.simple_mode {
            if self.borrowed_loaded {
                self.perf_sample = borrowed::perf_sample();
            }
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if self.seasonal_widget || self.newyear_widget {
            // Раз в секунду перечитываем локальные часы: смена даты/поры года,
            // отсчёт до Нового года и ход часов в шапке виджетов всегда актуальны.
            let now_unix = extras::now_unix();
            if self.season_checked_unix != now_unix {
                self.season_checked_unix = now_unix;
                self.season_now = extras::local_now();
            }
            // Виджет закреплён в боковом меню и виден на любой вкладке, поэтому
            // плавную анимацию (~30 кадров/с) обновляем всегда, а не только на «Главной».
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }

        self.ui_sidebar(ctx);

        let margin_x = central_margin_x(ctx.screen_rect().width()).round() as i8;

        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::new()
                    .fill(bg_sidebar())
                    .inner_margin(egui::Margin {
                        left: margin_x,
                        right: margin_x,
                        top: 6,
                        bottom: 6,
                    })
                    .stroke(egui::Stroke::new(1.0_f32, border())),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(green(), egui::RichText::new("✓").size(11.0));
                    ui.colored_label(muted(), egui::RichText::new(&self.status).size(11.0));
                });
            });

        let mut pending_simple: Option<bool> = None;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(bg_panel())
                    .inner_margin(egui::Margin {
                        left: margin_x,
                        right: margin_x,
                        top: 18,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                // Шапка контента: название раздела слева и переключатель режима справа.
                ui.horizontal(|ui| {
                    let tab_title = match self.tab {
                        Tab::Dashboard => i18n::tr("Главная"),
                        Tab::Clean => i18n::tr("Очистка"),
                        Tab::Apps => i18n::tr("Программы"),
                        Tab::Leftovers => i18n::tr("Остатки"),
                        Tab::Startup => i18n::tr("Автозагрузка"),
                        Tab::Tools => i18n::tr("Инструменты"),
                        Tab::Tweaks => i18n::tr("Твики"),
                        Tab::Schedules => i18n::tr("Расписания"),
                        Tab::Settings => i18n::tr("Параметры"),
                    };
                    ui.colored_label(muted(), egui::RichText::new(tab_title).size(10.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(simple) = Self::mode_switch(ui, self.simple_mode, "header") {
                            pending_simple = Some(simple);
                        }
                    });
                });
                ui.add_space(8.0);

                match self.tab {
                    Tab::Dashboard => {
                        if self.simple_mode {
                            ui.add_space(20.0);
                            self.ui_simple_dashboard(ui);
                        } else {
                            self.ui_dashboard(ui);
                        }
                    }
                    Tab::Clean => self.ui_clean_tab(ui),
                    Tab::Apps => self.ui_apps_tab(ui),
                    Tab::Leftovers => self.ui_leftovers_tab(ui),
                    Tab::Startup => self.ui_startup_tab(ui),
                    Tab::Tools => self.ui_tools_tab(ui),
                    Tab::Tweaks => self.ui_tweaks_tab(ui),
                    Tab::Schedules => self.ui_schedules_tab(ui),
                    Tab::Settings => self.ui_settings_tab(ui),
                }
            });

        if let Some(simple) = pending_simple
            && simple != self.simple_mode
        {
            self.simple_mode = simple;
            self.save_settings();
            self.status = if simple {
                i18n::tr("Включён простой режим.")
            } else {
                i18n::tr("Включён обычный режим (все вкладки и настройки).")
            };
            ctx.request_repaint();
        }

        // Сезонная атмосфера по всему окну рисуется под модальными окнами.
        self.paint_ambient_overlay(ctx);

        // Модальное окно свойств программы и подтверждение рисуются поверх всего интерфейса.
        self.ui_app_details_modal(ctx);
        self.ui_confirm_modal(ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.liquid_glass {
            // Прозрачный кадр нужен только для бокового меню: сквозь него видно
            // нативное акриловое размытие окна; остальные панели непрозрачны.
            [0.0, 0.0, 0.0, 0.0]
        } else {
            bg_panel().to_normalized_gamma_f32()
        }
    }
}

/// Подключает системные шрифты Windows 11 (Segoe UI Variable, с откатом на Segoe UI)
/// прямо из `C:\Windows\Fonts` — без сети и сторонних файлов. Встроенные шрифты egui
/// остаются как запасные (кириллица, эмодзи).
fn install_win11_fonts(ctx: &egui::Context) {
    const FONT_FILES: &[(&str, &str)] = &[
        ("segoe_ui_variable", r"C:\Windows\Fonts\SegUIVar.ttf"),
        ("segoe_ui", r"C:\Windows\Fonts\segoeui.ttf"),
        ("segoe_ui_symbol", r"C:\Windows\Fonts\seguisym.ttf"),
    ];
    let mut fonts = egui::FontDefinitions::default();
    let mut loaded = Vec::new();
    for (key, path) in FONT_FILES {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert((*key).to_owned(), egui::FontData::from_owned(bytes).into());
            loaded.push((*key).to_owned());
        }
    }
    if loaded.is_empty() {
        return;
    }
    let proportional = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    for key in loaded.iter().rev() {
        proportional.insert(0, key.clone());
    }
    let monospace = fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default();
    if let Some(key) = loaded.first() {
        monospace.push(key.clone());
    }
    ctx.set_fonts(fonts);
}

/// Тёмная сине-графитовая тема в стиле референса: скруглённые поверхности,
/// тонкие границы, голубой акцент. Режим Liquid Glass не меняет палитру —
/// он делает прозрачным только боковое меню.
fn apply_win11_style(ctx: &egui::Context, liquid_glass: bool) {
    use egui::{FontFamily, FontId, TextStyle};

    set_glass_mode(liquid_glass);

    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(22.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
        (
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        ),
        (
            TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        ),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.menu_margin = egui::Margin::same(6);

    let mut visuals = if light_theme() {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = bg_panel();
    visuals.window_fill = bg_card();
    visuals.faint_bg_color = bg_card();
    visuals.extreme_bg_color = bg_sidebar();
    visuals.code_bg_color = bg_sidebar();
    visuals.window_stroke = egui::Stroke::new(1.0_f32, border());
    visuals.window_corner_radius = egui::CornerRadius::same(12);
    visuals.menu_corner_radius = egui::CornerRadius::same(8);
    visuals.window_shadow = soft_shadow();
    visuals.popup_shadow = soft_shadow();
    visuals.selection.bg_fill = accent_fill();
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, accent());
    visuals.hyperlink_color = accent();
    visuals.text_cursor.stroke = egui::Stroke::new(1.5_f32, accent());

    visuals.widgets.noninteractive.bg_fill = bg_card();
    visuals.widgets.noninteractive.weak_bg_fill = bg_card();
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, border());
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, primary_text());
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = bg_tile();
    visuals.widgets.inactive.weak_bg_fill = bg_tile();
    visuals.widgets.inactive.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(46, 58, 76));
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, primary_text());
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(36, 44, 58);
    visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
    visuals.widgets.hovered.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(70, 94, 130));
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(44, 58, 80);
    visuals.widgets.active.weak_bg_fill = visuals.widgets.active.bg_fill;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, accent());
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.open.bg_fill = bg_tile();
    visuals.widgets.open.weak_bg_fill = visuals.widgets.open.bg_fill;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, border());
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(6);

    style.visuals = visuals;
    ctx.set_style(style);
}

pub fn run_gui() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 700.0])
            .with_min_inner_size([860.0, 540.0])
            .with_title("Scrub")
            // Кадр всегда создаётся с поддержкой прозрачности: в обычном режиме
            // приложение рисует непрозрачный фон, в Liquid Glass — прозрачное меню.
            .with_transparent(true),
        ..Default::default()
    };

    eframe::run_native(
        "Scrub",
        options,
        Box::new(|cc| {
            install_win11_fonts(&cc.egui_ctx);
            let app = CleanerApp::default();
            set_theme(app.theme);
            apply_win11_style(&cc.egui_ctx, app.liquid_glass);
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn season_scene_paints_all_seasons_without_panic() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        for season in [
            season::Season::Neutral,
            season::Season::Spring,
            season::Season::Summer,
            season::Season::Autumn,
        ] {
            // Широкая карточка и компактная сцена в виджете бокового меню (132×88).
            for size in [egui::vec2(520.0, 140.0), egui::vec2(132.0, 88.0)] {
                let output = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        let painter = ui.painter().with_clip_rect(rect);
                        CleanerApp::paint_season_scene(&painter, rect, season, 1.75);
                    });
                });
                assert!(
                    !output.shapes.is_empty(),
                    "no shapes for {season:?} at {size:?}"
                );
            }
        }
    }

    #[test]
    fn ambient_scene_paints_all_seasons_and_phases_without_panic() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1120.0, 700.0),
            )),
            ..Default::default()
        };
        let seasons = [
            season::Season::Neutral,
            season::Season::Spring,
            season::Season::Summer,
            season::Season::Autumn,
        ];
        let phases = [
            None,
            Some(newyear::NewYearPhase::Countdown(9)),
            Some(newyear::NewYearPhase::Eve),
            Some(newyear::NewYearPhase::Holiday),
        ];
        for size in [egui::vec2(1120.0, 700.0), egui::vec2(640.0, 420.0)] {
            for season in seasons {
                for phase in phases {
                    let output = ctx.run(input.clone(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                            let painter = ui.painter().with_clip_rect(rect);
                            CleanerApp::paint_ambient_scene(&painter, rect, season, phase, 1.75);
                        });
                    });
                    assert!(
                        !output.shapes.is_empty(),
                        "no ambient shapes for {season:?} / {phase:?} at {size:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn newyear_scene_paints_all_phases_without_panic() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        for phase in [
            newyear::NewYearPhase::Countdown(9),
            newyear::NewYearPhase::Eve,
            newyear::NewYearPhase::Holiday,
        ] {
            // Широкая карточка и компактная сцена в виджете бокового меню (132×88).
            for size in [egui::vec2(560.0, 168.0), egui::vec2(132.0, 88.0)] {
                let output = ctx.run(input.clone(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        let painter = ui.painter().with_clip_rect(rect);
                        CleanerApp::paint_newyear_scene(&painter, rect, phase, 1.75);
                    });
                });
                assert!(
                    !output.shapes.is_empty(),
                    "no shapes for {phase:?} at {size:?}"
                );
            }
        }
    }
}
