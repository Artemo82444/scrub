use crate::i18n::LanguageSetting;
use crate::leftovers;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeSetting {
    #[default]
    Dark,
    Light,
}

/// Пользовательские настройки, которые запоминаются между запусками.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_simple_mode")]
    pub simple_mode: bool,
    #[serde(default)]
    pub include_system: bool,
    #[serde(default)]
    pub language: LanguageSetting,
    #[serde(default)]
    pub theme: ThemeSetting,
    #[serde(default = "default_liquid_glass")]
    pub liquid_glass: bool,
    /// Сезонный виджет на главной: цветы весной, солнце летом, листья осенью.
    #[serde(default = "default_seasonal_widget")]
    pub seasonal_widget: bool,
    /// Новогодний виджет на главной: ёлка, салют и отсчёт до Нового года по часам ПК.
    #[serde(default = "default_newyear_widget")]
    pub newyear_widget: bool,
    /// Пользовательские папки для дополнительной очистки (идея из Kudu custom-folders).
    #[serde(default)]
    pub custom_folders: Vec<String>,
    /// Папки-исключения: очиститель пропускает их и всё внутри (идея из Kudu).
    #[serde(default)]
    pub excluded_folders: Vec<String>,
}

fn default_simple_mode() -> bool {
    true
}

fn default_liquid_glass() -> bool {
    true
}

fn default_seasonal_widget() -> bool {
    true
}

fn default_newyear_widget() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            simple_mode: true,
            include_system: false,
            language: LanguageSetting::Auto,
            theme: ThemeSetting::Dark,
            liquid_glass: true,
            seasonal_widget: true,
            newyear_widget: true,
            custom_folders: Vec::new(),
            excluded_folders: Vec::new(),
        }
    }
}

/// Файл настроек лежит рядом с `history.json` (в папке данных программы).
pub fn settings_path() -> PathBuf {
    leftovers::data_dir().join("settings.json")
}

/// Загружает настройки; при отсутствии или повреждении файла — значения по умолчанию.
pub fn load() -> AppSettings {
    let path = settings_path();
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => AppSettings::default(),
    }
}

/// Сохраняет настройки в `settings.json`.
pub fn save(settings: &AppSettings) -> Result<(), String> {
    let path = settings_path();
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| crate::trf!("Ошибка сериализации настроек: {e}"))?;
    fs::write(&path, json)
        .map_err(|e| crate::trf!("Не удалось сохранить '{}': {e}", path.display()))
}
