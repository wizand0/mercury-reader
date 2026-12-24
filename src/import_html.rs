use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::NaiveDate;

use crate::model::{end_labels, ProfileRecord};

/// Разбор HTML-профиля Конфигуратора (М234): таблица из 10 колонок
/// №, P+ кВт, P- кВт, Q+ квар, Q- квар, Время, Дата, Период мин., Примечание, UTC(мс).
pub fn parse_profile_html(path: &Path, expected_serial: &str) -> Result<Vec<ProfileRecord>> {
    let raw = std::fs::read(path)
        .with_context(|| format!("Не удалось прочитать {}", path.display()))?;
    let text = decode_cp1251(&raw);

    let serials = extract_serials(&text);
    if serials.is_empty() {
        bail!("{}: не найден серийный номер в заголовке HTML", path.display());
    }
    if !serials.iter().any(|s| s == expected_serial) {
        bail!(
            "{}: внутри HTML серийный номер {}, ожидался {}",
            path.display(),
            serials.join(", "),
            expected_serial
        );
    }

    let rows = extract_rows(&text);
    let mut records = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for cells in rows {
        if cells.len() != 10 || !is_digits(&cells[0]) {
            continue;
        }
        let p_plus = normalize_decimal(&cells[1]);
        let p_minus = normalize_decimal(&cells[2]);
        let q_plus = normalize_decimal(&cells[3]);
        let q_minus = normalize_decimal(&cells[4]);
        let end_label = cells[5].clone();
        let day = parse_date(&cells[6])
            .with_context(|| format!("{}: строка № {}: дата '{}'", path.display(), cells[0], cells[6]))?;
        let period: u32 = cells[7]
            .parse()
            .with_context(|| format!("{}: строка № {}: период '{}'", path.display(), cells[0], cells[7]))?;
        let quality = cells[8].clone();
        let utc_ms: Option<i64> = cells[9].parse().ok();

        validate_decimal(&p_plus)
            .with_context(|| format!("{}: строка № {}: P+ '{}'", path.display(), cells[0], cells[1]))?;

        // Как в convert_xml80020.py: ключ = (дата из колонки «Дата», время).
        // «00:00» с датой D — конец суток D; храним ts_end = D+1 00:00,
        // а day() для таких записей возвращает D.
        let ts_end = if end_label == "00:00" {
            day.succ_opt().context("дата вне диапазона")?.and_hms_opt(0, 0, 0).expect("time")
        } else {
            crate::model::end_datetime(day, &end_label)?
        };
        let key = (ts_end, period);
        if !seen.insert(key) {
            bail!("{}: повторная запись за {} {}", path.display(), day.format("%d.%m.%Y"), end_label);
        }

        records.push(ProfileRecord {
            serial: expected_serial.to_string(),
            ts_end,
            period_min: period,
            p_plus,
            p_minus: Some(p_minus),
            q_plus: Some(q_plus),
            q_minus: Some(q_minus),
            quality,
            utc_ms,
        });
    }

    if records.is_empty() {
        bail!("{}: в HTML не найдены строки профиля", path.display());
    }
    records.sort_by_key(|r| r.ts_end);
    Ok(records)
}

pub fn decode_cp1251(raw: &[u8]) -> String {
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&raw[3..]).into_owned();
    }
    let (cow, _, had_errors) = encoding_rs::WINDOWS_1251.decode(raw);
    if had_errors {
        if let Ok(s) = std::str::from_utf8(raw) {
            return s.to_string();
        }
    }
    cow.into_owned()
}

fn extract_serials(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let lower = text.to_lowercase();
    let needle = "серийный номер";
    let mut pos = 0;
    while let Some(i) = lower[pos..].find(needle) {
        let start = pos + i + needle.len();
        let rest = &text[start..];
        let rest_trim = rest.trim_start();
        let after_dash = rest_trim.strip_prefix('-').unwrap_or(rest_trim);
        let digits: String = after_dash
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            result.push(digits);
        }
        pos = start;
    }
    result
}

