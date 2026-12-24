//! Движок опроса счётчиков через M230.dll → SQLite.
//! Чанки по N дней (ограничение получасовок — 31 день за чтение), ретраи,
//! прогресс в процентах.

pub mod parse;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use chrono::{Datelike, NaiveDate};

use crate::config::{Config, Meter};
use crate::ffi::m230::{parse_raw_profile, M230};
use crate::model::ProfileRecord;
use crate::{db, ops};

/// Период опроса.
#[derive(Debug, Clone)]
pub enum PollPeriod {
    /// Прошедший календарный месяц (с 00:00 1-го по 24:00 последнего дня).
    PreviousMonth,
    /// Текущий календарный месяц (по сегодня).
    CurrentMonth,
    /// Всё доступное в памяти счётчика (кольцевой буфер получасовок).
    AllTime,
    /// Явно заданный диапазон дат включительно.
    Range(NaiveDate, NaiveDate),
}

impl PollPeriod {
    pub fn resolve(&self, today: NaiveDate) -> (NaiveDate, NaiveDate) {
        match self {
            PollPeriod::PreviousMonth => {
                let m = crate::model::Month::previous(today);
                (m.first_day(), m.last_day())
            }
            PollPeriod::CurrentMonth => {
                let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).expect("date");
                (first, today)
            }
            PollPeriod::AllTime => {
                // Глубина журнала получасовок М234 — до ~128 суток;
                // берём с запасом 120 дней, пустые интервалы отбрасываются.
                (today - chrono::Duration::days(120), today)
            }
            PollPeriod::Range(from, to) => (*from, *to),
        }
    }
}

pub struct PollProgress<'a> {
    pub log: &'a mut dyn FnMut(&str),
    /// percent 0..100, текст стадии
    pub progress: &'a mut dyn FnMut(u32, &str),
    pub cancel: Arc<AtomicBool>,
}

pub struct PollSummary {
    pub records_total: usize,
    pub meters_ok: usize,
    pub meters_failed: usize,
    pub chunks_ok: usize,
    pub chunks_failed: usize,
}

struct Chunk {
    from: NaiveDate,
    to: NaiveDate,
}

fn chunks(from: NaiveDate, to: NaiveDate, chunk_days: u32) -> Vec<Chunk> {
    let mut result = Vec::new();
    let mut start = from;
    while start <= to {
        let end = (start + chrono::Duration::days(chunk_days as i64 - 1)).min(to);
        result.push(Chunk { from: start, to: end });
        start = end + chrono::Duration::days(1);
    }
    result
}

fn fmt_dt(d: NaiveDate, hour: u32, min: u32) -> String {
    format!("{} {:02}:{:02}", d.format("%d.%m.%Y"), hour, min)
}

