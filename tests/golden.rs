//! Интеграционные тесты на синтетических данных (без реальных показаний).
//! HTML генерируется в формате выгрузки Конфигуратора; XML сверяется
//! с ожидаемой структурой и формулами (P+ × K × интервал, 5 знаков, cp1251).

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{Datelike, NaiveDate, Timelike};
use mercury_reader::config::Config;
use mercury_reader::export::xml80020::{export_organization, export_organization_mode, XmlMode, XmlOptions};
use mercury_reader::model::{Month, ProfileRecord};
use mercury_reader::{db, import_html, ops};

fn test_config() -> Config {
    let text = include_str!("../config.example.toml");
    toml::from_str(text).expect("config parse")
}

const SERIALS: [&str; 2] = ["12345678", "87654321"];
const INN: &str = "0000000000";

/// Синтетическое значение P+ (кВт) — детерминированное, 4 знака.
fn synth_power(serial_idx: usize, day: NaiveDate, slot: u32) -> String {
    let base = 1000u32 + serial_idx as u32 * 500 + day.day() * 10 + slot;
    format!("{}.{:04}", base / 10000, base % 10000)
}

/// Генерация HTML в формате Конфигуратора (cp1251, таблица 10 колонок).
fn write_synth_html(path: &std::path::Path, serial: &str, serial_idx: usize, month: Month) {
    let mut html = String::new();
    html.push_str("<HTML><HEAD><META http-equiv=Content-Type content=\"text/html; charset=windows-1251\"></HEAD><BODY>\r\n");
    html.push_str(&format!(
        "<H1>Профили мощности за период <br>с  00:00 {} по  24:00 {}</H1>\r\n",
        month.first_day().format("%d.%m.%Y"),
        month.last_day().format("%d.%m.%Y")
    ));
    html.push_str(&format!(
        "<H2>М234 (Сетевой адрес - {}, Серийный номер - {})</H2>\r\n",
        &serial[serial.len() - 2..],
        serial
    ));
    html.push_str("<table id=\"tableGraph2\"><THEAD><TR><TH>№</TH><TH>P+, кВт</TH><TH>P-, кВт</TH><TH>Q+, квар</TH><TH>Q-, квар</TH><TH>Время</TH><TH>Дата</TH><TH>Период, мин.</TH><TH>Примечание</TH><TH>UTC(мс)</TH></TR></THEAD><TBODY>\r\n");
    let mut n = 0u32;
    let mut day = month.first_day();
    while day <= month.last_day() {
        for slot in 1..=48u32 {
            n += 1;
            let minutes = slot * 30;
            let (h, m) = if minutes >= 24 * 60 { (0, 0) } else { (minutes / 60, minutes % 60) };
            let p = synth_power(serial_idx, day, slot);
            let q = format!("0.{:04}", (slot * 7 + day.day()) % 10000);
            let ts = day.and_hms_opt(h, m, 0).unwrap();
            html.push_str(&format!(
                "<TR><TD class=style21>{}</TD><TD class=style21>{}</TD><TD class=style21>0.0000</TD><TD class=style21>{}</TD><TD class=style21>0.0000</TD><TD class=style21>{:02}:{:02}</TD><TD class=style21>{}</TD><TD class=style21>30</TD><TD class=style21>-</TD><TD class=style21>{}</TD></TR>\r\n",
                n, p, q, h, m, day.format("%d.%m.%y"), ts.and_utc().timestamp_millis()
            ));
        }
        day = day.succ_opt().unwrap();
    }
    html.push_str("</TBODY></table></BODY></HTML>\r\n");
    let (cow, _, _) = encoding_rs::WINDOWS_1251.encode(&html);
    std::fs::write(path, cow.as_ref()).unwrap();
}

fn synth_dir(month: Month) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mercury_synth_{}", month.dir_name()));
    std::fs::create_dir_all(&dir).unwrap();
    for (i, serial) in SERIALS.iter().enumerate() {
        let path = dir.join(format!("{}.html", serial));
        if !path.exists() {
            write_synth_html(&path, serial, i, month);
        }
    }
    dir
}

fn load_month(month: Month) -> BTreeMap<String, Vec<ProfileRecord>> {
    let dir = synth_dir(month);
    let mut map = BTreeMap::new();
    for serial in SERIALS {
        let recs = import_html::parse_profile_html(&dir.join(format!("{}.html", serial)), serial)
            .expect("html parse");
        map.insert(serial.to_string(), recs);
    }
    map
}

