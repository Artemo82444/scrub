//! Локализация Scrub: автоопределение языка Windows (русский/английский),
//! ручной выбор в настройках, словарь английских переводов и шаблоны для `format!`.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// Выбор языка в настройках: авто по системе, русский или английский.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LanguageSetting {
    #[default]
    Auto,
    Ru,
    En,
}

/// Фактически используемый язык интерфейса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiLanguage {
    Ru,
    En,
}

const LANG_RU: u8 = 0;
const LANG_EN: u8 = 1;

static CURRENT_LANGUAGE: AtomicU8 = AtomicU8::new(LANG_RU);

/// Английский словарь: ключ — русская строка (или шаблон `format!`), значение — перевод.
static EN_DICT: OnceLock<HashMap<String, String>> = OnceLock::new();

fn dictionary() -> &'static HashMap<String, String> {
    EN_DICT.get_or_init(|| {
        serde_json::from_str::<HashMap<String, String>>(include_str!("i18n_en.json"))
            .unwrap_or_default()
    })
}

/// Определяет язык системы. На Windows используется `GetUserDefaultUILanguage`.
/// Русский — только если основной язык интерфейса Windows русский; иначе английский.
#[cfg(windows)]
pub fn detect_system_language() -> UiLanguage {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    if primary != 0 {
        return if primary == 0x19 {
            UiLanguage::Ru
        } else {
            UiLanguage::En
        };
    }
    detect_from_env()
}

#[cfg(not(windows))]
pub fn detect_system_language() -> UiLanguage {
    detect_from_env()
}

fn detect_from_env() -> UiLanguage {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            let lower = value.to_lowercase();
            if lower.starts_with("ru") {
                return UiLanguage::Ru;
            }
            if !lower.is_empty() && lower != "c" && lower != "posix" {
                return UiLanguage::En;
            }
        }
    }
    UiLanguage::En
}

/// Разрешает настройку языка с учётом автоопределения.
pub fn resolve_with(setting: LanguageSetting, detected: UiLanguage) -> UiLanguage {
    match setting {
        LanguageSetting::Auto => detected,
        LanguageSetting::Ru => UiLanguage::Ru,
        LanguageSetting::En => UiLanguage::En,
    }
}

/// Разрешает настройку языка по текущей системе.
pub fn resolve(setting: LanguageSetting) -> UiLanguage {
    match setting {
        LanguageSetting::Auto => detect_system_language(),
        other => resolve_with(other, UiLanguage::En),
    }
}

/// Инициализирует глобальный язык интерфейса и возвращает выбранный язык.
pub fn init(setting: LanguageSetting) -> UiLanguage {
    let language = resolve(setting);
    set_language(language);
    language
}

/// Переключает глобальный язык интерфейса.
pub fn set_language(language: UiLanguage) {
    CURRENT_LANGUAGE.store(
        match language {
            UiLanguage::Ru => LANG_RU,
            UiLanguage::En => LANG_EN,
        },
        Ordering::SeqCst,
    );
}

pub fn current_language() -> UiLanguage {
    if CURRENT_LANGUAGE.load(Ordering::SeqCst) == LANG_EN {
        UiLanguage::En
    } else {
        UiLanguage::Ru
    }
}

pub fn is_russian() -> bool {
    current_language() == UiLanguage::Ru
}

/// Переводит строку для указанного языка (без обращения к глобальному состоянию).
pub fn tr_for(language: UiLanguage, source: &str) -> String {
    if language == UiLanguage::Ru {
        return source.to_owned();
    }
    dictionary()
        .get(source)
        .cloned()
        .unwrap_or_else(|| source.to_owned())
}