/// Опрос всех (или одного) счётчиков из конфига.
pub fn poll(
    cfg: &Config,
    period: &PollPeriod,
    meter_filter: Option<&str>,
    p: &mut PollProgress,
) -> Result<PollSummary> {
    let today = chrono::Local::now().date_naive();
    let (from, to) = period.resolve(today);
    if from > to {
        bail!("Начало периода {} позже конца {}", from, to);
    }

    let meters: Vec<&Meter> = cfg
        .meter
        .iter()
        .filter(|m| meter_filter.map(|f| m.serial == f).unwrap_or(true))
        .collect();
    if meters.is_empty() {
        bail!("В конфигурации нет счётчиков для опроса");
    }
    if cfg.connection.port.trim().is_empty() {
        bail!("COM-порт не настроен: подключите ИК-головку, нажмите «Обновить», выберите порт и «Сохранить подключение»");
    }

    let conn = db::open(&cfg.database.path)?;
    let mut dll = M230::load(&cfg.connection.dll_path, &cfg.connection.port)
        .context("Загрузка M230.dll")?;
    dll.open_port(
        cfg.connection.baud,
        &cfg.connection.parity,
        cfg.connection.sys_timeout_ms,
        cfg.connection.byte_timeout_ms,
        cfg.connection.multiple_timeout,
    )?;
    (p.log)(&format!(
        "Порт {} открыт ({} бод). Период: {} — {}",
        cfg.connection.port,
        cfg.connection.baud,
        from.format("%d.%m.%Y"),
        to.format("%d.%m.%Y")
    ));

    let chunk_days = cfg.connection.chunk_days.clamp(1, 30);
    let plan = chunks(from, to, chunk_days);
    let total_steps = (plan.len() * meters.len()).max(1) as u32;
    let mut step = 0u32;
    let mut summary = PollSummary {
        records_total: 0,
        meters_ok: 0,
        meters_failed: 0,
        chunks_ok: 0,
        chunks_failed: 0,
    };

    for meter in &meters {
        if p.cancel.load(Ordering::Relaxed) {
            (p.log)("Опрос отменён пользователем");
            break;
        }
        let addr = meter.network_address;
        let stage = format!("Счётчик {}", meter.serial);
        (p.progress)(step * 100 / total_steps, &stage);
        (p.log)(&format!("--- {} (адрес {}) ---", meter.point_name, addr));

        let meter_result = (|| -> Result<usize> {
            dll.test(addr)?;
            dll.open_session(addr, meter.session_level, &meter.password, meter.password_type)?;

            match dll.read_serial(addr) {
                Ok((serial, date)) => {
                    if !serial.contains(&meter.serial) && !meter.serial.contains(&serial) {
                        dll.close_session(addr);
                        bail!(
                            "серийный номер счётчика {} не совпадает с конфигом {}",
                            serial,
                            meter.serial
                        );
                    }
                    (p.log)(&format!("Серийный номер: {}, дата выпуска: {}", serial, date));
                }
                Err(e) => (p.log)(&format!("Предупреждение: серийный номер не прочитан: {:#}", e)),
            }
            match dll.read_time(addr) {
                Ok((time, date, _, season)) => {
                    (p.log)(&format!("Время счётчика: {} {} (сезонный флаг {})", time, date, season));
                    if let (Ok(t), Ok(d)) = (
                        chrono::NaiveTime::parse_from_str(time.trim(), "%H:%M:%S"),
                        chrono::NaiveDate::parse_from_str(date.trim(), "%d.%m.%y"),
                    ) {
                        let now = chrono::Local::now();
                        let meter_dt = d.and_time(t);
                        let drift = (now.naive_local() - meter_dt).num_minutes().abs();
                        if drift > 15 {
                            (p.log)(&format!(
                                "ВНИМАНИЕ: расхождение часов счётчика с ПК ~{} мин",
                                drift
                            ));
                        }
                    }
                }
                Err(e) => (p.log)(&format!("Предупреждение: время не прочитано: {:#}", e)),
            }

            let mut meter_records = 0usize;
            let mut ok_chunks = 0usize;
            let mut fail_chunks = 0usize;
            for chunk in &plan {
                if p.cancel.load(Ordering::Relaxed) {
                    break;
                }
                step += 1;
                let percent = step * 100 / total_steps;
                (p.progress)(
                    percent,
                    &format!("{}: {} — {}", meter.serial, chunk.from.format("%d.%m"), chunk.to.format("%d.%m")),
                );

                let ts = fmt_dt(chunk.from, 0, 0);
                let te = fmt_dt(chunk.to, 24, 0);
                let mut chunk_result: Result<Vec<ProfileRecord>> = Err(anyhow::anyhow!("нет попыток"));
                for attempt in 1..=cfg.connection.retries.max(1) {
                    if p.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    chunk_result = dll
                        .read_profile(addr, 0, 1, &ts, &te, false)
                        .and_then(|raw| parse_raw_profile(&meter.serial, &raw, rust_decimal::Decimal::from(1000)));
                    match &chunk_result {
                        Ok(recs) if !recs.is_empty() => break,
                        Ok(_) => {
                            chunk_result = Err(anyhow::anyhow!("пустой ответ"));
                        }
                        Err(_) => {}
                    }
                    if attempt < cfg.connection.retries.max(1) {
                        (p.log)(&format!(
                            "Повтор {}/{}: {} — {}",
                            attempt + 1,
                            cfg.connection.retries.max(1),
                            ts,
                            te
                        ));
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                }

                match chunk_result {
                    Ok(recs) => {
                        let recs = filter_range(recs, chunk.from, chunk.to);
                        let n = recs.len();
                        if n > 0 {
                            let polled_at = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
                            db::upsert_records(&conn, &recs, &polled_at)?;
                        }
                        meter_records += n;
                        ok_chunks += 1;
                        (p.log)(&format!(
                            "{} — {}: {} записей",
                            chunk.from.format("%d.%m.%Y"),
                            chunk.to.format("%d.%m.%Y"),
                            n
                        ));
                    }
                    Err(e) => {
                        fail_chunks += 1;
                        (p.log)(&format!(
                            "ОШИБКА {} — {}: {:#}",
                            chunk.from.format("%d.%m.%Y"),
                            chunk.to.format("%d.%m.%Y"),
                            e
                        ));
                    }
                }
            }
            dll.close_session(addr);
            let _ = db::log_poll(
                &conn,
                &meter.serial,
                &from.format("%Y-%m-%d").to_string(),
                &to.format("%Y-%m-%d").to_string(),
                ok_chunks,
                fail_chunks,
                &format!("записей: {}", meter_records),
            );
            summary.chunks_ok += ok_chunks;
            summary.chunks_failed += fail_chunks;
            if fail_chunks > 0 && ok_chunks == 0 {
                bail!("все чанки завершились ошибкой");
            }
            Ok(meter_records)
        })();

        match meter_result {
            Ok(n) => {
                summary.records_total += n;
                summary.meters_ok += 1;
                (p.log)(&format!("{}: итого {} записей в БД", meter.serial, n));
            }
            Err(e) => {
                summary.meters_failed += 1;
                // пропускаем оставшиеся шаги этого счётчика в прогрессе
                step = (step + plan.len() as u32).min(total_steps);
                (p.log)(&format!("ОШИБКА {}: {:#}", meter.serial, e));
            }
        }
    }

    dll.close_port();
    (p.progress)(100, "Опрос завершён");
    Ok(summary)
}

/// Оставляем только интервалы внутри запрошенного диапазона
/// (DLL может вернуть больше, чем просили).
fn filter_range(recs: Vec<ProfileRecord>, from: NaiveDate, to: NaiveDate) -> Vec<ProfileRecord> {
    recs.into_iter()
        .filter(|r| {
            let d = r.day();
            d >= from && d <= to
        })
        .collect()
}

/// Публичная обёртка для GUI/CLI: опрос + сводка одной строкой.
pub fn poll_with_summary_line(
    cfg: &Config,
    period: &PollPeriod,
    meter_filter: Option<&str>,
    p: &mut PollProgress,
) -> Result<String> {
    let s = poll(cfg, period, meter_filter, p)?;
    if s.meters_ok == 0 {
        bail!("Опрос не удался ни для одного счётчика (ошибок: {})", s.meters_failed);
    }
    Ok(format!(
        "Опрос завершён: {} записей; счётчиков ОК {}, с ошибками {}; чанков ОК {}, ошибок {}",
        s.records_total, s.meters_ok, s.meters_failed, s.chunks_ok, s.chunks_failed
    ))
}

/// Экспорт всех отчётов за месяц после опроса (используется GUI).
pub fn export_month_all(cfg: &Config, month: crate::model::Month, log: &mut dyn FnMut(&str)) -> Result<String> {
    let conn = db::open(&cfg.database.path)?;
    let s = ops::export_xml_month(cfg, &conn, month, None, log)?;
    let pr = ops::export_profiles_month(cfg, &conn, month, None, log)?;
    let mx = ops::export_maximums_month(cfg, &conn, month, None, true, log)?;
    Ok(format!(
        "Отчёты: XML {} (пропущено дней {}), профили {}, максимумы {}",
        s.created, s.skipped, pr, mx
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn period_resolve() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let (f, t) = PollPeriod::CurrentMonth.resolve(today);
        assert_eq!(f.to_string(), "2026-12-01");
        assert_eq!(t, today);
        let (f, t) = PollPeriod::PreviousMonth.resolve(today);
        assert_eq!(f.to_string(), "2026-11-01");
        assert_eq!(t.to_string(), "2026-11-30");
        let jan = NaiveDate::from_ymd_opt(2027, 1, 5).unwrap();
        let (f, t) = PollPeriod::PreviousMonth.resolve(jan);
        assert_eq!(f.to_string(), "2026-12-01");
        assert_eq!(t.to_string(), "2026-12-31");
        let (f, _) = PollPeriod::AllTime.resolve(today);
        assert!(f < today);
    }

    #[test]
    fn chunking() {
        let from = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let c = chunks(from, to, 5);
        assert_eq!(c.len(), 6);
        assert_eq!(c[0].from, from);
        assert_eq!(c[5].to, to);
        let c31 = chunks(from, to, 31);
        assert_eq!(c31.len(), 1);
    }
}