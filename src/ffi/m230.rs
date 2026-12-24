//! FFI-обёртки M230.dll (32-битная, cdecl).
//! Сигнатуры восстановлены из AHK-кода Конфигуратора (mercury.exe).

use std::ffi::CString;
use std::os::raw::{c_char, c_int};
use std::path::Path;

use anyhow::{bail, Context, Result};
use libloading::Library;

const BUF_ARRAY: usize = 32000;
const BUF_ERR: usize = 255;
const BUF_SMALL: usize = 500;

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct CommTimeouts {
    pub read_interval_timeout: u32,
    pub read_total_timeout_multiplier: u32,
    pub read_total_timeout_constant: u32,
    pub write_total_timeout_multiplier: u32,
    pub write_total_timeout_constant: u32,
}

type FnOpen = unsafe extern "C" fn(c_int, *const c_char, *const CommTimeouts, *mut c_char) -> c_int;
type FnClose = unsafe extern "C" fn(c_int, *mut c_char) -> c_int;
type FnTest = unsafe extern "C" fn(c_int, *mut c_char) -> c_int;
type FnOpenSession = unsafe extern "C" fn(c_int, c_int, c_char, *const c_char, *mut c_char) -> c_int;
type FnCloseSession = unsafe extern "C" fn(c_int, *mut c_char) -> c_int;
type FnReadSerial = unsafe extern "C" fn(c_int, *mut c_char, *mut c_char, *mut c_char) -> c_int;
type FnReadTime = unsafe extern "C" fn(
    c_int, *mut c_char, *mut c_char, *mut c_char, *mut c_int, *mut c_char,
) -> c_int;
type FnReadCoef = unsafe extern "C" fn(c_int, *mut c_int, *mut c_int, *mut c_char) -> c_int;
type FnReadProfile = unsafe extern "C" fn(
    c_int,          // addr
    c_int,          // cType
    c_int,          // cUchet
    *const c_char,  // TimeStart "ДД.ММ.ГГГГ ЧЧ:ММ"
    *const c_char,  // TimeEnd
    *mut c_char,    // CurTimeMass
    *mut c_char,    // curDateMass
    *mut c_char,    // stWordMass
    *mut c_char,    // periodMass
    *mut c_char,    // APowerMass1 (P+)
    *mut c_char,    // APowerMass2 (P-)
    *mut c_char,    // RPowerMass1 (Q+)
    *mut c_char,    // RPowerMass2 (Q-)
    *mut c_char,    // arr25
    *mut c_char,    // outErr
) -> c_int;

pub struct M230 {
    _lib: Library,
    port: c_int,
    open: FnOpen,
    close: FnClose,
    test: FnTest,
    open_session: FnOpenSession,
    close_session: FnCloseSession,
    read_serial: FnReadSerial,
    read_time: FnReadTime,
    read_coef: FnReadCoef,
    read_profile: FnReadProfile,
    read_profile_total: FnReadProfile,
    port_open: bool,
}

/// Сырые массивы профиля из DLL (строки с разделителем ';').
pub struct RawProfile {
    pub times: String,
    pub dates: String,
    pub st_words: String,
    pub periods: String,
    pub p_plus: String,
    pub p_minus: String,
    pub q_plus: String,
    pub q_minus: String,
}

fn cstr(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let (cow, _, _) = encoding_rs::WINDOWS_1251.decode(&buf[..end]);
    cow.trim().to_string()
}

fn to_cstring(s: &str) -> Result<CString> {
    let (cow, _, _) = encoding_rs::WINDOWS_1251.encode(s);
    CString::new(cow.into_owned()).context("строка содержит нулевой байт")
}

