use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

/// Корневая структура файла `rules.json`.
#[derive(Debug, Deserialize)]
pub struct RulesFile {
    pub rules: Vec<CleanRule>,
}

/// Одно правило очистки.
#[derive(Debug, Deserialize)]
pub struct CleanRule {
    pub id: String,
    pub name: String,
    pub category: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub description: String,
}

/// Результат проверки или очистки одного правила (сохраняется в отчёт JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleReport {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub paths_checked: Vec<String>,
    pub files_found: usize,
    pub bytes_found: u64,
    pub files_deleted: usize,
    pub bytes_deleted: u64,
    pub dirs_deleted: usize,
    pub failed_items: usize,
    pub skipped_blacklisted: Vec<String>,
}

/// Общий отчёт о запуске клинера.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanReport {
    pub mode: String,
    pub total_files_found: usize,
    pub total_bytes_found: u64,
    pub total_files_deleted: usize,
    pub total_bytes_deleted: u64,
    pub total_dirs_deleted: usize,
    pub total_failed: usize,
    pub rules: Vec<RuleReport>,
}

/// Жёсткий чёрный список путей, которые НЕЛЬЗЯ чистить ни при каких условиях.
/// Это защита от опечатки в `rules.json` или пустой переменной окружения.
const HARDCODED_BLACKLIST: &[&str] = &[
    r"c:",
    r"c:\windows",
    r"c:\windows\system32",
    r"c:\windows\syswow64",
    r"c:\program files",
    r"c:\program files (x86)",
    r"c:\users",
];

/// Встроенные правила из `rules.json`, зашитые прямо внутрь `.exe`.
/// Благодаря этому программу можно запускать одним файлом без внешних JSON.
const EMBEDDED_RULES_JSON: &str = include_str!("../rules.json");

/// Загружает правила, встроенные внутрь `.exe`.
pub fn load_embedded_rules() -> Result<RulesFile, String> {
    serde_json::from_str(EMBEDDED_RULES_JSON)
        .map_err(|e| crate::trf!("Ошибка во встроенных правилах: {e}"))
}

/// Загружает правила из JSON-файла.
pub fn load_rules(path: &Path) -> Result<RulesFile, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| crate::trf!("Не удалось прочитать файл правил '{}': {e}", path.display()))?;
    let parsed: RulesFile = serde_json::from_str(&text)
        .map_err(|e| crate::trf!("Ошибка в формате JSON '{}': {e}", path.display()))?;
    Ok(parsed)
}

/// Достаёт переменную окружения; на Windows для `HOME` подставляет `USERPROFILE`,
/// а для `PROGRAMFILES_X86` (стиль Kudu) — `ProgramFiles(x86)`.
fn lookup_env(var_name: &str) -> String {
    if let Ok(v) = env::var(var_name) {
        return v;
    }
    if var_name.eq_ignore_ascii_case("HOME")
        && let Ok(v) = env::var("USERPROFILE")
    {
        return v;
    }
    if var_name.eq_ignore_ascii_case("PROGRAMFILES_X86")
        && let Ok(v) = env::var("ProgramFiles(x86)")
    {
        return v;
    }
    String::new()
}

/// Подставляет переменные окружения Windows вида `%LOCALAPPDATA%` и `${LOCALAPPDATA}`.
/// Если переменная не найдена, оставляем строку с пустой подстановкой — проверка ниже
/// всё равно отклонит некорректный или опасный путь.
fn expand_env_vars(raw: &str) -> String {
    let mut result = raw.to_string();

    // Поддержка формата Windows: %VAR%
    while let Some(start) = result.find('%') {
        let rest = &result[start + 1..];
        let Some(end_rel) = rest.find('%') else {
            break;
        };
        let var_name = &rest[..end_rel];
        if var_name.is_empty() {
            break;
        }
        let val = lookup_env(var_name);
        result.replace_range(start..=start + 1 + end_rel, &val);
    }

    // Поддержка формата Kudu: ${VAR}
    while let Some(start) = result.find("${") {
        let rest = &result[start + 2..];
        let Some(end_rel) = rest.find('}') else {
            break;
        };
        let var_name = &rest[..end_rel];
        let val = lookup_env(var_name);
        result.replace_range(start..=start + 2 + end_rel, &val);
    }

    result
}

