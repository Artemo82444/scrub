#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod borrowed;
mod cleaner;
mod extras;
mod glass;
mod gui;
mod history;
mod i18n;
mod leftovers;
mod newyear;
mod season;
mod settings;
mod startup;
mod system;
mod tools;
mod tweaks;

use clap::{Parser, Subcommand};
use std::fs;
use std::path::PathBuf;

/// Scrub — простая и безопасная утилита очистки Windows (Rust).
#[derive(Parser)]
#[command(name = "scrub", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Сканирует и (только с --apply) отправляет мусор в Корзину по JSON-правилам.
    Clean {
        /// Путь к внешнему файлу правил JSON (необязательно — правила уже встроены в .exe).
        #[arg(long)]
        rules: Option<PathBuf>,

        /// Включить реальное удаление в Корзину. Без этого флага всегда работает dry-run.
        #[arg(long, default_value_t = false)]
        apply: bool,

        /// Сохранить отчёт о запуске в указанный JSON-файл (например: --report report.json).
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Показывает список установленных программ из реестра Windows (Uninstall).
    Apps {
        /// Включать скрытые системные компоненты (SystemComponent == 1).
        #[arg(long, default_value_t = false)]
        include_system: bool,

        /// Вывести результат в формате JSON (удобно для отчётов и будущих модулей).
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Ищет остатки программы на диске и в реестре (с бэкапом перед удалением).
    /// Если не указывать --name и --publisher — ищет остатки ВСЕХ программ (общий скан).
    Leftovers {
        /// Название программы (или её часть), например: "7-Zip".
        /// Необязательно: без названия и издателя запускается общий поиск всех остатков.
        #[arg(long)]
        name: Option<String>,

        /// Необязательный издатель программы для более точного поиска.
        #[arg(long)]
        publisher: Option<String>,

        /// Реально удалить найденные остатки (без флага всегда dry-run).
        /// Автоматически удаляются только совпадения уровня High.
        #[arg(long, default_value_t = false)]
        apply: bool,

        /// Минимальный уровень уверенности для показа: low, medium или high.
        #[arg(long, value_enum, default_value_t = leftovers::ConfidenceLevel::Low)]
        min_confidence: leftovers::ConfidenceLevel,
    },
    /// Открывает графический интерфейс (GUI на egui). То же самое, что запуск без аргументов.
    Gui,
}

fn main() {
    // Язык интерфейса: из настроек (авто по языку Windows / русский / английский).
    let app_settings = settings::load();
    i18n::init(app_settings.language);

    let cli = Cli::parse();

    match cli.command {
        None | Some(Commands::Gui) => {
            if let Err(err) = gui::run_gui() {
                println!("{}", crate::trf!("Ошибка запуска GUI: {err}"));
                std::process::exit(1);
            }
        }
        Some(Commands::Clean {
            rules,
            apply,
            report,
        }) => {
            let loaded = match rules {
                Some(path) => cleaner::load_rules(&path),
                None => cleaner::load_embedded_rules(),
            };
            let rules_file = match loaded {
                Ok(r) => r,
                Err(err) => {
                    println!("{}", crate::trf!("Ошибка: {err}"));
                    std::process::exit(1);
                }
            };

            let result = cleaner::run_clean(&rules_file, apply);

            if let Some(report_path) = report {
                match serde_json::to_string_pretty(&result) {
                    Ok(json) => {
                        if let Err(err) = fs::write(&report_path, json) {
                            println!(
                                "{}",
                                crate::trf!(
                                    "Не удалось сохранить отчёт '{}': {err}",
                                    report_path.display()
                                )
                            );
                            std::process::exit(1);
                        }
                        println!(
                            "{}",
                            crate::trf!("Отчёт сохранён в: {}", report_path.display())
                        );
                    }
                    Err(err) => {
                        println!("{}", crate::trf!("Ошибка сериализации отчёта: {err}"));
                        std::process::exit(1);
                    }
                }
            }
        }
        Some(Commands::Apps {
            include_system,
            json,
        }) => {
            let list = apps::list_installed_apps(include_system);
            if json {
                match serde_json::to_string_pretty(&list) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        println!("{}", crate::trf!("Ошибка сериализации JSON: {err}"));
                        std::process::exit(1);
                    }
                }
            } else {
                apps::print_apps(&list);
            }
        }
        Some(Commands::Leftovers {
            name,
            publisher,
            apply,
            min_confidence,
        }) => {
            leftovers::run_leftovers(
                name.as_deref().unwrap_or(""),
                publisher.as_deref(),
                apply,
                min_confidence,
            );
        }
    }
}
