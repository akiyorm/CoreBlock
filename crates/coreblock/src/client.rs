use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::ffi::OsStrExt;
use std::thread;
use std::time::Duration;

use coreblock_core::ipc::{Request, Response, StatusData, PIPE_NAME};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

const ERROR_PIPE_BUSY: i32 = 231;

pub fn request(request: &Request) -> Result<Response, String> {
    let mut last_error = String::new();

    for attempt in 0..10 {
        match try_open() {
            Ok(file) => return round_trip(file, request),
            Err(err) => {
                last_error = err.to_string();
                if err.raw_os_error() == Some(ERROR_PIPE_BUSY) {
                    wait_pipe(500);
                } else if attempt < 4 {
                    thread::sleep(Duration::from_millis(100));
                } else {
                    break;
                }
            }
        }
    }

    Err(format!(
        "CoreBlock servisine bağlanılamadı: {last_error}. Servis kurulu ve çalışıyor mu?"
    ))
}

pub fn status() -> Result<StatusData, String> {
    let response = request(&Request::Status)?;
    if !response.ok {
        return Err(response
            .error
            .unwrap_or_else(|| "Servis durumu okunamadı.".to_string()));
    }
    serde_json::from_value(response.data).map_err(|e| format!("Durum verisi çözülemedi: {e}"))
}

fn try_open() -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE_NAME)
}

fn round_trip(mut file: File, request: &Request) -> Result<Response, String> {
    let mut payload = serde_json::to_vec(request)
        .map_err(|e| format!("İstek hazırlanamadı: {e}"))?;
    payload.push(b'\n');

    file.write_all(&payload)
        .and_then(|_| file.flush())
        .map_err(|e| format!("İstek gönderilemedi: {e}"))?;

    let mut line = String::new();
    BufReader::new(file)
        .read_line(&mut line)
        .map_err(|e| format!("Servis yanıtı okunamadı: {e}"))?;

    let line = line.trim();
    if line.is_empty() {
        return Err("Servis boş yanıt döndürdü.".to_string());
    }

    serde_json::from_str(line).map_err(|e| format!("Servis yanıtı çözülemedi: {e}"))
}

fn wait_pipe(timeout_ms: u32) {
    let name: Vec<u16> = OsStr::new(PIPE_NAME)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        WaitNamedPipeW(name.as_ptr(), timeout_ms);
    }
}
