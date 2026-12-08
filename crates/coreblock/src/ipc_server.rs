use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::ptr;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use coreblock_core::ipc::{Request, Response, PIPE_NAME};
use windows_sys::Win32::Foundation::{
    GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
};

use crate::app::App;

const MAX_REQUEST_BYTES: u64 = 64 * 1024;

pub fn start(app: Arc<App>) -> std::io::Result<thread::JoinHandle<()>> {
    let first = create_instance(true)?;
    thread::Builder::new().name("cb-ipc".into()).spawn(move || {
        let mut pipe = first;
        let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
        while !app.shutdown.load(std::sync::atomic::Ordering::Acquire) {
            workers.retain(|w| !w.is_finished());
            if !connect_instance(pipe.as_raw_handle() as _) {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            // Keep an instance open continuously, including during handoff.
            let next = match create_instance(false) {
                Ok(file) => file,
                Err(_) => {
                    thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };
            let connected = std::mem::replace(&mut pipe, next);
            let app = app.clone();
            if let Ok(worker) =
                thread::Builder::new()
                    .name("cb-ipc-client".into())
                    .spawn(move || {
                        let _ = serve(connected, &app);
                    })
            {
                workers.push(worker);
            }
        }
        for worker in workers {
            let _ = worker.join();
        }
    })
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn security_attributes() -> std::io::Result<(SECURITY_ATTRIBUTES, PSECURITY_DESCRIPTOR)> {
    let sddl = wide("D:(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019b;;;AU)");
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
        return Err(std::io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    Ok((attributes, descriptor))
}

fn create_instance(first: bool) -> std::io::Result<File> {
    let name = wide(PIPE_NAME);
    let (mut attributes, descriptor) = security_attributes()?;
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX
                | if first {
                    windows_sys::Win32::Storage::FileSystem::FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                },
            PIPE_TYPE_BYTE
                | PIPE_READMODE_BYTE
                | PIPE_NOWAIT
                | windows_sys::Win32::System::Pipes::PIPE_REJECT_REMOTE_CLIENTS,
            32,
            64 * 1024,
            64 * 1024,
            0,
            &mut attributes,
        )
    };
    let failure = (handle == INVALID_HANDLE_VALUE).then(std::io::Error::last_os_error);
    if !descriptor.is_null() {
        unsafe {
            LocalFree(descriptor as _);
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(unsafe { File::from_raw_handle(handle as _) })
}

fn connect_instance(handle: HANDLE) -> bool {
    let ok = unsafe { ConnectNamedPipe(handle, ptr::null_mut()) };
    // In PIPE_NOWAIT mode the initial success only starts listening.
    if ok != 0 {
        return false;
    }
    match unsafe { GetLastError() } {
        ERROR_PIPE_CONNECTED => true,
        windows_sys::Win32::Foundation::ERROR_NO_DATA => {
            unsafe {
                windows_sys::Win32::System::Pipes::DisconnectNamedPipe(handle);
            }
            false
        }
        _ => false,
    }
}

fn serve(file: File, app: &Arc<App>) -> std::io::Result<()> {
    let mut file = file;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if app.shutdown.load(std::sync::atomic::Ordering::Acquire)
            || std::time::Instant::now() >= deadline
        {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let mut available = 0;
        let ok = unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                file.as_raw_handle() as _,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if available == 0 {
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        let size = (available as usize).min(buf.len());
        match file.read(&mut buf[..size]) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() > MAX_REQUEST_BYTES as usize {
                    return Err(std::io::Error::other("Oversized IPC frame"));
                }
                if bytes.contains(&b'\n') {
                    break;
                }
            }
            Err(e) if e.raw_os_error() == Some(232) => thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(e),
        }
    }
    let line = std::str::from_utf8(&bytes).map_err(std::io::Error::other)?;
    if !line.ends_with('\n') {
        return Err(std::io::Error::other("Invalid IPC frame"));
    }
    let response = match serde_json::from_str::<Request>(line) {
        Ok(request) => handle_request(app, request, file.as_raw_handle() as _),
        Err(err) => Response::err(format!("Invalid request: {err}")),
    };

    let mut bytes = serde_json::to_vec(&response).map_err(std::io::Error::other)?;
    if bytes.len() >= 4 * 1024 * 1024 {
        bytes = serde_json::to_vec(&Response::err("Response exceeds 4 MB"))
            .map_err(std::io::Error::other)?;
    }
    bytes.push(b'\n');
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut remaining = bytes.as_slice();
    while !remaining.is_empty() && !app.shutdown.load(std::sync::atomic::Ordering::Acquire) {
        if std::time::Instant::now() >= deadline {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        match file.write(remaining)? {
            0 => thread::sleep(Duration::from_millis(5)),
            n => remaining = &remaining[n..],
        }
    }
    // Wait for consumption before closing the final server handle.
    // The client closes its handle after reading one response.
    while std::time::Instant::now() < deadline
        && !app.shutdown.load(std::sync::atomic::Ordering::Acquire)
    {
        let ok = unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                file.as_raw_handle() as _,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn as_client<T>(pipe: HANDLE, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    use windows_sys::Win32::{Security::RevertToSelf, System::Pipes::ImpersonateNamedPipeClient};
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err("Cannot verify caller".into());
    }
    struct Revert;
    impl Drop for Revert {
        fn drop(&mut self) {
            if unsafe { RevertToSelf() } == 0 {
                std::process::abort();
            }
        }
    }
    let _guard = Revert;
    operation()
}

fn require_admin(pipe: HANDLE) -> Result<(), String> {
    use windows_sys::Win32::Security::{
        CheckTokenMembership, CreateWellKnownSid, WinBuiltinAdministratorsSid,
    };
    as_client(pipe, || {
        let mut sid = [0u32; 17];
        let mut size = std::mem::size_of_val(&sid) as u32;
        let mut member = 0;
        unsafe {
            if CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut size,
            ) == 0
                || CheckTokenMembership(ptr::null_mut(), sid.as_mut_ptr().cast(), &mut member) == 0
                || member == 0
            {
                return Err("Administrator privileges required".into());
            }
        }
        Ok(())
    })
}

fn handle_request(app: &Arc<App>, request: Request, pipe: HANDLE) -> Response {
    if matches!(
        request,
        Request::ResumePolicies | Request::RestorePolicies | Request::SetUpstream { .. }
    ) {
        if let Err(e) = require_admin(pipe) {
            return Response::err(e);
        }
    }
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
                Ok(crate::app::Removal::Removed(domain)) => {
                    Response::ok(serde_json::json!({ "domain": domain }))
                }
                Ok(crate::app::Removal::Pending(at)) => {
                    Response::ok(serde_json::json!({ "unlock_at": at, "removed": false }))
                }
                Err(err) => Response::err(err),
            }
        }
        Request::SetText {
            path,
            open_on_block,
        } => {
            let text = match path.as_deref().filter(|p| !p.trim().is_empty()) {
                Some(p)
                    if !matches!(std::path::Path::new(p).components().next(),
                    Some(std::path::Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::Disk(_)) && std::path::Path::new(p).is_absolute()) =>
                {
                    return Response::err("Choose an absolute path on a local drive")
                }
                Some(p) => match as_client(pipe, || {
                    coreblock_core::blockpage::read_text(std::path::Path::new(p))
                        .map_err(|e| e.to_string())
                }) {
                    Ok(text) => Some(text),
                    Err(e) => return Response::err(e),
                },
                None => None,
            };
            match app.set_text(path, text, open_on_block) {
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
        Request::SetOpenOnBlock { enabled } => {
            let mut store = app.store.write().unwrap();
            store.config_mut().open_text_on_block = enabled;
            match store.save() {
                Ok(()) => Response::empty(),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Request::SetUpstream { mode, addr } => match app.set_upstream(&mode, addr) {
            Ok(()) => Response::empty(),
            Err(err) => Response::err(err),
        },
        Request::ResumePolicies => {
            let mut store = app.store.write().unwrap();
            store.config_mut().policy_suspended = false;
            match store.save() {
                Ok(()) => Response::empty(),
                Err(e) => Response::err(e.to_string()),
            }
        }
        Request::RestorePolicies => {
            let mut store = app.store.write().unwrap();
            if let Err(e) = store.config().lock.can_weaken(app.lock_now()) {
                return Response::err(e);
            }
            store.config_mut().policy_suspended = true;
            if let Err(e) = store.save() {
                return Response::err(e.to_string());
            }
            app.policy_active
                .store(false, std::sync::atomic::Ordering::Release);
            match crate::policy::restore(&mut store) {
                Ok(()) => Response::empty(),
                Err(err) => Response::err(err),
            }
        }
    }
}
