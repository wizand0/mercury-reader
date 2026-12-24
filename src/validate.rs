use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::import_html::{by_day, check_day};
use crate::model::ProfileRecord;

#[derive(Debug, Clone)]
pub struct DayValidation {
    pub day: NaiveDate,
    pub ok: bool,
    pub reason: Option<String>,
    /// Количество занулённых интервалов (качество ≠ '-').
    pub zeroed: usize,
}

/// Проверка суток для всех счётчиков группы (семантика convert_xml80020.py):
/// день должен присутствовать у всех, у каждого — полный набор интервалов.
pub fn validate_days(
    records_by_serial: &BTreeMap<String, Vec<ProfileRecord>>,
    interval_min: u32,
) -> Vec<DayValidation> {
    let days_by_serial: BTreeMap<&String, BTreeSet<NaiveDate>> = records_by_serial
        .iter()
        .map(|(s, recs)| (s, by_day(recs).keys().copied().collect()))
        .collect();

    let all_days: BTreeSet<NaiveDate> = days_by_serial.values().flatten().copied().collect();

    let mut result = Vec::new();
    for day in all_days {
        let mut reason = None;
        let mut zeroed = 0usize;
        for (serial, recs) in records_by_serial {
            let day_map = by_day(recs);
            match day_map.get(&day) {
                None => {
                    reason = Some(format!("нет данных счётчика {}", serial));
                    break;
                }
                Some(day_recs) => {
                    if let Err(e) = check_day(day, day_recs, interval_min) {
                        reason = Some(format!("счётчик {}: {}", serial, e));
                        break;
                    }
                    zeroed += day_recs.iter().filter(|r| !r.is_valid_quality()).count();
                }
            }
        }
        result.push(DayValidation {
            day,
            ok: reason.is_none(),
            reason,
            zeroed,
        });
    }
    result
}

/// Значение XML: P+ кВт × K × (интервал в часах), 5 знаков (как Decimal Python).
pub fn xml_value(p_plus_kw: &str, coef: Decimal, interval_min: u32) -> anyhow::Result<String> {
    let p: Decimal = p_plus_kw.parse()?;
    let hours = Decimal::from(interval_min) / Decimal::from(60);
    let mut value = p * coef * hours;
    value = value.round_dp(5);
    Ok(format!("{:.5}", value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_formula() {
        // P+ 0.1408 кВт × 1500 × 0.5 = 105.6
        assert_eq!(
            xml_value("0.1408", Decimal::from(1500), 30).unwrap(),
            "105.60000"
        );
        assert_eq!(
            xml_value("0.1416", Decimal::from(1500), 30).unwrap(),
            "106.20000"
        );
    }
}