/// Нормализует путь для сравнения с чёрным списком:
/// приводим к нижнему регистру, меняем `/` на `\` и убираем конечные `\`.
fn normalize_for_check(path: &str) -> String {
    let mut s = path.trim().to_lowercase();
    if s.contains('/') {
        s = s.replace('/', "\\");
    }
    while s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Ключ файла для дедупликации: канонический корень правила + относительный путь,
/// приведённые к нижнему регистру и `\`, без хвостовых разделителей.
fn join_normalized_key(root_key: &str, rel: &Path) -> String {
    let rel_str = rel.to_string_lossy();
    let mut key = String::with_capacity(root_key.len() + 1 + rel_str.len());
    key.push_str(root_key);
    if !rel_str.is_empty() {
        if !key.ends_with('\\') {
            key.push('\\');
        }
        let lowered = rel_str.to_lowercase();
        for ch in lowered.chars() {
            key.push(if ch == '/' { '\\' } else { ch });
        }
    }
    while key.ends_with('\\') {
        key.pop();
    }
    key
}

/// Проверяет, запрещён ли путь к очистке.
/// Возвращает `true`, если путь опасный и его нужно пропустить.
pub fn is_blacklisted(path_str: &str) -> bool {
    let norm = normalize_for_check(path_str);

    // Пустой путь или путь, начинающийся с `\` (часто бывает, если переменная окружения не задана)
    if norm.is_empty() || norm.starts_with('\\') {
        return true;
    }

    // Только локальный абсолютный путь вида `C:\...`: относительные пути и UNC
    // (а также путь с не подставленной переменной окружения) запрещены.
    let bytes = norm.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return true;
    }

    // Любой корень диска вида `c:`, `d:`, `e:`
    if norm.len() == 2 && norm.as_bytes()[1] == b':' {
        return true;
    }

    if HARDCODED_BLACKLIST.iter().any(|blocked| norm == *blocked) {
        return true;
    }

    // Запрещаем голые системные корни профиля (%USERPROFILE%, %LOCALAPPDATA%, %APPDATA%, %PROGRAMDATA%)
    for var in [
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "PROGRAMDATA",
        "WINDIR",
    ] {
        if let Ok(val) = env::var(var)
            && norm == normalize_for_check(&val)
        {
            return true;
        }
    }

    false
}