impl M230 {
    pub fn load(dll_path: &Path, port: &str) -> Result<Self> {
        let port_num: c_int = port
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .with_context(|| format!("Не удалось определить номер порта из '{}'", port))?;
        unsafe {
            let lib = Library::new(dll_path)
                .with_context(|| format!("Не удалось загрузить {}", dll_path.display()))?;
            macro_rules! sym {
                ($name:literal, $t:ty) => {
                    *lib.get::<$t>($name).with_context(|| {
                        format!("В {} нет экспорта {}", dll_path.display(), stringify!($name))
                    })?
                };
            }
            Ok(M230 {
                open: sym!(b"_eOpen\0", FnOpen),
                close: sym!(b"_eClose\0", FnClose),
                test: sym!(b"_eTest\0", FnTest),
                open_session: sym!(b"_eOpenSession\0", FnOpenSession),
                close_session: sym!(b"_eCloseSession\0", FnCloseSession),
                read_serial: sym!(b"_eReadSerialNumberOutputDate\0", FnReadSerial),
                read_time: sym!(b"_eReadCurrentTime\0", FnReadTime),
                read_coef: sym!(b"_eReadCoefTransf\0", FnReadCoef),
                read_profile: sym!(b"_eReadSecPowerProfile2\0", FnReadProfile),
                read_profile_total: sym!(b"_eReadSecPowerProfileTotal\0", FnReadProfile),
                port: port_num,
                port_open: false,
                _lib: lib,
            })
        }
    }

    pub fn open_port(
        &mut self,
        baud: u32,
        parity: &str,
        sys_timeout_ms: u32,
        byte_timeout_ms: u32,
        multiple_timeout: u32,
    ) -> Result<()> {
        let mode = to_cstring(&format!(
            "baud={} parity={} data=8 stop=1 dtr=on rts=on",
            baud, parity
        ))?;
        let timeouts = CommTimeouts {
            read_interval_timeout: byte_timeout_ms,
            read_total_timeout_multiplier: multiple_timeout,
            read_total_timeout_constant: sys_timeout_ms,
            write_total_timeout_multiplier: 1,
            write_total_timeout_constant: 100,
        };
        let mut err = vec![0u8; BUF_ERR];
        let rc = unsafe {
            (self.open)(self.port, mode.as_ptr(), &timeouts, err.as_mut_ptr() as *mut c_char)
        };
        if rc == 0 {
            bail!("Не удалось открыть COM{}: {}", self.port, cstr(&err));
        }
        self.port_open = true;
        Ok(())
    }

    pub fn close_port(&mut self) {
        if self.port_open {
            let mut err = vec![0u8; BUF_ERR];
            unsafe {
                (self.close)(self.port, err.as_mut_ptr() as *mut c_char);
            }
            self.port_open = false;
        }
    }

    pub fn test(&self, addr: u32) -> Result<()> {
        let mut err = vec![0u8; BUF_ERR];
        let rc = unsafe { (self.test)(addr as c_int, err.as_mut_ptr() as *mut c_char) };
        if rc == 0 {
            bail!("Нет связи со счётчиком (адрес {}): {}", addr, cstr(&err));
        }
        Ok(())
    }

    pub fn open_session(&self, addr: u32, level: u8, password: &str, password_type: u32) -> Result<()> {
        let pass = to_cstring(password)?;
        let mut err = vec![0u8; BUF_ERR];
        let rc = unsafe {
            (self.open_session)(
                addr as c_int,
                password_type as c_int,
                level as c_char,
                pass.as_ptr(),
                err.as_mut_ptr() as *mut c_char,
            )
        };
        if rc == 0 {
            bail!("Не удалось открыть сессию (адрес {}): {}", addr, cstr(&err));
        }
        Ok(())
    }

    pub fn close_session(&self, addr: u32) {
        let mut err = vec![0u8; BUF_ERR];
        unsafe {
            (self.close_session)(addr as c_int, err.as_mut_ptr() as *mut c_char);
        }
    }

    /// (серийный номер, дата выпуска)
    pub fn read_serial(&self, addr: u32) -> Result<(String, String)> {
        let mut serial = vec![0u8; BUF_SMALL];
        let mut date = vec![0u8; BUF_SMALL];
        let mut err = vec![0u8; BUF_ERR];
        let rc = unsafe {
            (self.read_serial)(
                addr as c_int,
                serial.as_mut_ptr() as *mut c_char,
                date.as_mut_ptr() as *mut c_char,
                err.as_mut_ptr() as *mut c_char,
            )
        };
        if rc == 0 {
            bail!("Чтение серийного номера (адрес {}): {}", addr, cstr(&err));
        }
        Ok((cstr(&serial), cstr(&date)))
    }

