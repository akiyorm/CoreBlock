use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use coreblock_core::blockpage;
use coreblock_core::config::ConfigStore;
use coreblock_core::paths;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW,
    SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW, SC_ACTION, SC_ACTION_RESTART,
    SC_MANAGER_ALL_ACCESS, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
    SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS,
};

use crate::app::App;
use crate::{ipc_server, policy, proxy};

const SERVICE_NAME: &str = "CoreBlock";
static STATUS_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

static SERVICE_STOP_FLAG: AtomicBool = AtomicBool::new(false);

pub fn run_dispatcher() {
    let name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_ptr() as *mut u16,
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        eprintln!("Cannot attach to the service manager: {code}");
        std::process::exit(1);
    }
}

static CONSOLE_STOP: AtomicBool = AtomicBool::new(false);
unsafe extern "system" fn console_stop(signal: u32) -> i32 {
    if signal <= 2 {
        CONSOLE_STOP.store(true, Ordering::Release);
        1
    } else {
        0
    }
}

pub fn run_console() {
    // The release executable uses the Windows GUI subsystem and does not
    // automatically inherit the launching terminal's console.
    #[cfg(not(debug_assertions))]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let app = App::new().unwrap_or_else(|e| {
        eprintln!("Startup failed: {e}");
        std::process::exit(1)
    });
    println!(
        "CoreBlock {} console mode. Proxy: 127.0.0.1:{}",
        coreblock_core::VERSION,
        app.proxy_port()
    );
    println!("Press Ctrl+C to stop.");
    if unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_stop), 1) }
        == 0
    {
        eprintln!("Cannot register console shutdown handler");
        std::process::exit(1);
    }
    if let Err(e) = run_app(app, &CONSOLE_STOP) {
        eprintln!("Startup failed: {e}");
        std::process::exit(1);
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name = wide(SERVICE_NAME);
    SERVICE_STOP_FLAG.store(false, Ordering::Release);
    let handle = RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(ctrl_handler), ptr::null());
    if handle.is_null() {
        return;
    }
    STATUS_HANDLE.store(handle, Ordering::SeqCst);
    set_status(SERVICE_START_PENDING, 1, 15_000);

    let result = App::new().and_then(|app| run_app(app, &SERVICE_STOP_FLAG));
    set_status_code(
        SERVICE_STOPPED,
        0,
        0,
        result.err().map_or(0, |e| e.raw_os_error().unwrap_or(1)) as u32,
    );
    STATUS_HANDLE.store(ptr::null_mut(), Ordering::SeqCst);
}

unsafe extern "system" fn ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        SERVICE_STOP_FLAG.store(true, Ordering::Release);
        set_status(SERVICE_STOP_PENDING, 1, 10_000);
    }
    0
}

fn set_status(state: u32, checkpoint: u32, wait_hint: u32) {
    set_status_code(state, checkpoint, wait_hint, 0);
}
fn set_status_code(state: u32, checkpoint: u32, wait_hint: u32, error: u32) {
    let handle = STATUS_HANDLE.load(Ordering::SeqCst);
    if handle.is_null() {
        return;
    }
    let controls = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: error,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: checkpoint,
        dwWaitHint: wait_hint,
    };
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

fn run_app(app: Arc<App>, stop: &AtomicBool) -> std::io::Result<()> {
    let proxy = proxy::start(app.clone())?;
    let ipc = match ipc_server::start(app.clone()) {
        Ok(ipc) => ipc,
        Err(e) => {
            app.shutdown.store(true, Ordering::Release);
            let _ = proxy.join();
            return Err(e);
        }
    };
    set_status(SERVICE_RUNNING, 0, 0);
    let enabled = std::env::var("COREBLOCK_NO_POLICY").as_deref() != Ok("1");
    let mut next_policy = Instant::now();
    let mut next_tick = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if enabled && Instant::now() >= next_policy {
            let mut store = app.store.write().unwrap();
            if store.config().policy_suspended {
                if let Err(e) = policy::restore(&mut store) {
                    app.log.warn(&format!("Policy restore pending: {e}"));
                }
            } else {
                let result = policy::ensure(&mut store);
                app.policy_active.store(result.is_ok(), Ordering::Release);
                if let Err(e) = result {
                    app.log.warn(&format!("Policy update failed: {e}"));
                }
            }
            next_policy = Instant::now() + Duration::from_secs(10);
        }
        if Instant::now() >= next_tick {
            app.tick();
            next_tick = Instant::now() + Duration::from_secs(1);
        }
        thread::sleep(Duration::from_millis(100));
    }
    app.shutdown.store(true, Ordering::Release);
    app.close_connections();
    ipc.join()
        .map_err(|_| std::io::Error::other("IPC worker failed"))?;
    proxy
        .join()
        .map_err(|_| std::io::Error::other("Proxy worker failed"))?;
    app.store.write().unwrap().save()
}

