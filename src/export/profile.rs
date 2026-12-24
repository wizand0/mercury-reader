use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::Serialize;

use crate::export::{atomic_write, encode_cp1251};
use crate::model::ProfileRecord;

#[derive(Serialize)]
struct JsonProfile<'a> {
    serial: &'a str,
    month: String,
    interval_minutes: u32,
    records: Vec<JsonRecord<'a>>,
}

#[derive(Serialize)]
struct JsonRecord<'a> {
    date: String,
    time_end: String,
    period_min: u32,
    p_plus_kw: &'a str,
    p_minus_kw: Option<&'a str>,
    q_plus_kvar: Option<&'a str>,
    q_minus_kvar: Option<&'a str>,
    quality: &'a str,
    utc_ms: Option<i64>,
}

/// Экспорт профиля мощности счётчика за месяц: JSON (UTF-8) + CSV (cp1251, ';').
pub fn export_profile(
    serial: &str,
    month_label: &str,
    records: &[ProfileRecord],
    interval_min: u32,
    raw_dir: &Path,
) -> Result<Vec<String>> {
    let mut created = Vec::new();

    let json = JsonProfile {
        serial,
        month: month_label.to_string(),
        interval_minutes: interval_min,
        records: records
            .iter()
            .map(|r| JsonRecord {
                date: r.day().format("%Y-%m-%d").to_string(),
                time_end: r.end_label(),
                period_min: r.period_min,
                p_plus_kw: &r.p_plus,
                p_minus_kw: r.p_minus.as_deref(),
                q_plus_kvar: r.q_plus.as_deref(),
                q_minus_kvar: r.q_minus.as_deref(),
                quality: &r.quality,
                utc_ms: r.utc_ms,
            })
            .collect(),
    };
    let json_name = format!("{}.json", serial);
    let json_text = serde_json::to_string_pretty(&json).context("сериализация JSON")?;
    atomic_write(&raw_dir.join(&json_name), json_text.as_bytes())?;
    created.push(json_name);

    let csv_name = format!("{}.csv", serial);
    let mut csv_text = String::from(
        "Дата;Время;Период, мин;P+, кВт;P-, кВт;Q+, квар;Q-, квар;Примечание;UTC(мс)\r\n",
    );
    for r in records {
        csv_text.push_str(&format!(
            "{};{};{};{};{};{};{};{};{}\r\n",
            r.day().format("%d.%m.%Y"),
            r.end_label(),
            r.period_min,
            r.p_plus.replace('.', ","),
            r.p_minus.as_deref().unwrap_or("").replace('.', ","),
            r.q_plus.as_deref().unwrap_or("").replace('.', ","),
            r.q_minus.as_deref().unwrap_or("").replace('.', ","),
            r.quality,
            r.utc_ms.map(|v| v.to_string()).unwrap_or_default(),
        ));
    }
    atomic_write(&raw_dir.join(&csv_name), &encode_cp1251(&csv_text))?;
    created.push(csv_name);

    Ok(created)
}

/// Суточные максимумы: max(P+)×K и max(Q+)×K, 3 знака (как daily_maximums.py).
/// Недостоверные интервалы зануляются до вычисления максимума.
pub fn daily_maximums(
    records: &[ProfileRecord],
    coef: rust_decimal::Decimal,
) -> Result<BTreeMap<NaiveDate, (String, String)>> {
    let mut result = BTreeMap::new();
    for (day, recs) in crate::import_html::by_day(records) {
        let mut max_p = rust_decimal::Decimal::ZERO;
        let mut max_q = rust_decimal::Decimal::ZERO;
        for r in recs {
            let (p, q) = if r.is_valid_quality() {
                (
                    r.p_plus.parse::<rust_decimal::Decimal>()?,
                    r.q_plus.as_deref().unwrap_or("0").parse::<rust_decimal::Decimal>()?,
                )
            } else {
                (rust_decimal::Decimal::ZERO, rust_decimal::Decimal::ZERO)
            };
            if p > max_p {
                max_p = p;
            }
            if q > max_q {
                max_q = q;
            }
        }
        result.insert(
            day,
            (
                format!("{:.3}", (max_p * coef).round_dp(3)),
                format!("{:.3}", (max_q * coef).round_dp(3)),
            ),
        );
    }
    Ok(result)
}