/// Переводит строку на текущий язык интерфейса.
/// Если перевода нет — возвращает исходный русский текст (без падения).
pub fn tr(source: &str) -> String {
    if is_russian() {
        return source.to_owned();
    }
    tr_for(UiLanguage::En, source)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FormatPiece {
    Literal(String),
    Placeholder(String),
}

/// Разбирает строку формата Rust на литералы и плейсхолдеры.
/// Поддерживает `{{`, `}}`, `{}`, `{0}`, `{name}`, `{name:?}` и `{:.1}`.
fn parse_format(template: &str) -> Vec<FormatPiece> {
    let mut pieces: Vec<FormatPiece> = Vec::new();
    let mut literal = String::new();
    let mut next_auto = 0usize;
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0usize;

    let flush = |literal: &mut String, pieces: &mut Vec<FormatPiece>| {
        if !literal.is_empty() {
            pieces.push(FormatPiece::Literal(std::mem::take(literal)));
        }
    };

    while i < chars.len() {
        match chars[i] {
            '{' if i + 1 < chars.len() && chars[i + 1] == '{' => {
                literal.push('{');
                i += 2;
            }
            '}' if i + 1 < chars.len() && chars[i + 1] == '}' => {
                literal.push('}');
                i += 2;
            }
            '{' => {
                flush(&mut literal, &mut pieces);
                let mut j = i + 1;
                let mut depth = 1usize;
                while j < chars.len() && depth > 0 {
                    if chars[j] == '{' {
                        depth += 1;
                    } else if chars[j] == '}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    // Незакрытая скобка — считаем остаток литералом.
                    literal.push('{');
                    i += 1;
                    continue;
                }
                let inner: String = chars[i + 1..j].iter().collect();
                let key_part = inner
                    .split_once(':')
                    .map(|(left, _)| left)
                    .unwrap_or(inner.as_str());
                let key_part = key_part
                    .split_once('!')
                    .map(|(left, _)| left)
                    .unwrap_or(key_part);
                let key = if key_part.is_empty() {
                    let key = format!("#{}", next_auto);
                    next_auto += 1;
                    key
                } else if key_part.chars().all(|c| c.is_ascii_digit()) {
                    format!("#{key_part}")
                } else {
                    key_part.to_string()
                };
                pieces.push(FormatPiece::Placeholder(key));
                i = j + 1;
            }
            other => {
                literal.push(other);
                i += 1;
            }
        }
    }
    flush(&mut literal, &mut pieces);
    pieces
}

fn find_next_literal(pieces: &[FormatPiece], from: usize) -> Option<&str> {
    pieces[from..].iter().find_map(|piece| match piece {
        FormatPiece::Literal(lit) => Some(lit.as_str()),
        FormatPiece::Placeholder(_) => None,
    })
}

/// Подставляет значения из уже отформатированной русской строки в английский шаблон.
fn substitute_template(ru_template: &str, en_template: &str, rendered_ru: &str) -> Option<String> {
    let ru_pieces = parse_format(ru_template);
    let en_pieces = parse_format(en_template);
    if ru_pieces
        .iter()
        .all(|p| matches!(p, FormatPiece::Literal(_)))
    {
        return Some(en_template.to_owned());
    }

    let mut values: HashMap<String, String> = HashMap::new();
    let mut ordered_values: Vec<String> = Vec::new();
    let mut pos = 0usize;

    for (idx, piece) in ru_pieces.iter().enumerate() {
        match piece {
            FormatPiece::Literal(lit) => {
                if !rendered_ru[pos..].starts_with(lit.as_str()) {
                    return None;
                }
                pos += lit.len();
            }
            FormatPiece::Placeholder(key) => {
                let Some(next_lit) = find_next_literal(&ru_pieces, idx + 1) else {
                    let value = rendered_ru[pos..].to_string();
                    pos = rendered_ru.len();
                    values.entry(key.clone()).or_insert_with(|| value.clone());
                    ordered_values.push(value);
                    continue;
                };
                if next_lit.is_empty() {
                    return None;
                }
                let rest = &rendered_ru[pos..];
                let found = rest.find(next_lit)?;
                let value = rest[..found].to_string();
                pos += found;
                values.entry(key.clone()).or_insert_with(|| value.clone());
                ordered_values.push(value);
            }
        }
    }
    if pos != rendered_ru.len() {
        return None;
    }

    let mut out = String::new();
    let mut order_idx = 0usize;
    for piece in en_pieces {
        match piece {
            FormatPiece::Literal(lit) => out.push_str(&lit),
            FormatPiece::Placeholder(key) => {
                let value = values
                    .get(&key)
                    .cloned()
                    .or_else(|| ordered_values.get(order_idx).cloned())?;
                out.push_str(&value);
                order_idx += 1;
            }
        }
    }
    Some(out)
}

/// Переводит шаблон `format!` с подстановкой уже готовых значений.
pub fn translate_formatted(template: &str, rendered_ru: &str) -> String {
    translate_formatted_for(current_language(), template, rendered_ru)
}

/// Вариант `translate_formatted` для явно заданного языка (без глобального состояния).
pub fn translate_formatted_for(language: UiLanguage, template: &str, rendered_ru: &str) -> String {
    if language == UiLanguage::Ru {
        return rendered_ru.to_owned();
    }
    let Some(en_template) = dictionary().get(template) else {
        return rendered_ru.to_owned();
    };
    let result = if template.contains('{') {
        substitute_template(template, en_template, rendered_ru)
    } else {
        Some(en_template.clone())
    };
    result.unwrap_or_else(|| rendered_ru.to_owned())
}

/// Форматирует строку и переводит её шаблон на текущий язык интерфейса.
/// Синтаксис повторяет `format!` (включая именованные захваты).
#[macro_export]
macro_rules! trf {
    ($fmt:literal $(, $($arg:tt)*)?) => {{
        let rendered = format!($fmt $(, $($arg)*)?);
        $crate::i18n::translate_formatted($fmt, &rendered)
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_resolution_auto_ru_en() {
        assert_eq!(
            resolve_with(LanguageSetting::Auto, UiLanguage::Ru),
            UiLanguage::Ru
        );
        assert_eq!(
            resolve_with(LanguageSetting::Auto, UiLanguage::En),
            UiLanguage::En
        );
        assert_eq!(
            resolve_with(LanguageSetting::Ru, UiLanguage::En),
            UiLanguage::Ru
        );
        assert_eq!(
            resolve_with(LanguageSetting::En, UiLanguage::Ru),
            UiLanguage::En
        );
    }

    #[test]
    fn format_template_substitution_works_for_positional_and_named() {
        let ru = "Найдено файлов: {}";
        let rendered = "Найдено файлов: 42";
        let out = substitute_template(ru, "Files found: {}", rendered).unwrap();
        assert_eq!(out, "Files found: 42");

        let ru2 = "Очистка завершена: отправлено {count} файлов на {size}";
        let rendered2 = "Очистка завершена: отправлено 12 файлов на 3.5 МБ";
        let out2 = substitute_template(
            ru2,
            "Cleanup complete: sent {count} files, {size}",
            rendered2,
        )
        .unwrap();
        assert_eq!(out2, "Cleanup complete: sent 12 files, 3.5 МБ");
    }

    #[test]
    fn format_substitution_with_reordered_placeholders() {
        let ru = "{}: {} → {}";
        let rendered = "A: 1 → 2";
        let out = substitute_template(ru, "{0} → {2} ({1})", rendered).unwrap();
        assert_eq!(out, "A → 2 (1)");
    }

    #[test]
    fn tr_for_ru_returns_source_and_en_known_or_fallback() {
        assert_eq!(tr_for(UiLanguage::Ru, "Привет"), "Привет");
        assert_eq!(
            tr_for(UiLanguage::En, "совсем неизвестная строка"),
            "совсем неизвестная строка"
        );
        assert_eq!(tr_for(UiLanguage::En, "Все"), "All");
    }

    #[test]
    fn every_template_substitutes_synthetic_values_without_fallback() {
        for (ru, en) in dictionary() {
            let ru_pieces = parse_format(ru);
            if !ru_pieces
                .iter()
                .any(|p| matches!(p, FormatPiece::Placeholder(_)))
            {
                assert_eq!(
                    substitute_template(ru, en, ru).as_deref(),
                    Some(en.as_str())
                );
                continue;
            }
            let marker = |key: &str| format!("⟦{key}⟧");
            let mut rendered = String::new();
            for piece in &ru_pieces {
                match piece {
                    FormatPiece::Literal(lit) => rendered.push_str(lit),
                    FormatPiece::Placeholder(key) => rendered.push_str(&marker(key)),
                }
            }
            let expected = parse_format(en)
                .into_iter()
                .map(|piece| match piece {
                    FormatPiece::Literal(lit) => lit,
                    FormatPiece::Placeholder(key) => marker(&key),
                })
                .collect::<String>();
            assert_eq!(
                substitute_template(ru, en, &rendered).as_deref(),
                Some(expected.as_str()),
                "substitution failed for {ru:?} -> {en:?}"
            );
        }
    }

    #[test]
    fn dictionary_is_complete_and_placeholders_match() {
        let dict = dictionary();
        assert_eq!(dict.len(), 1247, "unexpected English dictionary size");
        for (ru, en) in dict {
            assert!(!ru.trim().is_empty());
            assert!(!en.trim().is_empty(), "empty translation for {ru:?}");
            assert_ne!(ru, en, "untranslated entry {ru:?}");
            assert!(
                !en.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)),
                "Cyrillic text left in English translation {en:?}"
            );
            let ru_ph: Vec<String> = parse_format(ru)
                .into_iter()
                .filter_map(|p| match p {
                    FormatPiece::Placeholder(k) => Some(k),
                    FormatPiece::Literal(_) => None,
                })
                .collect();
            let en_ph: Vec<String> = parse_format(en)
                .into_iter()
                .filter_map(|p| match p {
                    FormatPiece::Placeholder(k) => Some(k),
                    FormatPiece::Literal(_) => None,
                })
                .collect();
            assert_eq!(ru_ph, en_ph, "placeholder mismatch for {ru:?} -> {en:?}");
        }
    }

    #[test]
    fn translate_formatted_for_en_uses_dictionary_and_substitutes_values() {
        let template = "\n=== Найдено установленных программ: {} ===\n";
        let rendered_ru = "\n=== Найдено установленных программ: 5 ===\n";
        assert_eq!(
            translate_formatted_for(UiLanguage::Ru, template, rendered_ru),
            rendered_ru
        );
        assert_eq!(
            translate_formatted_for(UiLanguage::En, template, rendered_ru),
            "\n=== Installed programs found: 5 ===\n"
        );
        assert_eq!(
            translate_formatted_for(
                UiLanguage::En,
                "Язык интерфейса переключён: {}. Загружено правил: {}.",
                "Язык интерфейса переключён: Английский. Загружено правил: 664."
            ),
            "Interface language switched: Английский. Rules loaded: 664."
        );
        // Шаблон с фигурными скобками формата сохраняет выравнивание значения.
        let template = "[{:<8}] {:<40} | найдено: {:>6} ({:>10})";
        let rendered = format!(
            "[{:<8}] {:<40} | найдено: {:>6} ({:>10})",
            "HIGH", "имя", 12, "3.5 МБ"
        );
        assert_eq!(
            translate_formatted_for(UiLanguage::En, template, &rendered),
            format!(
                "[{:<8}] {:<40} | found: {:>6} ({:>10})",
                "HIGH", "имя", 12, "3.5 МБ"
            )
        );
    }
}
