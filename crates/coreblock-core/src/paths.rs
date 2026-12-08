use std::fs;
use std::io;
use std::path::PathBuf;

/// Root data directory. `COREBLOCK_DATA_DIR` overrides it for development.
pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("COREBLOCK_DATA_DIR") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    PathBuf::from(base).join("CoreBlock")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn config_backup_path() -> PathBuf {
    data_dir().join("config.bak.json")
}

pub fn secret_path() -> PathBuf {
    data_dir().join("secret.key")
}

pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn default_text_path() -> PathBuf {
    data_dir().join("text").join("block.txt")
}

pub fn ensure_dirs() -> io::Result<()> {
    fs::create_dir_all(data_dir())?;
    fs::create_dir_all(log_dir())?;
    if let Some(parent) = default_text_path().parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}
