use anyhow::Result;
use rusqlite::Connection;

pub const SCHEMA_VERSION: u32 = 2;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS meter (
  serial TEXT PRIMARY KEY,
  network_address INTEGER NOT NULL,
  inn TEXT NOT NULL,
  org_name TEXT NOT NULL,
  point_code TEXT NOT NULL,
  point_name TEXT NOT NULL,
  channel_code TEXT NOT NULL DEFAULT '01',
  channel_desc TEXT NOT NULL,
  model TEXT NOT NULL,
  coef TEXT NOT NULL,
  interval_min INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS reading (
  serial TEXT NOT NULL,
  ts_end TEXT NOT NULL,
  period_min INTEGER NOT NULL,
  p_plus TEXT NOT NULL,
  p_minus TEXT,
  q_plus TEXT,
  q_minus TEXT,
  quality TEXT NOT NULL,
  utc_ms INTEGER,
  polled_at TEXT NOT NULL,
  PRIMARY KEY (serial, ts_end, period_min)
);

CREATE INDEX IF NOT EXISTS idx_reading_serial_ts ON reading (serial, ts_end);

CREATE TABLE IF NOT EXISTS poll_log (
  id INTEGER PRIMARY KEY,
  started_at TEXT NOT NULL,
  serial TEXT NOT NULL,
  range_from TEXT NOT NULL,
  range_to TEXT NOT NULL,
  chunks_ok INTEGER NOT NULL DEFAULT 0,
  chunks_fail INTEGER NOT NULL DEFAULT 0,
  message TEXT
);
"#;

pub fn open(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn open_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA_V1)?;
    }
    if version < 2 {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
    }
    if version < SCHEMA_VERSION {
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT value FROM settings WHERE key = ?1")?;
    let mut rows = stmt.query([key])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

use crate::model::ProfileRecord;
use chrono::{NaiveDate, NaiveDateTime};

/// Идемпотентная запись показаний (INSERT OR REPLACE).
pub fn upsert_records(conn: &Connection, records: &[ProfileRecord], polled_at: &str) -> Result<usize> {
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT OR REPLACE INTO reading
             (serial, ts_end, period_min, p_plus, p_minus, q_plus, q_minus, quality, utc_ms, polled_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for r in records {
            stmt.execute(rusqlite::params![
                r.serial,
                r.ts_key(),
                r.period_min,
                r.p_plus,
                r.p_minus,
                r.q_plus,
                r.q_minus,
                r.quality,
                r.utc_ms,
                polled_at,
            ])?;
        }
    }
    tx.commit()?;
    Ok(records.len())
}

/// Все записи счётчика за месяц.
pub fn month_records(
    conn: &Connection,
    serial: &str,
    month: &crate::model::Month,
) -> Result<Vec<ProfileRecord>> {
    // Метка 00:00 первых суток месяца относится к концу 1-го дня,
    // а 00:00 первого дня следующего месяца — к концу последних суток.
    let from = month.first_day().and_hms_opt(0, 0, 0).expect("time");
    let to = month.next_month_first().and_hms_opt(0, 0, 0).expect("time");
    let mut stmt = conn.prepare(
        "SELECT serial, ts_end, period_min, p_plus, p_minus, q_plus, q_minus, quality, utc_ms
         FROM reading WHERE serial = ?1 AND ts_end >= ?2 AND ts_end <= ?3
         ORDER BY ts_end",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![serial, from.format("%Y-%m-%dT%H:%M").to_string(), to.format("%Y-%m-%dT%H:%M").to_string()],
        |row| {
            let serial: String = row.get(0)?;
            let ts: String = row.get(1)?;
            Ok((
                serial,
                ts,
                row.get::<_, u32>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<i64>>(8)?,
            ))
        },
    )?;
    let mut result = Vec::new();
    for row in rows {
        let (serial, ts, period_min, p_plus, p_minus, q_plus, q_minus, quality, utc_ms) = row?;
        let ts_end = NaiveDateTime::parse_from_str(&ts, "%Y-%m-%dT%H:%M")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        result.push(ProfileRecord {
            serial,
            ts_end,
            period_min,
            p_plus,
            p_minus,
            q_plus,
            q_minus,
            quality,
            utc_ms,
        });
    }
    Ok(result)
}

/// Список счётчиков, имеющих данные в БД.
pub fn known_serials(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT serial FROM reading ORDER BY serial")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Даты с данными по счётчику (для карты покрытия).
/// Сутки определяются как ProfileRecord::day(): «00:00» — конец предыдущих суток.
pub fn covered_days(conn: &Connection, serial: &str) -> Result<Vec<(NaiveDate, usize)>> {
    let mut stmt = conn.prepare(
        "SELECT ts_end FROM reading WHERE serial = ?1 ORDER BY ts_end",
    )?;
    let rows = stmt.query_map([serial], |r| r.get::<_, String>(0))?;
    let mut counts: std::collections::BTreeMap<NaiveDate, usize> = std::collections::BTreeMap::new();
    for row in rows {
        let ts = row?;
        let dt = NaiveDateTime::parse_from_str(&ts, "%Y-%m-%dT%H:%M")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let day = if dt.time() == chrono::NaiveTime::from_hms_opt(0, 0, 0).expect("time") {
            dt.date().pred_opt().expect("date")
        } else {
            dt.date()
        };
        *counts.entry(day).or_insert(0) += 1;
    }
    Ok(counts.into_iter().collect())
}

pub fn log_poll(
    conn: &Connection,
    serial: &str,
    range_from: &str,
    range_to: &str,
    chunks_ok: usize,
    chunks_fail: usize,
    message: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO poll_log (started_at, serial, range_from, range_to, chunks_ok, chunks_fail, message)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            serial,
            range_from,
            range_to,
            chunks_ok as i64,
            chunks_fail as i64,
            message,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_created() {
        let conn = open_memory().unwrap();
        let v: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('meter','reading','poll_log')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn reading_upsert_idempotent() {
        let conn = open_memory().unwrap();
        let sql = "INSERT OR REPLACE INTO reading (serial, ts_end, period_min, p_plus, quality, polled_at)
                   VALUES ('12345678', '2026-11-01T00:30', 30, '0.1408', '-', '2026-12-01T10:00:00')";
        conn.execute(sql, []).unwrap();
        conn.execute(sql, []).unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM reading", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }
}