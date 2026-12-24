use anyhow::{bail, Context, Result};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Month {
    pub year: i32,
    pub month: u32,
}

impl Month {
    pub fn parse(s: &str) -> Result<Self> {
        let (y, m) = s
            .split_once('.')
            .or_else(|| s.split_once('-'))
            .with_context(|| format!("Месяц '{}' не распознан (ожидается ГГГГ.ММ)", s))?;
        let year: i32 = y.parse().context("Год в месяце не число")?;
        let month: u32 = m.parse().context("Месяц не число")?;
        if !(1..=12).contains(&month) || !(2000..=2100).contains(&year) {
            bail!("Некорректный месяц: {}", s);
        }
        Ok(Month { year, month })
    }

    pub fn from_date(d: NaiveDate) -> Self {
        Month { year: d.year(), month: d.month() }
    }

    /// Прошедший календарный месяц относительно даты.
    pub fn previous(d: NaiveDate) -> Self {
        if d.month() == 1 {
            Month { year: d.year() - 1, month: 12 }
        } else {
            Month { year: d.year(), month: d.month() - 1 }
        }
    }

    pub fn first_day(&self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, 1).expect("valid month")
    }

    pub fn next_month_first(&self) -> NaiveDate {
        let (ny, nm) = if self.month == 12 {
            (self.year + 1, 1)
        } else {
            (self.year, self.month + 1)
        };
        NaiveDate::from_ymd_opt(ny, nm, 1).expect("valid month")
    }

    pub fn last_day(&self) -> NaiveDate {
        self.next_month_first().pred_opt().expect("valid date")
    }

    pub fn days(&self) -> u32 {
        self.last_day().day()
    }

    pub fn dir_name(&self) -> String {
        format!("{:04}.{:02}", self.year, self.month)
    }
}

/// Одна запись профиля мощности. Значения — десятичные строки (кВт/квар),
/// как их отдал счётчик (до коэффициента трансформации).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub serial: String,
    /// Конец интервала (метка «00:00» относится к концу указанных суток).
    pub ts_end: NaiveDateTime,
    pub period_min: u32,
    pub p_plus: String,
    pub p_minus: Option<String>,
    pub q_plus: Option<String>,
    pub q_minus: Option<String>,
    /// '-' = норма, иначе код/текст слова состояния («несоответствие»).
    pub quality: String,
    pub utc_ms: Option<i64>,
}

impl ProfileRecord {
    /// Сутки, к которым относится интервал (как колонка «Дата» в HTML
    /// и группировка в convert_xml80020.py): «00:00» — конец предыдущих суток.
    pub fn day(&self) -> NaiveDate {
        if self.ts_end.time() == NaiveTime::from_hms_opt(0, 0, 0).expect("time") {
            self.ts_end.date().pred_opt().expect("date")
        } else {
            self.ts_end.date()
        }
    }

    /// Метка конца интервала «ЧЧ:ММ» (00:00 — конец суток).
    pub fn end_label(&self) -> String {
        self.ts_end.format("%H:%M").to_string()
    }

    pub fn is_valid_quality(&self) -> bool {
        self.quality == "-"
    }

    /// Ключ для БД: ISO 'YYYY-MM-DDTHH:MM'.
    pub fn ts_key(&self) -> String {
        self.ts_end.format("%Y-%m-%dT%H:%M").to_string()
    }
}

/// Метки конца получасовых интервалов: 00:30 … 23:30, 00:00.
pub fn end_labels(interval_min: u32) -> Vec<String> {
    let count = 24 * 60 / interval_min;
    let mut result = Vec::with_capacity(count as usize);
    let mut minutes = interval_min;
    for _ in 0..count {
        if minutes >= 24 * 60 {
            minutes = 0;
        }
        result.push(format!("{:02}:{:02}", minutes / 60, minutes % 60));
        minutes += interval_min;
    }
    result
}

/// Разбор метки «ЧЧ:ММ» + даты суток в конец интервала.
pub fn end_datetime(day: NaiveDate, label: &str) -> Result<NaiveDateTime> {
    let t = NaiveTime::parse_from_str(label, "%H:%M")
        .with_context(|| format!("Время '{}' не распознано", label))?;
    Ok(day.and_time(t))
}

/// UTC(мс) для конца интервала. Конфигуратор (AHK EnvSub) считает разницу
/// наивных дат, т.е. фактически трактует локальное время как UTC —
/// воспроизводим это поведение для совместимости с его HTML.
pub fn utc_ms_moscow(ts: NaiveDateTime) -> i64 {
    ts.and_utc().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_bounds() {
        let m = Month::parse("2026.11").unwrap();
        assert_eq!(m.first_day().to_string(), "2026-11-01");
        assert_eq!(m.last_day().to_string(), "2026-11-30");
        assert_eq!(m.days(), 30);
        let feb = Month::parse("2028-02").unwrap();
        assert_eq!(feb.days(), 29);
        let dec = Month::parse("2026.12").unwrap();
        assert_eq!(dec.last_day().to_string(), "2026-12-31");
    }

    #[test]
    fn month_invalid() {
        assert!(Month::parse("2026.13").is_err());
        assert!(Month::parse("abc").is_err());
    }

    #[test]
    fn labels_48() {
        let l = end_labels(30);
        assert_eq!(l.len(), 48);
        assert_eq!(l[0], "00:30");
        assert_eq!(l[46], "23:30");
        assert_eq!(l[47], "00:00");
        let h = end_labels(60);
        assert_eq!(h.len(), 24);
        assert_eq!(h[23], "00:00");
    }

    #[test]
    fn utc_matches_configurator() {
        // Значение из HTML Конфигуратора: 01.11.2026 00:30 → 1793493000000
        let ts = NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(0, 30, 0)
            .unwrap();
        assert_eq!(utc_ms_moscow(ts), 1793493000000);
    }
}