    /// (время, дата, день недели, флаг сезонного времени)
    pub fn read_time(&self, addr: u32) -> Result<(String, String, String, i32)> {
        let mut time = vec![0u8; BUF_SMALL];
        let mut date = vec![0u8; BUF_SMALL];
        let mut weekday = vec![0u8; BUF_SMALL];
        let mut season: c_int = 0;
        let mut err = vec![0u8; BUF_ERR];
        let rc = unsafe {
            (self.read_time)(
                addr as c_int,
                time.as_mut_ptr() as *mut c_char,
                date.as_mut_ptr() as *mut c_char,
                weekday.as_mut_ptr() as *mut c_char,
                &mut season,
                err.as_mut_ptr() as *mut c_char,
            )
        };
        if rc == 0 {
            bail!("Чтение времени (адрес {}): {}", addr, cstr(&err));
        }
        Ok((cstr(&time), cstr(&date), cstr(&weekday), season))
    }

    /// Коэффициенты трансформации (K_U, K_I) из счётчика.
    pub fn read_coef(&self, addr: u32) -> Result<(i32, i32)> {
        let mut ku: c_int = 0;
        let mut ki: c_int = 0;
        let mut err = vec![0u8; BUF_ERR];
        let rc = unsafe {
            (self.read_coef)(addr as c_int, &mut ku, &mut ki, err.as_mut_ptr() as *mut c_char)
        };
        if rc == 0 {
            bail!("Чтение коэффициентов трансформации (адрес {}): {}", addr, cstr(&err));
        }
        Ok((ku, ki))
    }

    /// Чтение профиля мощности. `time_start`/`time_end` — «ДД.ММ.ГГГГ ЧЧ:ММ».
    /// cType/cUchet — параметры варианта чтения (подбираются, см. poll).
    pub fn read_profile(
        &self,
        addr: u32,
        c_type: i32,
        c_uchet: i32,
        time_start: &str,
        time_end: &str,
        use_total: bool,
    ) -> Result<RawProfile> {
        let ts = to_cstring(time_start)?;
        let te = to_cstring(time_end)?;
        let mut times = vec![0u8; BUF_ARRAY];
        let mut dates = vec![0u8; BUF_ARRAY];
        let mut st_words = vec![0u8; BUF_ARRAY];
        let mut periods = vec![0u8; BUF_ARRAY];
        let mut ap1 = vec![0u8; BUF_ARRAY];
        let mut ap2 = vec![0u8; BUF_ARRAY];
        let mut rp1 = vec![0u8; BUF_ARRAY];
        let mut rp2 = vec![0u8; BUF_ARRAY];
        let mut arr25 = vec![0u8; BUF_SMALL];
        let mut err = vec![0u8; BUF_ERR];
        let f = if use_total { self.read_profile_total } else { self.read_profile };
        let rc = unsafe {
            f(
                addr as c_int,
                c_type,
                c_uchet,
                ts.as_ptr(),
                te.as_ptr(),
                times.as_mut_ptr() as *mut c_char,
                dates.as_mut_ptr() as *mut c_char,
                st_words.as_mut_ptr() as *mut c_char,
                periods.as_mut_ptr() as *mut c_char,
                ap1.as_mut_ptr() as *mut c_char,
                ap2.as_mut_ptr() as *mut c_char,
                rp1.as_mut_ptr() as *mut c_char,
                rp2.as_mut_ptr() as *mut c_char,
                arr25.as_mut_ptr() as *mut c_char,
                err.as_mut_ptr() as *mut c_char,
            )
        };
        if rc == 0 {
            bail!("Чтение профиля (адрес {}): {}", addr, cstr(&err));
        }
        Ok(RawProfile {
            times: cstr(&times),
            dates: cstr(&dates),
            st_words: cstr(&st_words),
            periods: cstr(&periods),
            p_plus: cstr(&ap1),
            p_minus: cstr(&ap2),
            q_plus: cstr(&rp1),
            q_minus: cstr(&rp2),
        })
    }
}

impl Drop for M230 {
    fn drop(&mut self) {
        self.close_port();
    }
}

