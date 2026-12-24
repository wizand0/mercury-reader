use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::config::{Config, Meter};
use crate::export::{atomic_write, encode_cp1251};
use crate::import_html::by_day;
use crate::model::{end_labels, ProfileRecord};
use crate::validate::{validate_days, xml_value};

pub struct XmlOptions {
    pub timestamp: String,
}

impl Default for XmlOptions {
    fn default() -> Self {
        XmlOptions {
            timestamp: chrono::Local::now().format("%Y%m%d%H%M%S").to_string(),
        }
    }
}

pub struct XmlExportSummary {
    pub created: Vec<String>,
    pub skipped: Vec<(NaiveDate, String)>,
    pub zeroed_total: usize,
}

/// Режим группировки: общий XML на ИНН (все точки внутри) или
/// отдельный XML на каждый счётчик.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlMode {
    Combined,
    PerMeter,
}

/// Формирование XML 80020 за все валидные сутки для одной организации (ИНН).
/// Порядок точек учёта — как в конфиге (в Python-эталоне: порядок METERS).
pub fn export_organization(
    cfg: &Config,
    inn: &str,
    records_by_serial: &BTreeMap<String, Vec<ProfileRecord>>,
    out_dir: &Path,
    opts: &XmlOptions,
) -> Result<XmlExportSummary> {
    export_organization_mode(cfg, inn, records_by_serial, out_dir, opts, XmlMode::Combined)
}

pub fn export_organization_mode(
    cfg: &Config,
    inn: &str,
    records_by_serial: &BTreeMap<String, Vec<ProfileRecord>>,
    out_dir: &Path,
    opts: &XmlOptions,
    mode: XmlMode,
) -> Result<XmlExportSummary> {
    let org = cfg
        .organization(inn)
        .with_context(|| format!("ИНН {} не найден в настройках", inn))?;
    let meters: Vec<&Meter> = cfg.meter.iter().filter(|m| m.inn == inn).collect();
    let interval = cfg.export.interval_minutes;
    let labels = end_labels(interval);

    let groups: Vec<Vec<&Meter>> = match mode {
        XmlMode::Combined => vec![meters.clone()],
        XmlMode::PerMeter => meters.iter().map(|m| vec![*m]).collect(),
    };

    let mut summary = XmlExportSummary {
        created: Vec::new(),
        skipped: Vec::new(),
        zeroed_total: 0,
    };

    for (group_idx, group) in groups.iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        let group_serials: std::collections::BTreeSet<&String> =
            group.iter().map(|m| &m.serial).collect();
        let group_records: BTreeMap<String, Vec<ProfileRecord>> = records_by_serial
            .iter()
            .filter(|(s, _)| group_serials.contains(s))
            .map(|(s, r)| (s.clone(), r.clone()))
            .collect();
        let validations = validate_days(&group_records, interval);

        for v in &validations {
            if !v.ok {
                summary.skipped.push((v.day, v.reason.clone().unwrap_or_default()));
                continue;
            }
            summary.zeroed_total += v.zeroed;

            let mut lines: Vec<String> = vec![
                "<?xml version=\"1.0\" encoding=\"windows-1251\"?>".into(),
                "<message class=\"80020\" version=\"2\" number=\"0\">".into(),
                "<datetime>".into(),
                format!("<timestamp>{}</timestamp>", opts.timestamp),
                "<daylightsavingtime>1</daylightsavingtime>".into(),
                format!("<day>{}</day>", v.day.format("%Y%m%d")),
                "</datetime>".into(),
                "<sender>".into(),
                format!("<inn>{}</inn>", org.inn),
                format!("<name>{}</name>", escape_xml(&org.name)),
                "</sender>".into(),
                "<area>".into(),
                format!("<inn>{}</inn>", org.inn),
                format!("<name>{}</name>", escape_xml(&org.name)),
            ];

            for meter in group {
                let recs = group_records
                    .get(&meter.serial)
                    .with_context(|| format!("нет данных счётчика {}", meter.serial))?;
                let day_map = by_day(recs);
                let day_recs = day_map.get(&v.day).expect("validated day");
                let by_label: BTreeMap<String, &ProfileRecord> =
                    day_recs.iter().map(|r| (r.end_label(), *r)).collect();

                let point_code = format!("{}{}", org.point_code_prefix, meter.serial);
                let channel_desc = format!("(A+) на {}", meter.point_name);
                let coef = meter_coefficient(meter)?;

                lines.push(format!(
                    "<measuringpoint code=\"{}\" name=\"{}\">",
                    point_code,
                    escape_xml(&meter.point_name)
                ));
                lines.push(format!(
                    "<measuringchannel code=\"01\" desc=\"{}\">",
                    escape_xml(&channel_desc)
                ));

                for label in &labels {
                    let r = by_label.get(label).expect("validated label");
                    let (start, end) = period_bounds(label, interval);
                    // Зануление недостоверных интервалов — как в Конфигураторе.
                    let p = if r.is_valid_quality() { r.p_plus.as_str() } else { "0" };
                    let value = xml_value(p, coef, interval)?;
                    lines.push(format!("<period start=\"{}\" end=\"{}\">", start, end));
                    lines.push(format!("<value>{}</value>", value));
                    lines.push("</period>".into());
                }

                lines.push("</measuringchannel>".into());
                lines.push("</measuringpoint>".into());
            }

            lines.push("</area>".into());
            lines.push("</message>".into());

            let xml_text = lines.join("\r\n") + "\r\n";
            let filename = match mode {
                XmlMode::Combined => {
                    format!("80020_{}_{}_00.xml", org.inn, v.day.format("%Y%m%d"))
                }
                XmlMode::PerMeter => format!(
                    "80020_{}_{}_{}.xml",
                    org.inn,
                    v.day.format("%Y%m%d"),
                    group.first().map(|m| m.serial.as_str()).unwrap_or("00")
                ),
            };
            let target = out_dir.join(&filename);
            atomic_write(&target, &encode_cp1251(&xml_text))?;
            summary.created.push(filename);
        }
        let _ = group_idx;
    }

    Ok(summary)
}

pub fn meter_coefficient(meter: &Meter) -> Result<Decimal> {
    match &meter.transformation_coefficient {
        crate::config::Coefficient::Value(v) => Ok(Decimal::from(*v)),
        crate::config::Coefficient::Auto(_) => anyhow::bail!(
            "счётчик {}: коэффициент 'auto' требует чтения со счётчика (этап 2); укажите число в конфиге",
            meter.serial
        ),
    }
}

/// Границы периода «ЧЧММ»: конец минус интервал; для 00:00 → 2330–0000.
fn period_bounds(end_label: &str, interval_min: u32) -> (String, String) {
    let (h, m) = end_label.split_once(':').expect("label HH:MM");
    let end_min: u32 = h.parse::<u32>().unwrap() * 60 + m.parse::<u32>().unwrap();
    let start_min = (end_min + 24 * 60 - interval_min) % (24 * 60);
    (
        format!("{:02}{:02}", start_min / 60, start_min % 60),
        format!("{:02}{:02}", end_min / 60, end_min % 60),
    )
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds() {
        assert_eq!(period_bounds("00:30", 30), ("0000".into(), "0030".into()));
        assert_eq!(period_bounds("00:00", 30), ("2330".into(), "0000".into()));
        assert_eq!(period_bounds("01:00", 60), ("0000".into(), "0100".into()));
        assert_eq!(period_bounds("00:00", 60), ("2300".into(), "0000".into()));
    }
}