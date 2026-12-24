use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub connection: Connection,
    pub database: Database,
    pub export: Export,
    #[serde(default)]
    pub organization: Vec<Organization>,
    #[serde(default)]
    pub meter: Vec<Meter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    #[serde(default = "default_kind")]
    pub kind: String,
    pub port: String,
    #[serde(default = "default_baud")]
    pub baud: u32,
    #[serde(default = "default_parity")]
    pub parity: String,
    #[serde(default = "default_sys_timeout")]
    pub sys_timeout_ms: u32,
    #[serde(default = "default_byte_timeout")]
    pub byte_timeout_ms: u32,
    #[serde(default = "default_multiple_timeout")]
    pub multiple_timeout: u32,
    #[serde(default = "default_dll_path")]
    pub dll_path: PathBuf,
    #[serde(default = "default_retries")]
    pub retries: u32,
    #[serde(default = "default_chunk_days")]
    pub chunk_days: u32,
}

fn default_kind() -> String {
    "com".into()
}
fn default_baud() -> u32 {
    9600
}
fn default_parity() -> String {
    "no".into()
}
fn default_sys_timeout() -> u32 {
    3000
}
fn default_byte_timeout() -> u32 {
    25
}
fn default_multiple_timeout() -> u32 {
    4
}
fn default_dll_path() -> PathBuf {
    PathBuf::from("vendor/inc/M230.dll")
}
fn default_retries() -> u32 {
    3
}
fn default_chunk_days() -> u32 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    #[serde(default = "default_db_path")]
    pub path: PathBuf,
}

fn default_db_path() -> PathBuf {
    PathBuf::from("mercury.db")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Export {
    #[serde(default = "default_export_root")]
    pub root: PathBuf,
    #[serde(default = "default_interval_minutes")]
    pub interval_minutes: u32,
}

fn default_export_root() -> PathBuf {
    PathBuf::from("report_out")
}
fn default_interval_minutes() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Organization {
    pub inn: String,
    pub name: String,
    pub point_code_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meter {
    pub serial: String,
    pub network_address: u32,
    pub inn: String,
    #[serde(default = "default_model")]
    pub model: String,
    pub point_name: String,
    pub transformation_coefficient: Coefficient,
    #[serde(default = "default_session_level")]
    pub session_level: u8,
    #[serde(default = "default_password")]
    pub password: String,
    #[serde(default)]
    pub password_type: u32,
}

fn default_model() -> String {
    "M234".into()
}
fn default_session_level() -> u8 {
    1
}
fn default_password() -> String {
    "111111".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Coefficient {
    Auto(String),
    Value(u32),
}

impl Coefficient {
    pub fn is_auto(&self) -> bool {
        matches!(self, Coefficient::Auto(s) if s == "auto")
    }
}

impl Default for Config {
    fn default() -> Self {
        Config::default_for_base(Path::new("."))
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Не удалось прочитать конфиг {}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text)
            .with_context(|| format!("Ошибка разбора конфига {}", path.display()))?;
        cfg.resolve_paths(path);
        cfg.validate()?;
        Ok(cfg)
    }

    /// Относительные пути в конфиге — относительно папки конфига
    /// (не текущей рабочей директории).
    fn resolve_paths(&mut self, config_path: &Path) {
        let base = config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        if self.database.path.is_relative() {
            self.database.path = base.join(&self.database.path);
        }
        if self.export.root.is_relative() {
            self.export.root = base.join(&self.export.root);
        }
        if self.connection.dll_path.is_relative() {
            self.connection.dll_path = base.join(&self.connection.dll_path);
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.connection.kind != "com" {
            bail!("connection.kind='{}' пока не поддерживается (ожидается com)", self.connection.kind);
        }
        // Порт может быть пустым до первой настройки подключения в GUI;
        // проверка непустого формата — только если порт задан.
        if !self.connection.port.is_empty() && !self.connection.port.to_uppercase().starts_with("COM") {
            bail!("connection.port='{}': ожидается COM-порт", self.connection.port);
        }
        if !matches!(self.export.interval_minutes, 30 | 60) {
            bail!("export.interval_minutes={} : допускается 30 или 60", self.export.interval_minutes);
        }
        for m in &self.meter {
            if !m.serial.chars().all(|c| c.is_ascii_digit()) || m.serial.is_empty() {
                bail!("meter.serial='{}': ожидается цифровой серийный номер", m.serial);
            }
            if !self.organization.iter().any(|o| o.inn == m.inn) {
                bail!("meter {}: ИНН {} не описан в [[organization]]", m.serial, m.inn);
            }
            if let Coefficient::Auto(s) = &m.transformation_coefficient {
                if s != "auto" {
                    bail!("meter {}: transformation_coefficient='{}' (ожидается число или \"auto\")", m.serial, s);
                }
            }
        }
        Ok(())
    }

    pub fn organization(&self, inn: &str) -> Option<&Organization> {
        self.organization.iter().find(|o| o.inn == inn)
    }

    pub fn month_dir(&self, year: i32, month: u32) -> PathBuf {
        self.export.root.join(format!("{:04}.{:02}", year, month))
    }

    /// Конфигурация по умолчанию (первый запуск): БД и отчёты рядом с exe,
    /// DLL в vendor\inc, счётчиков пока нет — добавляются в GUI.
    pub fn default_for_base(base: &Path) -> Self {
        Config {
            connection: Connection {
                kind: default_kind(),
                port: String::new(),
                baud: default_baud(),
                parity: default_parity(),
                sys_timeout_ms: default_sys_timeout(),
                byte_timeout_ms: default_byte_timeout(),
                multiple_timeout: default_multiple_timeout(),
                dll_path: base.join("vendor").join("inc").join("M230.dll"),
                retries: default_retries(),
                chunk_days: default_chunk_days(),
            },
            database: Database { path: base.join("mercury.db") },
            export: Export { root: base.join("report_out"), interval_minutes: 30 },
            organization: Vec::new(),
            meter: Vec::new(),
        }
    }

    /// Загрузка конфигурации из БД (таблица settings, ключ 'config_toml').
    pub fn load_from_db(conn: &rusqlite::Connection, base: &Path) -> Result<Option<Self>> {
        match crate::db::get_setting(conn, "config_toml")? {
            Some(text) => {
                let mut cfg: Config = toml::from_str(&text).context("Конфигурация в БД повреждена")?;
                cfg.fix_base_paths(base);
                Ok(Some(cfg))
            }
            None => Ok(None),
        }
    }

    /// Сохранение конфигурации в БД.
    pub fn save_to_db(&self, conn: &rusqlite::Connection) -> Result<()> {
        let text = toml::to_string_pretty(self).context("сериализация конфигурации")?;
        crate::db::set_setting(conn, "config_toml", &text)
    }

    /// Пути БД/DLL/отчётов всегда относительно папки программы
    /// (перенос папки на другой ПК не ломает настройки).
    pub fn fix_base_paths(&mut self, base: &Path) {
        self.database.path = base.join("mercury.db");
        self.export.root = base.join("report_out");
        self.connection.dll_path = base.join("vendor").join("inc").join("M230.dll");
    }
}