pub fn install() {
    match install_inner() {
        Ok(()) => println!("CoreBlock installed and started."),
        Err(err) => {
            eprintln!("Installation failed: {err}");
            std::process::exit(1);
        }
    }
}

pub fn uninstall() {
    match uninstall_inner() {
        Ok(()) => println!("CoreBlock uninstalled."),
        Err(err) => {
            eprintln!("Uninstall failed: {err}");
            std::process::exit(1);
        }
    }
}

fn install_inner() -> Result<(), String> {
    let scm = open_scm()?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = PathBuf::from(r"C:\Program Files\CoreBlock");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = dir.join("CoreBlock.exe");
    let _install_lock = installation_lock(&dir)?;
    paths::ensure_dirs().map_err(|e| e.to_string())?;
    apply_acls()?;
    match fs::File::create_new(paths::default_text_path()) {
        Ok(mut f) => std::io::Write::write_all(&mut f, blockpage::DEFAULT_TEXT.as_bytes())
            .map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.to_string()),
    }
    let existing = open_service(&scm, SERVICE_ALL_ACCESS)?;
    let running = match existing.as_ref() {
        Some(s) => service_state(s)? != SERVICE_STOPPED,
        None => false,
    };
    let previous = target.with_extension("exe.previous");
    if previous.try_exists().map_err(|e| e.to_string())? {
        return Err(format!(
            "An interrupted installation has a backup at {}. Recover it before retrying.",
            previous.display()
        ));
    }
    let replace = !same_file(&exe, &target);
    let mut backed_up = false;
    let mut installed = false;
    let mut created = None;
    let mut start_attempted = false;
    let mut restore_on_error = false;
    if running {
        stop_service(&scm)?;
    }
    let result = (|| -> Result<(), String> {
        if replace {
            if target.try_exists().map_err(|e| e.to_string())? {
                fs::rename(&target, &previous).map_err(|e| e.to_string())?;
                backed_up = true;
            }
            installed = true;
            fs::copy(&exe, &target).map_err(|e| e.to_string())?;
        }
        let service = if let Some(s) = &existing {
            s
        } else {
            let service = created.insert(create_service(&scm, &target)?);
            set_recovery(service)?;
            service
        };
        let store = ConfigStore::load().map_err(|e| e.to_string())?;
        restore_on_error = !store.config().policies.applied;
        drop(store);
        start_attempted = true;
        start_service(service)?;
        policy::set_run_entry(Some(&format!("\"{}\"", target.display())))
    })();
    if let Err(error) = result {
        let rollback = (|| -> Result<(), String> {
            if start_attempted {
                stop_service(&scm)?;
            }
            if start_attempted && restore_on_error {
                let mut store = ConfigStore::load().map_err(|e| e.to_string())?;
                policy::restore(&mut store)?;
            }
            if let Some(s) = created {
                if unsafe { DeleteService(s.0) } == 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
            }
            if installed && target.try_exists().map_err(|e| e.to_string())? {
                fs::remove_file(&target).map_err(|e| e.to_string())?;
            }
            if backed_up {
                fs::rename(&previous, &target).map_err(|e| e.to_string())?;
            }
            if running {
                if let Some(s) = &existing {
                    start_service(s)?;
                }
            }
            Ok(())
        })();
        return Err(match rollback {
            Ok(()) => error,
            Err(e) => format!("{error}. Rollback failed: {e}"),
        });
    }
    if backed_up {
        fs::remove_file(previous).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn installation_lock(dir: &std::path::Path) -> Result<fs::File, String> {
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("installer.lock"))
        .map_err(|e| e.to_string())?;
    f.try_lock().map_err(|e| format!("Installer busy: {e}"))?;
    Ok(f)
}

