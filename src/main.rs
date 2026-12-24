#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use mercury_reader::model::Month;
use mercury_reader::{config, db, ops};

#[derive(Parser)]
#[command(
    name = "mercury-reader",
    version,
    about = "Опрос счётчиков Меркурий (M230.dll) → SQLite → XML 80020 / профили / максимумы"
)]
struct Cli {
    #[arg(long, global = true, default_value = "config.toml")]
    config: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Графический интерфейс (по умолчанию при запуске без аргументов)
    Gui,
    /// Мастер первичной настройки точки опроса (этап 2)
    Setup,
    /// Опрос счётчиков и сохранение показаний в SQLite (этап 2)
    Poll {
        #[arg(long)]
        month: Option<String>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        meter: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        missing: bool,
    },
    /// Формирование отчётов из БД (офлайн)
    Export {
        #[command(subcommand)]
        kind: ExportKind,
    },
    /// Покрытие БД: дни, пропуски, качество
    Status {
        #[arg(long)]
        month: Option<String>,
    },
    /// Проверка связи, серийные номера, K, часы счётчиков (этап 2)
    List,
    /// Разовый импорт HTML Конфигуратора в БД
    ImportHtml {
        #[arg(long)]
        dir: PathBuf,
    },
}

#[derive(Subcommand)]
enum ExportKind {
    /// Объединённые посуточные XML 80020
    Xml {
        #[arg(long)]
        month: String,
        #[arg(long)]
        inn: Option<String>,
    },
    /// Профиль мощности по каждому счётчику: JSON + CSV
    Profile {
        #[arg(long)]
        month: String,
        #[arg(long)]
        meter: Option<String>,
    },
    /// Суточные максимумы мощности: CSV + JSON
    Maximums {
        #[arg(long)]
        month: String,
        #[arg(long)]
        meter: Option<String>,
        #[arg(long)]
        allow_partial: bool,
    },
    /// Все отчёты за месяц
    All {
        #[arg(long)]
        month: String,
        #[arg(long)]
        allow_partial: bool,
    },
}

fn main() -> Result<()> {
    install_panic_hook();
    let cli = Cli::parse();

    match cli.command {
        None | Some(Command::Gui) => {
            let base = exe_dir();
            if let Err(e) = mercury_reader::gui::run(&base) {
                native_windows_gui::fatal_message("Меркурий", &format!("Ошибка запуска:\n{:#}", e));
            }
            Ok(())
        }
        Some(command) => {
            let _guard = mercury_reader::logging::init(None)?;
            run_cli(&absolutize(&cli.config), command)
        }
    }
}

/// Паника не должна «ронять» окно молча: пишем причину в crash.log рядом с exe.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!(
            "{}\n{}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            info
        );
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("crash.log"))
            {
                let _ = f.write_all(msg.as_bytes());
            }
        }
        eprintln!("{}", msg);
    }));
}

/// Папка программы (exe): БД, настройки и отчёты живут рядом с exe.
fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Относительные пути — от папки exe (запуск двойным кликом из проводника).
fn absolutize(path: &std::path::Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join(path);
        }
    }
    path.to_path_buf()
}

fn load_cli_config(config_path: &std::path::Path) -> Result<config::Config> {
    let base = exe_dir();
    let db_path = base.join("mercury.db");
    let conn = mercury_reader::db::open(&db_path)?;
    if let Some(cfg) = config::Config::load_from_db(&conn, &base)? {
        return Ok(cfg);
    }
    if config_path.is_file() {
        let mut cfg = config::Config::load(config_path)?;
        cfg.fix_base_paths(&base);
        cfg.save_to_db(&conn)?;
        tracing::info!("Настройки из {} перенесены в базу {}", config_path.display(), db_path.display());
        return Ok(cfg);
    }
    let cfg = config::Config::default_for_base(&base);
    cfg.save_to_db(&conn)?;
    Ok(cfg)
}

