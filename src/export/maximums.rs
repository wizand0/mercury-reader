use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;

use crate::export::profile::daily_maximums;
use crate::export::{atomic_write, encode_cp1251};
use crate::import_html::{by_day, check_day};
use crate::model::{Month, ProfileRecord};

#[derive(Serialize)]
struct JsonMaximums<'a> {
    serial: &'a str,
    point_name: &'a str,
    month: String,
    coefficient: String,
    days: Vec<JsonDay<'a>>,
}

#[derive(Serialize)]
struct JsonDay<'a> {
    date: String,
    a_plus_max_kw: &'a str,
    r_plus_max_kvar: &'a str,
}

pub struct MaximumsSummary {
    pub files: Vec<String>,
    pub day_count: usize,
}

/// Параметры экспорта максимумов одного счётчика.
pub struct MaximumsRequest<'a> {
    pub serial: &'a str,
    pub point_name: &'a str,
    pub month: Month,
    pub records: &'a [ProfileRecord],
    pub coef: Decimal,
    pub interval_min: u32,
    pub allow_partial: bool,
}

/// Экспорт суточных максимумов счётчика за месяц (CSV cp1251 + JSON).
/// Проверки как daily_maximums.py: 48 записей в сутках, полный календарный
/// месяц (снимается флагом allow_partial).
pub fn export_maximums(req: &MaximumsRequest, raw_dir: &Path) -> Result<MaximumsSummary> {
    let MaximumsRequest { serial, point_name, month, records, coef, interval_min, allow_partial } = req;
    let (serial, point_name, records, coef, interval_min, allow_partial) =
        (*serial, *point_name, *records, *coef, *interval_min, *allow_partial);
    let month = *month;
    let days = by_day(records);
    if days.is_empty() {
        bail!("{}: нет данных за {}", serial, month.dir_name());
    }
    for (day, recs) in &days {
        check_day(*day, recs, interval_min)
            .with_context(|| format!("счётчик {}", serial))?;
    }
    if !allow_partial {
        let first = *days.keys().next().expect("non-empty");
        let last = *days.keys().next_back().expect("non-empty");
        if first != month.first_day() || last != month.last_day() {
            bail!(
                "{}: профиль {} — {} не покрывает полный месяц {} (используйте --allow-partial)",
                serial,
                first.format("%d.%m.%Y"),
                last.format("%d.%m.%Y"),
                month.dir_name()
            );
        }
        if days.len() != month.days() as usize {
            bail!(
                "{}: в месяце {} дней с данными из {}",
                serial,
                days.len(),
                month.days()
            );
        }
    }

    let maxima = daily_maximums(records, coef)?;
    let mut files = Vec::new();

    let csv_name = format!("{}_maximums.csv", serial);
    let mut csv_text = String::from("Дата;A+ макс, кВт;R+ макс, кВАр\r\n");
    for (day, (p, q)) in &maxima {
        csv_text.push_str(&format!(
            "{};{};{}\r\n",
            day.format("%d.%m.%Y"),
            p.replace('.', ","),
            q.replace('.', ",")
        ));
    }
    atomic_write(&raw_dir.join(&csv_name), &encode_cp1251(&csv_text))?;
    files.push(csv_name);

    let json_name = format!("{}_maximums.json", serial);
    let day_entries: Vec<(&NaiveDate, &(String, String))> = maxima.iter().collect();
    let json = JsonMaximums {
        serial,
        point_name,
        month: month.dir_name(),
        coefficient: coef.to_string(),
        days: day_entries
            .iter()
            .map(|(d, (p, q))| JsonDay {
                date: d.format("%Y-%m-%d").to_string(),
                a_plus_max_kw: p,
                r_plus_max_kvar: q,
            })
            .collect(),
    };
    let json_text = serde_json::to_string_pretty(&json).context("сериализация JSON")?;
    atomic_write(&raw_dir.join(&json_name), json_text.as_bytes())?;
    files.push(json_name);

    Ok(MaximumsSummary { files, day_count: maxima.len() })
}

/// Сводка максимумов по всем счётчикам в один CSV (для просмотра в GUI).
pub fn combined_maximums_csv(
    entries: &BTreeMap<String, BTreeMap<NaiveDate, (String, String)>>,
    target: &Path,
) -> Result<()> {
    let mut text = String::from("Дата");
    for serial in entries.keys() {
        text.push_str(&format!(";{} A+ макс, кВт;{} R+ макс, кВАр", serial, serial));
    }
    text.push_str("\r\n");
    let all_days: std::collections::BTreeSet<NaiveDate> =
        entries.values().flat_map(|m| m.keys().copied()).collect();
    for day in all_days {
        text.push_str(&day.format("%d.%m.%Y").to_string());
        for map in entries.values() {
            match map.get(&day) {
                Some((p, q)) => {
                    text.push_str(&format!(";{};{}", p.replace('.', ","), q.replace('.', ",")));
                }
                None => text.push_str(";;"),
            }
        }
        text.push_str("\r\n");
    }
    atomic_write(target, &encode_cp1251(&text))
}