/// Разбор ';'/'~'-массивов DLL в записи профиля.
/// Даты из DLL — «ДД.ММ.ГГГГ»; время — конец интервала («00:00» относится
/// к концу указанных в массиве суток, как в Конфигураторе).
pub fn parse_raw_profile(
    serial: &str,
    raw: &RawProfile,
    scale_divisor: rust_decimal::Decimal,
) -> Result<Vec<crate::model::ProfileRecord>> {
    let sep = if raw.times.contains('~') { '~' } else { ';' };
    let split = |s: &str| -> Vec<String> {
        s.split(sep)
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect()
    };
    let times = split(&raw.times);
    let dates = split(&raw.dates);
    let st_words = split(&raw.st_words);
    let periods = split(&raw.periods);
    let p_plus = split(&raw.p_plus);
    let p_minus = split(&raw.p_minus);
    let q_plus = split(&raw.q_plus);
    let q_minus = split(&raw.q_minus);

    let n = times.len();
    if n == 0 {
        bail!("{}: профиль пуст", serial);
    }
    if dates.len() != n {
        bail!("{}: массивы времени ({}) и дат ({}) не совпадают", serial, n, dates.len());
    }

    let value = |arr: &[String], i: usize| -> Option<String> {
        let s = arr.get(i)?;
        if s == "-" || s.is_empty() {
            return Some("0".into());
        }
        let d: rust_decimal::Decimal = s.replace(',', ".").parse().ok()?;
        Some((d / scale_divisor).normalize().to_string())
    };

    let mut records = Vec::with_capacity(n);
    for i in 0..n {
        let time = normalize_time(&times[i]);
        let day = parse_dll_date(&dates[i])
            .with_context(|| format!("{}: дата '{}' не распознана", serial, dates[i]))?;
        let period: u32 = periods
            .get(i)
            .and_then(|p| p.parse().ok())
            .unwrap_or(30);
        let quality = st_words.get(i).cloned().unwrap_or_else(|| "-".into());
        let quality = if quality.is_empty() { "-".into() } else { quality };

        let ts_end = if time == "00:00" || time == "24:00" {
            day.succ_opt().context("дата вне диапазона")?.and_hms_opt(0, 0, 0).expect("time")
        } else {
            crate::model::end_datetime(day, &time)?
        };

        records.push(crate::model::ProfileRecord {
            serial: serial.to_string(),
            ts_end,
            period_min: period,
            p_plus: value(&p_plus, i).unwrap_or_else(|| "0".into()),
            p_minus: value(&p_minus, i),
            q_plus: value(&q_plus, i),
            q_minus: value(&q_minus, i),
            quality,
            utc_ms: Some(crate::model::utc_ms_moscow(ts_end)),
        });
    }
    Ok(records)
}

fn normalize_time(t: &str) -> String {
    // «0:30» → «00:30»
    let (h, m) = match t.split_once(':') {
        Some(x) => x,
        None => return t.to_string(),
    };
    format!("{:02}:{}", h.parse::<u32>().unwrap_or(0), m)
}

fn parse_dll_date(s: &str) -> Result<chrono::NaiveDate> {
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%d.%m.%Y") {
        return Ok(d);
    }
    chrono::NaiveDate::parse_from_str(s, "%d.%m.%y").context("дата не распознана")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_raw_semicolon() {
        let raw = RawProfile {
            times: "00:30;01:00;00:00".into(),
            dates: "01.11.2026;01.11.2026;01.11.2026".into(),
            st_words: "-;-;-".into(),
            periods: "30;30;30".into(),
            p_plus: "140,8;141,6;140,6".into(),
            p_minus: "0;0;0".into(),
            q_plus: "39,6;41,8;33,8".into(),
            q_minus: "0;0;0".into(),
        };
        let recs = parse_raw_profile("12345678", &raw, rust_decimal::Decimal::from(1000)).unwrap();
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[0].p_plus, "0.1408");
        assert_eq!(recs[0].ts_key(), "2026-11-01T00:30");
        assert_eq!(recs[2].ts_key(), "2026-11-02T00:00");
        assert_eq!(recs[2].day().to_string(), "2026-11-01");
    }

    #[test]
    fn parse_raw_missing_values() {
        let raw = RawProfile {
            times: "00:30;01:00".into(),
            dates: "01.11.2026;01.11.2026".into(),
            st_words: "-;1234".into(),
            periods: "30;30".into(),
            p_plus: "140,8;-".into(),
            p_minus: "0;-".into(),
            q_plus: "39,6;-".into(),
            q_minus: "0;-".into(),
        };
        let recs = parse_raw_profile("12345678", &raw, rust_decimal::Decimal::from(1)).unwrap();
        assert_eq!(recs[1].p_plus, "0");
        assert_eq!(recs[1].quality, "1234");
        assert!(!recs[1].is_valid_quality());
    }
}