use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::NaiveDate;

use crate::config::Config;
use crate::export::maximums::export_maximums;
use crate::export::profile::export_profile;
use crate::export::xml80020::{meter_coefficient, XmlOptions};
use crate::model::{Month, ProfileRecord};
use crate::{db, import_html};

/// Сообщения о ходе операции (в GUI — журнал, в CLI — tracing).
pub type ProgressFn<'a> = &'a mut dyn FnMut(&str);

pub struct MonthPaths {
    pub root: PathBuf,
    pub raw: PathBuf,
    pub output: PathBuf,
    pub logs: PathBuf,
}

impl MonthPaths {
    pub fn new(cfg: &Config, month: Month) -> Self {
        let root = cfg.month_dir(month.year, month.month);
        MonthPaths {
            raw: root.join("raw"),
            output: root.join("output"),
            logs: root.join("logs"),
            root,
        }
    }

    pub fn ensure(&self) -> Result<()> {
        for d in [&self.raw, &self.output, &self.logs] {
            std::fs::create_dir_all(d)
                .with_context(|| format!("Не удалось создать {}", d.display()))?;
        }
        Ok(())
    }
}

/// Разовый импорт HTML Конфигуратора из папки в БД.
/// Имя файла (без расширения) — серийный номер; счётчик должен быть в конфиге.
pub fn import_html_dir(
    cfg: &Config,
    conn: &rusqlite::Connection,
    dir: &Path,
    progress: ProgressFn,
) -> Result<usize> {
    let mut total = 0usize;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("Не удалось открыть папку {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|e| e.eq_ignore_ascii_case("html")).unwrap_or(false))
        .collect();
    entries.sort();

    for path in entries {
        let serial = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !cfg.meter.iter().any(|m| m.serial == serial) {
            progress(&format!(
                "ПРОПУСК {}: счётчик не описан в конфиге",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
            continue;
        }
        match import_html::parse_profile_html(&path, &serial) {
            Ok(records) => {
                let n = records.len();
                let polled_at = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
                db::upsert_records(conn, &records, &polled_at)?;
                total += n;
                let first = records.first().map(|r| r.day());
                let last = records.last().map(|r| r.day());
                progress(&format!(
                    "OK {}: {} записей ({} — {})",
                    serial,
                    n,
                    first.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
                    last.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
                ));
            }
            Err(e) => {
                progress(&format!("ОШИБКА {}: {:#}", serial, e));
            }
        }
    }
    Ok(total)
}

pub struct XmlSummary {
    pub created: usize,
    pub skipped: usize,
}

/// Экспорт посуточных XML за месяц.
/// mode: общий XML на ИНН или отдельный на счётчик; meter_filter — только
/// указанный счётчик.
pub fn export_xml_month_mode(
    cfg: &Config,
    conn: &rusqlite::Connection,
    month: Month,
    inn_filter: Option<&str>,
    meter_filter: Option<&str>,
    mode: crate::export::xml80020::XmlMode,
    progress: ProgressFn,
) -> Result<XmlSummary> {
    if cfg.meter.is_empty() {
        anyhow::bail!(
            "Нет настроенных счётчиков. Откройте вкладку «Опрос счётчиков» → «Добавить счётчик», затем выполните опрос."
        );
    }
    let paths = MonthPaths::new(cfg, month);
    paths.ensure()?;
    let opts = XmlOptions::default();
    let mut total = XmlSummary { created: 0, skipped: 0 };
    let mut any_data = false;

    for org in &cfg.organization {
        if let Some(filter) = inn_filter {
            if org.inn != filter {
                continue;
            }
        }
        let mut by_serial: BTreeMap<String, Vec<ProfileRecord>> = BTreeMap::new();
        for meter in cfg.meter.iter().filter(|m| m.inn == org.inn) {
            if let Some(f) = meter_filter {
                if meter.serial != f {
                    continue;
                }
            }
            let recs = db::month_records(conn, &meter.serial, &month)?;
            if recs.is_empty() {
                progress(&format!(
                    "Нет данных счётчика {} за {} — сначала выполните опрос (вкладка «Опрос счётчиков»)",
                    meter.serial,
                    month.dir_name()
                ));
            } else {
                any_data = true;
            }
            by_serial.insert(meter.serial.clone(), recs);
        }
        if by_serial.is_empty() || by_serial.values().all(|v| v.is_empty()) {
            continue;
        }
        let summary = crate::export::xml80020::export_organization_mode(
            cfg, &org.inn, &by_serial, &paths.output, &opts, mode,
        )?;
        for f in &summary.created {
            progress(&format!("Создан {}", f));
        }
        for (day, reason) in &summary.skipped {
            progress(&format!("ПРОПУСК {}: {}", day.format("%d.%m.%Y"), reason));
        }
        if summary.zeroed_total > 0 {
            progress(&format!(
                "ИНН {}: занулено интервалов с «несоответствием»: {}",
                org.inn, summary.zeroed_total
            ));
        }
        total.created += summary.created.len();
        total.skipped += summary.skipped.len();
    }
    if !any_data {
        anyhow::bail!(
            "В базе нет данных за {}. Сначала выполните опрос счётчиков (вкладка «Опрос счётчиков» → «Начать опрос»).",
            month.dir_name()
        );
    }
    Ok(total)
}

/// Экспорт объединённых посуточных XML за месяц (все ИНН или один).
pub fn export_xml_month(
    cfg: &Config,
    conn: &rusqlite::Connection,
    month: Month,
    inn_filter: Option<&str>,
    progress: ProgressFn,
) -> Result<XmlSummary> {
    export_xml_month_mode(cfg, conn, month, inn_filter, None, crate::export::xml80020::XmlMode::Combined, progress)
}

/// Экспорт профилей JSON/CSV по каждому счётчику за месяц.
pub fn export_profiles_month(
    cfg: &Config,
    conn: &rusqlite::Connection,
    month: Month,
    meter_filter: Option<&str>,
    progress: ProgressFn,
) -> Result<usize> {
    if cfg.meter.is_empty() {
        anyhow::bail!("Нет настроенных счётчиков. Добавьте их на вкладке «Опрос счётчиков».");
    }
    let paths = MonthPaths::new(cfg, month);
    paths.ensure()?;
    let mut count = 0;
    for meter in &cfg.meter {
        if let Some(f) = meter_filter {
            if meter.serial != f {
                continue;
            }
        }
        let recs = db::month_records(conn, &meter.serial, &month)?;
        if recs.is_empty() {
            progress(&format!("ПРОПУСК {}: нет данных за {} — выполните опрос", meter.serial, month.dir_name()));
            continue;
        }
        let files = export_profile(
            &meter.serial,
            &month.dir_name(),
            &recs,
            cfg.export.interval_minutes,
            &paths.raw,
        )?;
        progress(&format!("OK {}: {}", meter.serial, files.join(", ")));
        count += 1;
    }
    if count == 0 {
        anyhow::bail!(
            "В базе нет данных за {}. Сначала выполните опрос счётчиков.",
            month.dir_name()
        );
    }
    Ok(count)
}

/// Экспорт суточных максимумов по каждому счётчику за месяц.
pub fn export_maximums_month(
    cfg: &Config,
    conn: &rusqlite::Connection,
    month: Month,
    meter_filter: Option<&str>,
    allow_partial: bool,
    progress: ProgressFn,
) -> Result<usize> {
    if cfg.meter.is_empty() {
        anyhow::bail!("Нет настроенных счётчиков. Добавьте их на вкладке «Опрос счётчиков».");
    }
    let paths = MonthPaths::new(cfg, month);
    paths.ensure()?;
    let mut count = 0;
    let mut combined: BTreeMap<String, BTreeMap<NaiveDate, (String, String)>> = BTreeMap::new();
    for meter in &cfg.meter {
        if let Some(f) = meter_filter {
            if meter.serial != f {
                continue;
            }
        }
        let recs = db::month_records(conn, &meter.serial, &month)?;
        if recs.is_empty() {
            progress(&format!("ПРОПУСК {}: нет данных за {}", meter.serial, month.dir_name()));
            continue;
        }
        let coef = meter_coefficient(meter)?;
        let req = crate::export::maximums::MaximumsRequest {
            serial: &meter.serial,
            point_name: &meter.point_name,
            month,
            records: &recs,
            coef,
            interval_min: cfg.export.interval_minutes,
            allow_partial,
        };
        match export_maximums(&req, &paths.raw) {
            Ok(s) => {
                progress(&format!(
                    "OK {}: {} дней, файлы {}",
                    meter.serial,
                    s.day_count,
                    s.files.join(", ")
                ));
                combined.insert(
                    meter.serial.clone(),
                    crate::export::profile::daily_maximums(&recs, coef)?,
                );
                count += 1;
            }
            Err(e) => {
                progress(&format!("ОШИБКА {}: {:#}", meter.serial, e));
            }
        }
    }
    if combined.len() > 1 {
        let target = paths.raw.join("maximums_all.csv");
        crate::export::maximums::combined_maximums_csv(&combined, &target)?;
        progress(&format!("Создан {}", target.display()));
    }
    if count == 0 {
        anyhow::bail!(
            "Не подготовлено ни одного отчёта максимумов за {}. Проверьте наличие данных (опрос) и полноту месяца.",
            month.dir_name()
        );
    }
    Ok(count)
}

/// Карта покрытия месяца по счётчикам: (serial, Vec<(day, count)>).
pub fn coverage(
    cfg: &Config,
    conn: &rusqlite::Connection,
    month: Month,
) -> Result<Vec<(String, BTreeMap<NaiveDate, usize>)>> {
    let mut result = Vec::new();
    let serials: Vec<String> = if cfg.meter.is_empty() {
        db::known_serials(conn)?
    } else {
        cfg.meter.iter().map(|m| m.serial.clone()).collect()
    };
    for serial in serials {
        let days = db::covered_days(conn, &serial)?;
        let map: BTreeMap<NaiveDate, usize> = days
            .into_iter()
            .filter(|(d, _)| *d >= month.first_day() && *d <= month.last_day())
            .collect();
        result.push((serial, map));
    }
    Ok(result)
}