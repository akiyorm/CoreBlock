use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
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
        "Cannot connect to CoreBlock: {last_error}. Check the service status."
    ))
}

pub fn status() -> Result<StatusData, String> {
    let response = request(&Request::Status)?;
    if !response.ok {
        return Err(response
            .error
            .unwrap_or_else(|| "Cannot read service status.".to_string()));
    }
    serde_json::from_value(response.data).map_err(|e| format!("Invalid status data: {e}"))
}

fn try_open() -> std::io::Result<File> {
    OpenOptions::new().access_mode(0x0012019b).open(PIPE_NAME)
}

fn round_trip(mut file: File, request: &Request) -> Result<Response, String> {
    let mut pid = 0;
    if unsafe {
        windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId(
            file.as_raw_handle() as _,
            &mut pid,
        )
    } == 0
        || !crate::service::trusted_server(pid)
    {
        return Err("Cannot verify CoreBlock server".into());
    }
    let mut payload =
        serde_json::to_vec(request).map_err(|e| format!("Cannot serialize request: {e}"))?;
    payload.push(b'\n');

    if payload.len() > 64 * 1024 {
        return Err("Request exceeds 64 KB".into());
    }
    file.write_all(&payload)
        .map_err(|e| format!("Cannot send request: {e}"))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    loop {
        if std::time::Instant::now() >= deadline {
            return Err("Service response timed out".into());
        }
        let mut available = 0;
        if unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                file.as_raw_handle() as _,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if available == 0 {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let n = (available as usize).min(buf.len());
        let read = file.read(&mut buf[..n]).map_err(|e| e.to_string())?;
        if read == 0 {
            return Err("Truncated IPC response".into());
        }
        bytes.extend_from_slice(&buf[..read]);
        if bytes.len() > 4 * 1024 * 1024 {
            return Err("Oversized IPC response".into());
        }
        if bytes.last() == Some(&b'\n') {
            break;
        }
    }
    let line = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    serde_json::from_str(line).map_err(|e| format!("Invalid service response: {e}"))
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
