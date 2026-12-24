//! Перечисление доступных COM-портов через реестр Windows
//! (HKLM\HARDWARE\DEVICEMAP\SERIALCOMM — активные порты драйверов,
//! включая USB-конвертеры и ИК-головки).

/// Список активных COM-портов, отсортированный по номеру.
pub fn available_com_ports() -> Vec<String> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::{RegKey, RegValue};

    fn reg_sz_to_string(v: &RegValue) -> Option<String> {
        if v.bytes.len() < 2 {
            return None;
        }
        let units: Vec<u16> = v
            .bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16(&units).ok()
    }

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut ports: Vec<String> = Vec::new();
    if let Ok(key) = hklm.open_subkey("HARDWARE\\DEVICEMAP\\SERIALCOMM") {
        for value in key.enum_values().flatten() {
            if let Some(name) = reg_sz_to_string(&value.1) {
                let name = name.trim().to_string();
                if name.to_uppercase().starts_with("COM") {
                    ports.push(name);
                }
            }
        }
    }
    ports.sort_by_key(|p| p[3..].parse::<u32>().unwrap_or(u32::MAX));
    ports.dedup();
    ports
}

#[cfg(test)]
mod tests {
    #[test]
    fn enumeration_does_not_panic() {
        let ports = super::available_com_ports();
        for p in ports {
            assert!(p.to_uppercase().starts_with("COM"));
        }
    }
}