fn run_cli(config_path: &std::path::Path, command: Command) -> Result<()> {
    let mut print = |msg: &str| tracing::info!("{}", msg);
    match command {
        Command::Gui => unreachable!(),
        Command::Setup => {
            tracing::info!("Настройка выполняется в графическом интерфейсе: запустите программу без аргументов");
            Ok(())
        }
        Command::Poll { month, from, to, meter, .. } => {
            let cfg = load_cli_config(config_path)?;
            let period = if let Some(m) = month {
                let m = Month::parse(&m)?;
                mercury_reader::poll::PollPeriod::Range(m.first_day(), m.last_day())
            } else if let (Some(f), Some(t)) = (from, to) {
                let f = chrono::NaiveDate::parse_from_str(&f, "%Y-%m-%d")
                    .or_else(|_| chrono::NaiveDate::parse_from_str(&f, "%d.%m.%Y"))?;
                let t = chrono::NaiveDate::parse_from_str(&t, "%Y-%m-%d")
                    .or_else(|_| chrono::NaiveDate::parse_from_str(&t, "%d.%m.%Y"))?;
                mercury_reader::poll::PollPeriod::Range(f, t)
            } else {
                mercury_reader::poll::PollPeriod::PreviousMonth
            };
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut log = |msg: &str| tracing::info!("{}", msg);
            let mut progress = |percent: u32, stage: &str| {
                tracing::info!("{}% — {}", percent, stage);
            };
            let mut pp = mercury_reader::poll::PollProgress {
                log: &mut log,
                progress: &mut progress,
                cancel,
            };
            let summary = mercury_reader::poll::poll_with_summary_line(
                &cfg,
                &period,
                meter.as_deref(),
                &mut pp,
            )?;
            tracing::info!("{}", summary);
            Ok(())
        }
        Command::Export { kind } => {
            let cfg = load_cli_config(config_path)?;
            let conn = db::open(&cfg.database.path)?;
            match kind {
                ExportKind::Xml { month, inn } => {
                    let m = Month::parse(&month)?;
                    let s = ops::export_xml_month(&cfg, &conn, m, inn.as_deref(), &mut print)?;
                    tracing::info!("XML: создано {}, пропущено дней {}", s.created, s.skipped);
                    if s.created == 0 {
                        anyhow::bail!("Не создано ни одного XML-файла");
                    }
                    Ok(())
                }
                ExportKind::Profile { month, meter } => {
                    let m = Month::parse(&month)?;
                    ops::export_profiles_month(&cfg, &conn, m, meter.as_deref(), &mut print)?;
                    Ok(())
                }
                ExportKind::Maximums { month, meter, allow_partial } => {
                    let m = Month::parse(&month)?;
                    ops::export_maximums_month(&cfg, &conn, m, meter.as_deref(), allow_partial, &mut print)?;
                    Ok(())
                }
                ExportKind::All { month, allow_partial } => {
                    let m = Month::parse(&month)?;
                    let s = ops::export_xml_month(&cfg, &conn, m, None, &mut print)?;
                    ops::export_profiles_month(&cfg, &conn, m, None, &mut print)?;
                    ops::export_maximums_month(&cfg, &conn, m, None, allow_partial, &mut print)?;
                    tracing::info!("Итого XML: {}, пропущено дней {}", s.created, s.skipped);
                    Ok(())
                }
            }
        }
        Command::Status { month } => {
            let cfg = load_cli_config(config_path)?;
            let conn = db::open(&cfg.database.path)?;
            let m = match month {
                Some(s) => Month::parse(&s)?,
                None => Month::from_date(chrono::Local::now().date_naive()),
            };
            let cov = ops::coverage(&cfg, &conn, m)?;
            let expected = (24 * 60 / cfg.export.interval_minutes) as usize;
            for (serial, days) in cov {
                let full = days.values().filter(|n| **n == expected).count();
                let partial: Vec<String> = days
                    .iter()
                    .filter(|(_, n)| **n != expected)
                    .map(|(d, n)| format!("{} ({})", d.format("%d.%m"), n))
                    .collect();
                let mut missing = Vec::new();
                let mut d = m.first_day();
                while d <= m.last_day() {
                    if !days.contains_key(&d) {
                        missing.push(d.format("%d.%m").to_string());
                    }
                    d = d.succ_opt().expect("date");
                }
                tracing::info!(
                    "{}: полных суток {} из {}; неполные: [{}]; нет данных: [{}]",
                    serial,
                    full,
                    m.days(),
                    partial.join(", "),
                    missing.join(", ")
                );
            }
            Ok(())
        }
        Command::List => {
            let cfg = load_cli_config(config_path)?;
            if cfg.meter.is_empty() {
                tracing::info!("Счётчики не настроены. Запустите программу без аргументов и добавьте их на вкладке «Опрос счётчиков».");
                return Ok(());
            }
            let mut dll = mercury_reader::ffi::m230::M230::load(&cfg.connection.dll_path, &cfg.connection.port)?;
            dll.open_port(
                cfg.connection.baud,
                &cfg.connection.parity,
                cfg.connection.sys_timeout_ms,
                cfg.connection.byte_timeout_ms,
                cfg.connection.multiple_timeout,
            )?;
            for m in &cfg.meter {
                match dll.test(m.network_address) {
                    Ok(()) => {
                        let serial = dll.read_serial(m.network_address).map(|(s, d)| format!("{} (выпуск {})", s, d)).unwrap_or_else(|e| format!("ошибка: {:#}", e));
                        let time = dll.read_time(m.network_address).map(|(t, d, _, _)| format!("{} {}", t, d)).unwrap_or_else(|e| format!("ошибка: {:#}", e));
                        let coef = dll.read_coef(m.network_address).map(|(u, i)| format!("Ku={} Ki={}", u, i)).unwrap_or_else(|e| format!("ошибка: {:#}", e));
                        tracing::info!("{} (адрес {}): связь OK; {}; время {}; {}", m.serial, m.network_address, serial, time, coef);
                    }
                    Err(e) => tracing::warn!("{} (адрес {}): {:#}", m.serial, m.network_address, e),
                }
            }
            dll.close_port();
            Ok(())
        }
        Command::ImportHtml { dir } => {
            let cfg = load_cli_config(config_path)?;
            let conn = db::open(&cfg.database.path)?;
            let n = ops::import_html_dir(&cfg, &conn, &dir, &mut print)?;
            tracing::info!("Импортировано записей: {}", n);
            Ok(())
        }
    }
}