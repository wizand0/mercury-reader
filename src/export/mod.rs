pub mod maximums;
pub mod profile;
pub mod xml80020;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Атомарная запись: tmp-файл рядом → replace (как в Python-эталоне).
pub fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Не удалось создать папку {}", parent.display()))?;
    }
    let tmp = tmp_path(path);
    std::fs::write(&tmp, content)
        .with_context(|| format!("Не удалось записать {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("Не удалось сохранить {}", path.display()))?;
    Ok(())
}

fn tmp_path(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!("{}.{}.tmp", name, std::process::id()))
}

/// Кодирование строки в windows-1251 (замена неподдерживаемых символов).
pub fn encode_cp1251(text: &str) -> Vec<u8> {
    let (cow, _, _) = encoding_rs::WINDOWS_1251.encode(text);
    cow.into_owned()
}