fn service_state(service: &Service) -> Result<u32, String> {
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { QueryServiceStatus(service.0, &mut status) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(status.dwCurrentState)
}

fn start_service(service: &Service) -> Result<(), String> {
    if unsafe { StartServiceW(service.0, 0, ptr::null()) } == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(format!("Cannot start service: {code}"));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match service_state(service)? {
            SERVICE_RUNNING => return Ok(()),
            SERVICE_STOPPED => return Err("Service stopped during startup".into()),
            _ if Instant::now() >= deadline => return Err("Service startup timed out".into()),
            _ => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn uninstall_inner() -> Result<(), String> {
    let scm = open_scm()?;
    let dir = PathBuf::from(r"C:\Program Files\CoreBlock");
    let _install_lock = if dir.try_exists().map_err(|e| e.to_string())? {
        Some(installation_lock(&dir)?)
    } else {
        None
    };
    stop_service(&scm)?;

    let mut store = ConfigStore::load().map_err(|e| e.to_string())?;
    policy::restore(&mut store)?;

    if let Some(service) = open_service(&scm, SERVICE_ALL_ACCESS)? {
        if unsafe { DeleteService(service.0) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(format!("Cannot delete service: {code}"));
        }
    }

    policy::set_run_entry(None)?;
    let target = dir.join("CoreBlock.exe");
    match fs::remove_file(&target) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => {
            if !same_file(
                &std::env::current_exe().map_err(|e| e.to_string())?,
                &target,
            ) {
                return Err(e.to_string());
            }
            let retired = dir.join(format!("CoreBlock-removed-{}.exe", std::process::id()));
            fs::rename(&target, &retired).map_err(|e| e.to_string())?;
            use windows_sys::Win32::Storage::FileSystem::{
                MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT,
            };
            if unsafe {
                MoveFileExW(
                    wide(&retired.to_string_lossy()).as_ptr(),
                    ptr::null(),
                    MOVEFILE_DELAY_UNTIL_REBOOT,
                )
            } == 0
            {
                return Err(format!(
                    "Remove {} after exit: {}",
                    retired.display(),
                    std::io::Error::last_os_error()
                ));
            }
        }
    }
    println!("User data retained in {}.", paths::data_dir().display());
    Ok(())
}

struct Scm(*mut c_void);

impl Drop for Scm {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

struct Service(*mut c_void);

impl Drop for Service {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

fn open_scm() -> Result<Scm, String> {
    open_scm_with(SC_MANAGER_ALL_ACCESS)
}

fn open_scm_with(access: u32) -> Result<Scm, String> {
    let handle = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), access) };
    if handle.is_null() {
        Err("Cannot open the service manager. Run as administrator.".to_string())
    } else {
        Ok(Scm(handle))
    }
}

/// Stops the installed service and waits for it to report STOPPED. A service
/// that is not installed or already stopped counts as success, so a portable
/// console run can still be closed from the tray.
pub fn stop_installed() -> Result<(), String> {
    let scm = open_scm_with(SC_MANAGER_CONNECT)?;
    stop_service(&scm)
}

fn open_service(scm: &Scm, access: u32) -> Result<Option<Service>, String> {
    let name = wide(SERVICE_NAME);
    let handle = unsafe { OpenServiceW(scm.0, name.as_ptr(), access) };
    if handle.is_null() {
        let code = unsafe { GetLastError() };
        if code == ERROR_ACCESS_DENIED {
            return Err("Administrator privileges are required to stop the service.".into());
        }
        if code != windows_sys::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST {
            return Err(format!("Cannot open service: {code}"));
        }
        Ok(None)
    } else {
        Ok(Some(Service(handle)))
    }
}

fn create_service(scm: &Scm, exe: &PathBuf) -> Result<Service, String> {
    let name = wide(SERVICE_NAME);
    let display = wide("CoreBlock");
    let binary = wide(&format!("\"{}\" --service", exe.display()));
    let handle = unsafe {
        CreateServiceW(
            scm.0,
            name.as_ptr(),
            display.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            binary.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
        )
    };
    if handle.is_null() {
        let code = unsafe { GetLastError() };
        return Err(format!("Cannot create service: {code}"));
    }
    Ok(Service(handle))
}

fn set_recovery(service: &Service) -> Result<(), String> {
    let actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 10_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 30_000,
        },
    ];
    let failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: ptr::null_mut(),
        lpCommand: ptr::null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_ptr() as *mut SC_ACTION,
    };
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            &failure as *const _ as *const c_void,
        )
    } == 0
    {
        return Err(format!(
            "Cannot configure service restart actions: {}",
            std::io::Error::last_os_error()
        ));
    }
    let flag = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            &flag as *const _ as *const c_void,
        )
    } == 0
    {
        return Err(format!(
            "Cannot configure service recovery flag: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn stop_service(scm: &Scm) -> Result<(), String> {
    let Some(service) = open_service(scm, SERVICE_STOP | SERVICE_QUERY_STATUS)? else {
        return Ok(());
    };
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_SERVICE_NOT_ACTIVE {
            return Err(format!("Cannot stop service: {code}"));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut current: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        if unsafe { QueryServiceStatus(service.0, &mut current) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if Instant::now() > deadline {
            return Err("Service stop timed out".into());
        }
        if current.dwCurrentState == SERVICE_STOPPED {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn apply_acls() -> Result<(), String> {
    let data = paths::data_dir();
    let data = data.to_string_lossy().to_string();
    run_icacls(&[
        &data,
        "/inheritance:r",
        "/grant:r",
        "*S-1-5-18:(OI)(CI)F",
        "*S-1-5-32-544:(OI)(CI)F",
        "/T",
        "/C",
        "/Q",
    ])?;

    let text = paths::data_dir().join("text");
    if text.exists() {
        let text = text.to_string_lossy().to_string();
        run_icacls(&[&text, "/grant", "*S-1-5-32-545:(OI)(CI)M", "/T", "/C", "/Q"])?;
    }
    Ok(())
}

fn run_icacls(args: &[&str]) -> Result<(), String> {
    let status = Command::new("icacls")
        .args(args)
        .status()
        .map_err(|e| format!("Cannot run icacls: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("icacls exited with {:?}", status.code()))
    }
}

fn same_file(a: &PathBuf, b: &PathBuf) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn wide(value: &str) -> Vec<u16> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn trusted_server(pid: u32) -> bool {
    use windows_sys::Win32::System::Services::{
        QueryServiceStatusEx, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_STATUS_PROCESS,
    };
    let handle = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if handle.is_null() {
        return false;
    }
    match open_service(&Scm(handle), SERVICE_QUERY_STATUS) {
        Ok(Some(service)) => {
            let mut status: SERVICE_STATUS_PROCESS = unsafe { std::mem::zeroed() };
            let mut needed = 0;
            if unsafe {
                QueryServiceStatusEx(
                    service.0,
                    SC_STATUS_PROCESS_INFO,
                    (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
                    std::mem::size_of_val(&status) as u32,
                    &mut needed,
                )
            } == 0
            {
                return false;
            }
            if status.dwProcessId != 0 {
                return status.dwProcessId == pid;
            }
        }
        Ok(None) => (),
        Err(_) => return false,
    }
    same_user_console(pid).unwrap_or(false)
}

// Development servers must be the same executable, running as the UI user.
fn same_user_console(pid: u32) -> std::io::Result<bool> {
    use std::os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Security::{EqualSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER},
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    type Handle = windows_sys::Win32::Foundation::HANDLE;
    fn user_info(process: Handle) -> std::io::Result<Vec<usize>> {
        let mut handle = ptr::null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut handle) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(handle.cast()) };
        let mut size = 0;
        unsafe {
            GetTokenInformation(
                token.as_raw_handle() as _,
                TokenUser,
                ptr::null_mut(),
                0,
                &mut size,
            );
        }
        if size == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut data = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle() as _,
                TokenUser,
                data.as_mut_ptr().cast(),
                size,
                &mut size,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(data)
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Ok(false);
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle.cast()) };
    let mut path = vec![0u16; 32768];
    let mut size = path.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle() as _,
            0,
            path.as_mut_ptr(),
            &mut size,
        )
    } == 0
    {
        return Ok(false);
    }
    let peer = PathBuf::from(std::ffi::OsString::from_wide(&path[..size as usize]));
    if !same_file(&peer, &std::env::current_exe()?) {
        return Ok(false);
    }
    let server = user_info(process.as_raw_handle() as _)?;
    let client = user_info(unsafe { GetCurrentProcess() })?;
    Ok(unsafe {
        EqualSid(
            (*(server.as_ptr() as *const TOKEN_USER)).User.Sid,
            (*(client.as_ptr() as *const TOKEN_USER)).User.Sid,
        )
    } != 0)
}
