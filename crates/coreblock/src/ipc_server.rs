use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::ptr;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use coreblock_core::ipc::{Request, Response, PIPE_NAME};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use crate::app::App;

const MAX_REQUEST_BYTES: u64 = 64 * 1024;

pub fn start(app: Arc<App>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("cb-ipc".to_string())
        .spawn(move || loop {
            match create_instance() {
                Ok(handle) => {
                    if connect_instance(handle) {
                        let app = app.clone();
                        let handle_addr = handle as usize;
                        let _ = thread::Builder::new()
                            .name("cb-ipc-client".to_string())
                            .spawn(move || {
                                let handle = handle_addr as HANDLE;
                                if let Err(err) = serve(handle, &app) {
                                    if cfg!(debug_assertions) {
                                        eprintln!("ipc istemci hatası: {err}");
                                    }
                                }
                            });
                    } else {
                        unsafe {
                            CloseHandle(handle);
                        }
                    }
                }
                Err(err) => {
                    app.log.warn(&format!("IPC kanalı oluşturulamadı: {err}"));
                    thread::sleep(Duration::from_secs(1));
                }
            }
        })?;
    Ok(())
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn security_attributes() -> (SECURITY_ATTRIBUTES, PSECURITY_DESCRIPTOR) {
    let sddl = wide("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)");
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    let mut size = 0u32;
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            &mut size,
        )
    };
    if ok == 0 {
        descriptor = ptr::null_mut();
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    (attributes, descriptor)
}

fn create_instance() -> std::io::Result<HANDLE> {
    let name = wide(PIPE_NAME);
    let (mut attributes, descriptor) = security_attributes();
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &mut attributes,
        )
    };
    if !descriptor.is_null() {
        unsafe {
            LocalFree(descriptor as _);
        }
    }
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    Ok(handle)
}

fn connect_instance(handle: HANDLE) -> bool {
    let ok = unsafe { ConnectNamedPipe(handle, ptr::null_mut()) };
    if ok != 0 {
        return true;
    }
    unsafe { GetLastError() == ERROR_PIPE_CONNECTED }
}

fn serve(handle: HANDLE, app: &Arc<App>) -> std::io::Result<()> {
    let file = unsafe { File::from_raw_handle(handle as _) };
    let mut writer = file.try_clone()?;

    let mut line = String::new();
    {
        let reader = BufReader::new(file);
        let mut limited = reader.take(MAX_REQUEST_BYTES);
        limited.read_line(&mut line)?;
    }

    let line = line.trim();
    if line.is_empty() {
        return Ok(());
    }

    let response = match serde_json::from_str::<Request>(line) {
        Ok(request) => handle_request(app, request),
        Err(err) => Response::err(format!("Geçersiz istek: {err}")),
    };

    let mut bytes = serde_json::to_vec(&response).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

fn handle_request(app: &Arc<App>, request: Request) -> Response {
    match request {
        Request::Status => match serde_json::to_value(app.status()) {
            Ok(value) => Response::ok(value),
            Err(err) => Response::err(err.to_string()),
        },
        Request::Add { domain } => match app.add_domain(&domain) {
            Ok(domain) => Response::ok(serde_json::json!({ "domain": domain })),
            Err(err) => Response::err(err),
        },
        Request::Remove { domain, password } => {
            match app.remove_domain(&domain, password.as_deref()) {
                Ok(domain) => Response::ok(serde_json::json!({ "domain": domain })),
                Err(err) => Response::err(err),
            }
        }
        Request::SetText { path, open_on_block } => {
            match app.set_text(path, open_on_block) {
                Ok(()) => Response::empty(),
                Err(err) => Response::err(err),
            }
        }
        Request::Lock {
            until,
            password,
            cooldown_minutes,
            recovery_code,
        } => match app.lock(until, &password, cooldown_minutes, recovery_code) {
            Ok(result) => match serde_json::to_value(result) {
                Ok(value) => Response::ok(value),
                Err(err) => Response::err(err.to_string()),
            },
            Err(err) => Response::err(err),
        },
        Request::UnlockRequest { password } => match app.unlock_request(&password) {
            Ok(result) => match serde_json::to_value(result) {
                Ok(value) => Response::ok(value),
                Err(err) => Response::err(err.to_string()),
            },
            Err(err) => Response::err(err),
        },
        Request::UnlockCancel => match app.unlock_cancel() {
            Ok(()) => Response::empty(),
            Err(err) => Response::err(err),
        },
        Request::SetUpstream { mode, addr } => match app.set_upstream(&mode, addr) {
            Ok(()) => Response::empty(),
            Err(err) => Response::err(err),
        },
        Request::RestorePolicies => {
            let mut store = app.store.write().unwrap();
            match crate::policy::restore(&mut store) {
                Ok(()) => Response::empty(),
                Err(err) => Response::err(err),
            }
        }
    }
}