#[test]
fn synthetic_import_completeness() {
    let month = Month::parse("2026.11").unwrap();
    let data = load_month(month);
    for serial in SERIALS {
        let recs = &data[serial];
        assert_eq!(recs.len(), 30 * 48);
        // Все сутки полные
        let days = import_html::by_day(recs);
        assert_eq!(days.len(), 30);
        for (day, day_recs) in &days {
            import_html::check_day(*day, day_recs, 30).unwrap();
        }
    }
}

#[test]
fn xml_structure_and_values() {
    let cfg = test_config();
    let month = Month::parse("2026.11").unwrap();
    let data = load_month(month);
    let tmp = std::env::temp_dir().join("mercury_synth_xml");
    std::fs::create_dir_all(&tmp).unwrap();
    let opts = XmlOptions { timestamp: "20260101000000".into() };
    let summary = export_organization(&cfg, INN, &data, &tmp, &opts).unwrap();
    assert_eq!(summary.created.len(), 30);
    assert_eq!(summary.skipped.len(), 0);

    let name = format!("80020_{}_20261101_00.xml", INN);
    let raw = std::fs::read(tmp.join(&name)).unwrap();
    // Кодировка cp1251: кириллица не UTF-8
    let (text, _, had_errors) = encoding_rs::WINDOWS_1251.decode(&raw);
    assert!(!had_errors);
    assert!(text.contains("<?xml version=\"1.0\" encoding=\"windows-1251\"?>"));
    assert!(text.contains("<message class=\"80020\" version=\"2\" number=\"0\">"));
    assert!(text.contains(&format!("<inn>{}</inn>", INN)));
    assert!(text.contains("<day>20261101</day>"));
    assert!(text.contains("\r\n"));
    // Две точки учёта, по 48 периодов
    assert_eq!(text.matches("<measuringpoint ").count(), 2);
    assert_eq!(text.matches("<period ").count(), 96);
    assert!(text.contains("<period start=\"0000\" end=\"0030\">"));
    assert!(text.contains("<period start=\"2330\" end=\"0000\">"));

    // Формула: P+ × 1500 × 0.5, 5 знаков
    let day = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
    let p: rust_decimal::Decimal = synth_power(0, day, 1).parse().unwrap();
    let expected = format!("{:.5}", (p * rust_decimal::Decimal::from(1500) * rust_decimal::Decimal::new(5, 1)).round_dp(5));
    assert!(text.contains(&format!("<value>{}</value>", expected)), "нет значения {}", expected);
}

#[test]
fn import_and_export_via_db() {
    let cfg = test_config();
    let month = Month::parse("2026.11").unwrap();
    let dir = synth_dir(month);
    let conn = db::open_memory().unwrap();
    let mut log = |_msg: &str| {};
    let n = ops::import_html_dir(&cfg, &conn, &dir, &mut log).unwrap();
    assert_eq!(n, 2 * 30 * 48);

    let mut by_serial = BTreeMap::new();
    for serial in SERIALS {
        let recs = db::month_records(&conn, serial, &month).unwrap();
        assert_eq!(recs.len(), 30 * 48);
        by_serial.insert(serial.to_string(), recs);
    }
    let tmp = std::env::temp_dir().join("mercury_synth_db");
    std::fs::create_dir_all(&tmp).unwrap();
    let opts = XmlOptions { timestamp: "20260101000000".into() };
    let summary = export_organization(&cfg, INN, &by_serial, &tmp, &opts).unwrap();
    assert_eq!(summary.created.len(), 30);
    assert_eq!(summary.skipped.len(), 0);
}

#[test]
fn per_meter_xml_mode() {
    let cfg = test_config();
    let month = Month::parse("2026.11").unwrap();
    let data = load_month(month);
    let tmp = std::env::temp_dir().join("mercury_synth_permeter");
    std::fs::create_dir_all(&tmp).unwrap();
    let opts = XmlOptions { timestamp: "20260101000000".into() };
    let summary = export_organization_mode(&cfg, INN, &data, &tmp, &opts, XmlMode::PerMeter).unwrap();
    assert_eq!(summary.created.len(), 60);
    for serial in SERIALS {
        assert!(summary.created.iter().any(|f| f.ends_with(&format!("_{}.xml", serial))));
    }
    let xml = std::fs::read(tmp.join(&summary.created[0])).unwrap();
    let text = String::from_utf8_lossy(&xml);
    assert_eq!(text.matches("<measuringpoint ").count(), 1);
}