/// Сравнивает имя с шаблоном, где `*` означает любую последовательность символов
/// (без учёта регистра, как в файловой системе Windows).
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while ni < n.len() {
        if pi < p.len() && p[pi] == n[ni] {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ni;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Разворачивает `*` в сегментах пути (например, `Profiles/*/cache2/entries`
/// или `Google/AndroidStudio*/caches`) в список реально существующих папок.
/// Символические ссылки и точки монтирования при переборе пропускаются.
/// Если `*` в пути нет, возвращает исходную строку без изменений.
pub fn expand_wildcard_paths(expanded: &str) -> Vec<String> {
    if !expanded.contains('*') {
        return vec![expanded.to_string()];
    }
    let normalized = expanded.replace('/', "\\");
    let components: Vec<&str> = normalized
        .split('\\')
        .filter(|part| !part.is_empty())
        .collect();
    let mut results = Vec::new();
    expand_wildcard_components(&components, 0, "", &mut results, 0);
    results
}

fn expand_wildcard_components(
    components: &[&str],
    index: usize,
    current: &str,
    results: &mut Vec<String>,
    wildcard_depth: usize,
) {
    const MAX_WILDCARD_DEPTH: usize = 3;
    if index >= components.len() {
        if !current.is_empty() {
            results.push(current.to_string());
        }
        return;
    }
    let component = components[index];
    if !component.contains('*') {
        let next = if current.is_empty() {
            component.to_string()
        } else {
            format!("{current}\\{component}")
        };
        expand_wildcard_components(components, index + 1, &next, results, wildcard_depth);
        return;
    }
    if current.is_empty() || wildcard_depth >= MAX_WILDCARD_DEPTH {
        return;
    }
    // `C:` без обратного слэша в Windows означает текущую папку диска C:,
    // а не его корень, поэтому для чтения корня добавляем `\`.
    let read_target = if current.len() == 2 && current.as_bytes()[1] == b':' {
        format!("{current}\\")
    } else {
        current.to_string()
    };
    let Ok(entries) = fs::read_dir(&read_target) else {
        return;
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            wildcard_match(component, &name).then_some(name)
        })
        .collect();
    names.sort();
    for name in names {
        let next = format!("{current}\\{name}");
        expand_wildcard_components(components, index + 1, &next, results, wildcard_depth + 1);
    }
}

/// Переводит байты в удобный вид (B, KB, MB, GB).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;

    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Запускает сканирование (и, если `apply == true`, удаление в Корзину).
pub fn run_clean(rules_file: &RulesFile, apply: bool) -> CleanReport {
    run_clean_with_progress(rules_file, apply, |_, _, _| {})
}

/// То же самое, но после каждого обработанного правила вызывает `on_rule`
/// (используется GUI, чтобы показывать прогресс в реальном времени).
pub fn run_clean_with_progress<F>(rules_file: &RulesFile, apply: bool, on_rule: F) -> CleanReport
where
    F: FnMut(usize, usize, &RuleReport),
{
    run_clean_with_progress_cancel(rules_file, apply, on_rule, None).0
}

/// Расширенный вариант очистки с возможностью остановки.
/// Если `cancel` взведён в `true`, обработка прекращается после текущего файла/правила,
/// а в отчёт попадают только уже реально обработанные позиции.
/// Возвращает `(отчёт, был_ли_остановлен)`.
pub fn run_clean_with_progress_cancel<F>(
    rules_file: &RulesFile,
    apply: bool,
    on_rule: F,
    cancel: Option<&AtomicBool>,
) -> (CleanReport, bool)
where
    F: FnMut(usize, usize, &RuleReport),
{
    run_clean_with_progress_cancel_ex(rules_file, apply, &[], on_rule, cancel)
}

/// Нормализует список папок-исключений для быстрого сравнения путей.
pub fn normalize_excluded_folders(excluded: &[String]) -> Vec<String> {
    excluded
        .iter()
        .map(|raw| normalize_for_check(raw))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Находится ли путь внутри одной из папок-исключений (или совпадает с ней).
pub fn path_is_excluded(path: &Path, excluded_norm: &[String]) -> bool {
    if excluded_norm.is_empty() {
        return false;
    }
    let mut n = normalize_for_check(&path.to_string_lossy());
    // Убираем префикс длинных путей Windows (\\?\C:\...).
    if let Some(rest) = n.strip_prefix(r"\\?\") {
        n = rest.to_string();
    }
    excluded_norm
        .iter()
        .any(|ex| n == *ex || n.starts_with(&format!("{ex}\\")))
}

/// То же, что `run_clean_with_progress_cancel`, но с папками-исключениями:
/// очиститель пропускает их целиком (и всё вложенное) — идея из Kudu.
pub fn run_clean_with_progress_cancel_ex<F>(
    rules_file: &RulesFile,
    apply: bool,
    excluded_folders: &[String],
    mut on_rule: F,
    cancel: Option<&AtomicBool>,
) -> (CleanReport, bool)
where
    F: FnMut(usize, usize, &RuleReport),
{
    let excluded_norm = normalize_excluded_folders(excluded_folders);
    let is_cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
    let mut cancelled = false;
    let mode = if apply { "apply" } else { "dry-run" }.to_string();
    let total_rules = rules_file.rules.len();
    let mut processed_rules = 0usize;

    let mut report = CleanReport {
        mode,
        total_files_found: 0,
        total_bytes_found: 0,
        total_files_deleted: 0,
        total_bytes_deleted: 0,
        total_dirs_deleted: 0,
        total_failed: 0,
        rules: Vec::new(),
    };

    // Храним уже обработанные файлы, чтобы не считать один и тот же файл дважды
    // (например, %TEMP% и %LOCALAPPDATA%\Temp обычно указывают на одну и ту же папку).
    let mut seen_files: HashSet<String> = HashSet::new();

    println!(
        "{}",
        crate::trf!(
            "\n=== Режим: {} ===",
            if apply {
                crate::i18n::tr("УДАЛЕНИЕ В КОРЗИНУ (--apply)")
            } else {
                crate::i18n::tr("ТОЛЬКО ПРОСМОТР (--dry-run, ничего не удаляется)")
            }
        )
    );

    for rule in &rules_file.rules {
        if is_cancelled() {
            cancelled = true;
            break;
        }
        let mut rule_report = RuleReport {
            id: rule.id.clone(),
            name: rule.name.clone(),
            category: rule.category.clone(),
            description: rule.description.clone(),
            paths_checked: Vec::new(),
            files_found: 0,
            bytes_found: 0,
            files_deleted: 0,
            bytes_deleted: 0,
            dirs_deleted: 0,
            failed_items: 0,
            skipped_blacklisted: Vec::new(),
        };

        let mut rule_cancelled = false;
        for raw_path in &rule.paths {
            if is_cancelled() {
                cancelled = true;
                rule_cancelled = true;
                break;
            }
            let expanded = expand_env_vars(raw_path);

            // Проверка безопасности по жёсткому чёрному списку (сначала шаблон целиком)
            if is_blacklisted(&expanded) {
                println!(
                    "{}",
                    crate::trf!(
                        "[ЗАБЛОКИРОВАНО] Правило '{}' -> опасный путь '{}' пропущен!",
                        rule.id,
                        expanded
                    )
                );
                rule_report.skipped_blacklisted.push(expanded);
                continue;
            }

            // Шаблоны вида `Profiles/*/cache2/entries` разворачиваются в реальные папки;
            // каждая конкретная папка ещё раз проверяется по чёрному списку.
            for concrete in expand_wildcard_paths(&expanded) {
                if is_cancelled() {
                    cancelled = true;
                    rule_cancelled = true;
                    break;
                }
                if is_blacklisted(&concrete) {
                    println!(
                        "{}",
                        crate::trf!(
                            "[ЗАБЛОКИРОВАНО] Правило '{}' -> опасный путь '{}' пропущен!",
                            rule.id,
                            concrete
                        )
                    );
                    rule_report.skipped_blacklisted.push(concrete);
                    continue;
                }

                let target = PathBuf::from(&concrete);
                if !target.exists() {
                    continue;
                }
                // Папка-исключение (или её вложенная часть) — полностью пропускаем.
                if path_is_excluded(&target, &excluded_norm) {
                    println!(
                        "{}",
                        crate::trf!(
                            "[ИСКЛЮЧЕНО] Правило '{}' -> путь '{}' в списке исключений.",
                            rule.id,
                            concrete
                        )
                    );
                    continue;
                }

                rule_report.paths_checked.push(concrete.clone());

                // Канонизируем корень правила один раз, а не каждый файл в обходе:
                // так ключи дедупликации по-прежнему совпадают для коротких имён
                // (FLUGER~1) и обычных путей, но без лишних системных вызовов.
                let canonical_root = fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
                let canonical_root_key = normalize_for_check(&canonical_root.to_string_lossy());

                // Обходим все вложенные файлы (ошибки доступа к занятым файлам просто пропускаем).
                // В режиме применения идём снизу вверх, чтобы после удаления файлов
                // подчищать осиротевшие пустые папки (только пустые, сам корень не трогаем).
                let walker = WalkDir::new(&target)
                    .contents_first(apply)
                    .into_iter()
                    .filter_map(|e| e.ok());
                for entry in walker {
                    if is_cancelled() {
                        cancelled = true;
                        rule_cancelled = true;
                        break;
                    }
                    if entry.depth() > 0 && path_is_excluded(entry.path(), &excluded_norm) {
                        continue;
                    }
                    if entry.file_type().is_dir() {
                        // remove_dir сам удаляет только пустую папку: не тратим
                        // отдельный read_dir на каждую директорию в обходе.
                        if apply && entry.depth() > 0 && fs::remove_dir(entry.path()).is_ok() {
                            rule_report.dirs_deleted += 1;
                        }
                        continue;
                    }
                    if !entry.file_type().is_file() {
                        continue;
                    }

                    let file_path = entry.path();
                    // Ключ = канонический корень правила + относительный путь файла:
                    // короткие (FLUGER~1) и обычные пути дают один и тот же ключ.
                    let key = match file_path.strip_prefix(&target) {
                        Ok(rel) => join_normalized_key(&canonical_root_key, rel),
                        Err(_) => normalize_for_check(
                            &fs::canonicalize(file_path)
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_else(|_| file_path.to_string_lossy().into_owned()),
                        ),
                    };
                    if !seen_files.insert(key) {
                        continue;
                    }

                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    rule_report.files_found += 1;
                    rule_report.bytes_found += size;

                    if apply {
                        // СТРОГО через trash::delete (в Корзину Windows, без remove_file!)
                        match trash::delete(file_path) {
                            Ok(()) => {
                                rule_report.files_deleted += 1;
                                rule_report.bytes_deleted += size;
                            }
                            Err(_) => {
                                // Занятые системой файлы (например, открытый лог) пропускаем
                                rule_report.failed_items += 1;
                            }
                        }
                    }
                }
                if rule_cancelled {
                    break;
                }
            }
            if rule_cancelled {
                break;
            }
        }

        // Красивый вывод строки по правилу
        let size_text = format_bytes(rule_report.bytes_found);
        if apply {
            println!(
                "{}",
                crate::trf!(
                    "[{:<8}] {:<40} | найдено: {:>6} ({:>10}) | в Корзину: {:>6} | папок: {:>4} | занято/ошибок: {}",
                    rule_report.category,
                    rule_report.name,
                    rule_report.files_found,
                    size_text,
                    rule_report.files_deleted,
                    rule_report.dirs_deleted,
                    rule_report.failed_items
                )
            );
        } else {
            println!(
                "{}",
                crate::trf!(
                    "[{:<8}] {:<40} | найдено: {:>6} ({:>10})",
                    rule_report.category,
                    rule_report.name,
                    rule_report.files_found,
                    size_text
                )
            );
        }

        report.total_files_found += rule_report.files_found;
        report.total_bytes_found += rule_report.bytes_found;
        report.total_files_deleted += rule_report.files_deleted;
        report.total_bytes_deleted += rule_report.bytes_deleted;
        report.total_dirs_deleted += rule_report.dirs_deleted;
        report.total_failed += rule_report.failed_items;
        processed_rules += 1;
        on_rule(processed_rules, total_rules, &rule_report);
        report.rules.push(rule_report);
        if rule_cancelled || is_cancelled() {
            cancelled = true;
            break;
        }
    }

    if cancelled {
        println!(
            "{}",
            crate::trf!(
                "ОСТАНОВЛЕНО ПОЛЬЗОВАТЕЛЕМ: обработано {} из {} правил.",
                processed_rules,
                total_rules
            )
        );
    }

    println!("--------------------------------------------------------------------------------");
    println!(
        "{}",
        crate::trf!(
            "ИТОГО найдено: {} файлов ({})",
            report.total_files_found,
            format_bytes(report.total_bytes_found)
        )
    );
    if apply {
        println!(
            "{}",
            crate::trf!(
                "ИТОГО отправлено в Корзину: {} файлов ({}), удалено пустых папок: {}, пропущено/занято: {}",
                report.total_files_deleted,
                format_bytes(report.total_bytes_deleted),
                report.total_dirs_deleted,
                report.total_failed
            )
        );
    } else {
        println!(
            "{}",
            crate::trf!("Чтобы реально отправить эти файлы в Корзину, запусти с флагом --apply")
        );
    }

    (report, cancelled)
}

// ---------------------------------------------------------------------------
// Пользовательские папки для очистки (идея из Kudu custom-folders)
// ---------------------------------------------------------------------------

/// Итог по одной пользовательской папке.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomFolderOutcome {
    pub folder: String,
    pub files_found: usize,
    pub bytes_found: u64,
    pub files_deleted: usize,
    pub bytes_deleted: u64,
    pub dirs_deleted: usize,
    pub failed_items: usize,
    /// Сколько верхнеуровневых исключённых папок/файлов пропущено (приблизительно).
    pub skipped_excluded: usize,
    /// Причина, по которой папка не обработана (если есть).
    pub blocked_reason: String,
}

/// Общий отчёт по пользовательским папкам.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomReport {
    pub mode: String,
    pub folders: Vec<CustomFolderOutcome>,
    pub total_files_found: usize,
    pub total_bytes_found: u64,
    pub total_files_deleted: usize,
    pub total_bytes_deleted: u64,
    pub total_dirs_deleted: usize,
    pub total_failed: usize,
    pub total_skipped_excluded: usize,
}

/// Проверяет и (в режиме apply) очищает пользовательские папки в Корзину.
/// Системные каталоги и корни дисков запрещены (`tools::validate_folder`),
/// папки из `excluded_folders` пропускаются вместе с содержимым,
/// сам корень каждой папки не удаляется, пустые вложенные папки — `remove_dir`.
pub fn run_custom_folders_with_progress<F>(
    folders: &[String],
    apply: bool,
    excluded_folders: &[String],
    mut on_progress: F,
    cancel: Option<&AtomicBool>,
) -> (CustomReport, bool)
where
    F: FnMut(String),
{
    let excluded_norm = normalize_excluded_folders(excluded_folders);
    let is_cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed));
    let mut cancelled = false;
    let mut report = CustomReport {
        mode: if apply { "apply" } else { "dry-run" }.to_string(),
        folders: Vec::new(),
        total_files_found: 0,
        total_bytes_found: 0,
        total_files_deleted: 0,
        total_bytes_deleted: 0,
        total_dirs_deleted: 0,
        total_failed: 0,
        total_skipped_excluded: 0,
    };
    let mut seen_files: HashSet<String> = HashSet::new();
    let total_folders = folders.len();

    for (idx, raw_folder) in folders.iter().enumerate() {
        if is_cancelled() {
            cancelled = true;
            break;
        }
        on_progress(crate::trf!(
            "Пользовательские папки: {} / {} — {}",
            idx + 1,
            total_folders,
            raw_folder
        ));
        let mut outcome = CustomFolderOutcome {
            folder: raw_folder.clone(),
            files_found: 0,
            bytes_found: 0,
            files_deleted: 0,
            bytes_deleted: 0,
            dirs_deleted: 0,
            failed_items: 0,
            skipped_excluded: 0,
            blocked_reason: String::new(),
        };

        let root = match crate::tools::validate_folder(raw_folder) {
            Ok(p) => p,
            Err(reason) => {
                outcome.blocked_reason = reason;
                outcome.failed_items = 1;
                report.folders.push(outcome);
                continue;
            }
        };
        if path_is_excluded(&root, &excluded_norm) {
            outcome.skipped_excluded = 1;
            outcome.blocked_reason = crate::i18n::tr("папка в списке исключений").to_string();
            report.folders.push(outcome);
            continue;
        }
        outcome.folder = root.to_string_lossy().into_owned();

        let canonical_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let canonical_root_key = normalize_for_check(&canonical_root.to_string_lossy());

        let walker = WalkDir::new(&root).contents_first(apply).into_iter();
        for entry in walker {
            if is_cancelled() {
                cancelled = true;
                break;
            }
            let Ok(entry) = entry else {
                continue;
            };
            if entry.depth() > 0 {
                let path = entry.path();
                if path_is_excluded(path, &excluded_norm) || crate::tools::is_protected_path(path) {
                    outcome.skipped_excluded += 1;
                    continue;
                }
            }
            if entry.file_type().is_dir() {
                if apply && entry.depth() > 0 && fs::remove_dir(entry.path()).is_ok() {
                    outcome.dirs_deleted += 1;
                }
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let file_path = entry.path();
            let key = match file_path.strip_prefix(&root) {
                Ok(rel) => join_normalized_key(&canonical_root_key, rel),
                Err(_) => normalize_for_check(&file_path.to_string_lossy()),
            };
            if !seen_files.insert(key) {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            outcome.files_found += 1;
            outcome.bytes_found += size;
            if apply {
                match trash::delete(file_path) {
                    Ok(()) => {
                        outcome.files_deleted += 1;
                        outcome.bytes_deleted += size;
                    }
                    Err(_) => outcome.failed_items += 1,
                }
            }
        }

        report.total_files_found += outcome.files_found;
        report.total_bytes_found += outcome.bytes_found;
        report.total_files_deleted += outcome.files_deleted;
        report.total_bytes_deleted += outcome.bytes_deleted;
        report.total_dirs_deleted += outcome.dirs_deleted;
        report.total_failed += outcome.failed_items;
        report.total_skipped_excluded += outcome.skipped_excluded;
        report.folders.push(outcome);
        if cancelled {
            break;
        }
    }

    (report, cancelled)
}
