//! Вспомогательный разбор строк DLL (используется ffi::m230 и тестами).

/// «ДД.ММ.ГГГГ ЧЧ:ММ» из даты и метки конца интервала.
pub fn format_boundary(day: chrono::NaiveDate, end_of_day: bool) -> String {
    if end_of_day {
        format!("{} 24:00", day.format("%d.%m.%Y"))
    } else {
        format!("{} 00:00", day.format("%d.%m.%Y"))
    }
}