#[test]
fn incomplete_day_skipped() {
    let cfg = test_config();
    let month = Month::parse("2026.11").unwrap();
    let mut data = load_month(month);
    // Убираем один интервал у первого счётчика за 5-е число
    let recs = data.get_mut(SERIALS[0]).unwrap();
    let before = recs.len();
    recs.retain(|r| !(r.day() == NaiveDate::from_ymd_opt(2026, 11, 5).unwrap() && r.end_label() == "12:00"));
    assert_eq!(recs.len(), before - 1);

    let tmp = std::env::temp_dir().join("mercury_synth_incomplete");
    std::fs::create_dir_all(&tmp).unwrap();
    let opts = XmlOptions { timestamp: "20260101000000".into() };
    let summary = export_organization(&cfg, INN, &data, &tmp, &opts).unwrap();
    assert_eq!(summary.created.len(), 29);
    assert_eq!(summary.skipped.len(), 1);
    assert!(summary.skipped[0].1.contains(SERIALS[0]));
}

#[test]
fn zeroed_quality_intervals() {
    let cfg = test_config();
    let month = Month::parse("2026.11").unwrap();
    let mut data = load_month(month);
    let recs = data.get_mut(SERIALS[0]).unwrap();
    for r in recs.iter_mut() {
        if r.day() == NaiveDate::from_ymd_opt(2026, 11, 3).unwrap() && r.end_label() == "10:00" {
            r.quality = "1234".into();
        }
    }
    let tmp = std::env::temp_dir().join("mercury_synth_zeroed");
    std::fs::create_dir_all(&tmp).unwrap();
    let opts = XmlOptions { timestamp: "20260101000000".into() };
    let summary = export_organization(&cfg, INN, &data, &tmp, &opts).unwrap();
    assert_eq!(summary.zeroed_total, 1);
    assert_eq!(summary.created.len(), 30);
    let raw = std::fs::read(tmp.join(format!("80020_{}_20261103_00.xml", INN))).unwrap();
    let (text, _, _) = encoding_rs::WINDOWS_1251.decode(&raw);
    // Период 0930-1000 должен быть занулён
    let pos = text.find("start=\"0930\" end=\"1000\"").unwrap();
    let fragment = &text[pos..pos + 120];
    assert!(fragment.contains("<value>0.00000</value>"), "фрагмент: {}", fragment);
}

#[test]
fn maximums_formula() {
    let month = Month::parse("2026.11").unwrap();
    let data = load_month(month);
    let coef = rust_decimal::Decimal::from(1500);
    let maxima = mercury_reader::export::profile::daily_maximums(&data[SERIALS[0]], coef).unwrap();
    assert_eq!(maxima.len(), 30);
    let day = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
    // max P+ за сутки — слот 48 (монотонная синтетика)
    let p: rust_decimal::Decimal = synth_power(0, day, 48).parse().unwrap();
    let expected = format!("{:.3}", (p * coef).round_dp(3));
    assert_eq!(maxima[&day].0, expected);
}

#[test]
fn empty_db_friendly_error() {
    let cfg = test_config();
    let conn = db::open_memory().unwrap();
    let m = Month::parse("2026.11").unwrap();
    let mut log = |_msg: &str| {};
    let err = match ops::export_xml_month(&cfg, &conn, m, None, &mut log) {
        Err(e) => e,
        Ok(_) => panic!("ожидалась ошибка про отсутствие данных"),
    };
    let text = format!("{:#}", err);
    assert!(text.contains("опрос"), "ошибка должна подсказывать про опрос: {}", text);
}

#[test]
fn config_db_roundtrip() {
    let conn = db::open_memory().unwrap();
    let base = std::env::temp_dir();
    let mut cfg = test_config();
    cfg.fix_base_paths(&base);
    cfg.save_to_db(&conn).unwrap();
    let loaded = Config::load_from_db(&conn, &base).unwrap().unwrap();
    assert_eq!(loaded.meter.len(), cfg.meter.len());
    assert_eq!(loaded.organization[0].inn, INN);
    assert_eq!(loaded.connection.port, cfg.connection.port);
}