/// Извлекает строки <TR> с ячейками <TD> (упрощённый разбор, теги в верхнем
/// регистре как в выгрузках Конфигуратора; регистр игнорируется).
fn extract_rows(text: &str) -> Vec<Vec<String>> {
    let lower = text.to_lowercase();
    let mut rows = Vec::new();
    let mut pos = 0;
    while let Some(tr_start) = lower[pos..].find("<tr") {
        let tr_start = pos + tr_start;
        let Some(tr_end) = lower[tr_start..].find("</tr>") else { break };
        let tr_end = tr_start + tr_end;
        let tr_body = &text[tr_start..tr_end];
        let tr_lower = &lower[tr_start..tr_end];
        let mut cells = Vec::new();
        let mut cpos = 0;
        while let Some(td_start) = tr_lower[cpos..].find("<td") {
            let td_start = cpos + td_start;
            let Some(gt) = tr_lower[td_start..].find('>') else { break };
            let content_start = td_start + gt + 1;
            let Some(td_end_rel) = tr_lower[content_start..].find("</td>") else { break };
            let content = &tr_body[content_start..content_start + td_end_rel];
            cells.push(normalize_ws(&strip_tags(content)));
            cpos = content_start + td_end_rel + 5;
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
        pos = tr_end + 5;
    }
    rows
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn normalize_decimal(s: &str) -> String {
    s.trim().replace(',', ".")
}

fn validate_decimal(s: &str) -> Result<()> {
    let d: rust_decimal::Decimal = s.parse().context("не число")?;
    if d < rust_decimal::Decimal::ZERO {
        bail!("отрицательное значение");
    }
    Ok(())
}

fn parse_date(s: &str) -> Result<NaiveDate> {
    if let Ok(d) = NaiveDate::parse_from_str(s, "%d.%m.%y") {
        return Ok(d);
    }
    NaiveDate::parse_from_str(s, "%d.%m.%Y").context("дата не распознана")
}

/// Группировка записей по суткам.
pub fn by_day(records: &[ProfileRecord]) -> BTreeMap<NaiveDate, Vec<&ProfileRecord>> {
    let mut map: BTreeMap<NaiveDate, Vec<&ProfileRecord>> = BTreeMap::new();
    for r in records {
        map.entry(r.day()).or_default().push(r);
    }
    map
}

/// Проверка полноты суток: ровно N интервалов с ожидаемыми метками.
pub fn check_day(day: NaiveDate, records: &[&ProfileRecord], interval_min: u32) -> Result<()> {
    let expected = end_labels(interval_min);
    if records.len() != expected.len() {
        bail!(
            "{}: найдено {} интервалов вместо {}",
            day.format("%d.%m.%Y"),
            records.len(),
            expected.len()
        );
    }
    let owned: std::collections::HashSet<String> =
        records.iter().map(|r| r.end_label()).collect();
    let missing: Vec<&String> = expected.iter().filter(|e| !owned.contains(*e)).collect();
    let extra: Vec<&String> = owned.iter().filter(|e| !expected.contains(e)).collect();
    if !missing.is_empty() || !extra.is_empty() {
        let mut details = Vec::new();
        if !missing.is_empty() {
            details.push(format!(
                "нет времени {}",
                missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        if !extra.is_empty() {
            details.push(format!(
                "лишнее время {}",
                extra.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        bail!("{}: {}", day.format("%d.%m.%Y"), details.join("; "));
    }
    for r in records {
        if r.period_min != interval_min {
            bail!(
                "{} {}: период {} мин., ожидалось {}",
                day.format("%d.%m.%Y"),
                r.end_label(),
                r.period_min,
                interval_min
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_extraction() {
        let html = "<TABLE><TR><TD class=x>1</TD><TD>0,1408</TD><TD>0,0</TD><TD>0,03</TD><TD>0,0</TD><TD>00:30</TD><TD>01.11.26</TD><TD>30</TD><TD>-</TD><TD>1793493000000</TD></TR></TABLE>";
        let rows = extract_rows(html);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].len(), 10);
        assert_eq!(rows[0][1], "0,1408");
        assert_eq!(rows[0][6], "01.11.26");
    }

    #[test]
    fn serial_extraction() {
        let html = "<H2>М234 (Сетевой адрес - 52, Серийный номер - 12345678)</H2>";
        assert_eq!(extract_serials(html), vec!["12345678".to_string()]);
    }
}