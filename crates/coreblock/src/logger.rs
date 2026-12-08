use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use coreblock_core::paths;

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

pub struct Logger {
    file: Mutex<Option<File>>,
}

impl Logger {
    pub fn new() -> Self {
        let _ = paths::ensure_dirs();
        let path = paths::log_dir().join("service.log");
        rotate_if_needed(&path);
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        Self {
            file: Mutex::new(file),
        }
    }

    pub fn info(&self, message: &str) {
        self.write("INFO", message);
    }

    pub fn warn(&self, message: &str) {
        self.write("WARN", message);
    }

    pub fn error(&self, message: &str) {
        self.write("ERROR", message);
    }

    fn write(&self, level: &str, message: &str) {
        let line = format!(
            "[{}] [{}] {}\n",
            coreblock_core::util::unix_now(),
            level,
            message
        );
        if cfg!(debug_assertions) {
            eprint!("{line}");
        }
        if let Ok(mut guard) = self.file.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
    }
}

fn rotate_if_needed(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX_LOG_BYTES {
        return;
    }
    let old = PathBuf::from(format!("{}.1", path.display()));
    let _ = fs::remove_file(&old);
    let _ = fs::rename(path, old);
}
