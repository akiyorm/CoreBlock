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
    GetLastError, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW,
    SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW, SC_ACTION, SC_ACTION_RESTART,
    SC_MANAGER_ALL_ACCESS, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL,
    SERVICE_FAILURE_ACTIONSW, SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};

use crate::app::App;
use crate::{ipc_server, policy, proxy};

const SERVICE_NAME: &str = "CoreBlock";
static STATUS_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

struct ServiceCtx {
    stop: Arc<AtomicBool>,
}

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
        eprintln!(
            "Servis yöneticisine bağlanılamadı (kod {code}). Geliştirme için 'CoreBlock run' kullanın."
        );
    }
}

pub fn run_console() {
    let app = App::new();
    println!(
        "CoreBlock {} konsol modunda. Proxy: 127.0.0.1:{}",
        coreblock_core::VERSION,
        app.proxy_port()
    );
    println!("Durdurmak için Ctrl+C.");
    run_app(app, Arc::new(AtomicBool::new(false)));
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name = wide(SERVICE_NAME);
    let context = Box::new(ServiceCtx {
        stop: Arc::new(AtomicBool::new(false)),
    });
    let context_ptr = Box::into_raw(context);

    let handle =
        RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(ctrl_handler), context_ptr as *const c_void);
    if handle.is_null() {
        return;
    }
    STATUS_HANDLE.store(handle, Ordering::SeqCst);
    set_status(SERVICE_START_PENDING, 1, 15_000);

    let app = App::new();
    set_status(SERVICE_RUNNING, 0, 0);

    run_app(app, (*context_ptr).stop.clone());

    set_status(SERVICE_STOPPED, 0, 0);
    STATUS_HANDLE.store(ptr::null_mut(), Ordering::SeqCst);
    drop(Box::from_raw(context_ptr));
}

unsafe extern "system" fn ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    context: *mut c_void,
) -> u32 {
    if !context.is_null() {
        let ctx = &*(context as *const ServiceCtx);
        if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
            ctx.stop.store(true, Ordering::SeqCst);
            set_status(SERVICE_STOP_PENDING, 1, 10_000);
        }
    }
    0
}

fn set_status(state: u32, checkpoint: u32, wait_hint: u32) {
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
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: checkpoint,
        dwWaitHint: wait_hint,
    };
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

fn run_app(app: Arc<App>, stop: Arc<AtomicBool>) {
    {
        let app = app.clone();
        thread::Builder::new()
            .name("cb-proxy-supervisor".to_string())
            .spawn(move || loop {
                match proxy::start(app.clone()) {
                    Ok(()) => break,
                    Err(err) => {
                        app.log
                            .error(&format!("Proxy başlatılamadı: {err}; 5 sn sonra tekrar"));
                        thread::sleep(Duration::from_secs(5));
                    }
                }
            })
            .ok();
    }

    if let Err(err) = ipc_server::start(app.clone()) {
        app.log.error(&format!("IPC başlatılamadı: {err}"));
    }

    {
        let app = app.clone();
        let policy_enabled = std::env::var("COREBLOCK_NO_POLICY").ok().as_deref() != Some("1");
        thread::Builder::new()
            .name("cb-policy".to_string())
            .spawn(move || {
                if !policy_enabled {
                    app.log.info("Politika uygulaması devre dışı (COREBLOCK_NO_POLICY=1).");
                    return;
                }
                let mut last_log: Option<Instant> = None;
                loop {
                    if app.shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    let result = {
                        let mut store = app.store.write().unwrap();
                        policy::ensure(&mut store)
                    };
                    if let Err(err) = result {
                        let should_log = last_log
                            .map(|t| t.elapsed() > Duration::from_secs(60))
                            .unwrap_or(true);
                        if should_log {
                            app.log.warn(&format!(
                                "Tarayıcı politikaları uygulanamadı: {err}"
                            ));
                            last_log = Some(Instant::now());
                        }
                    }
                    thread::sleep(Duration::from_secs(10));
                }
            })
            .ok();
    }

    {
        let app = app.clone();
        thread::Builder::new()
            .name("cb-tick".to_string())
            .spawn(move || {
                while !app.shutdown.load(Ordering::SeqCst) {
                    app.tick();
                    thread::sleep(Duration::from_secs(1));
                }
            })
            .ok();
    }

    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(250));
    }
    app.shutdown.store(true, Ordering::SeqCst);
    thread::sleep(Duration::from_millis(500));
}

pub fn install() {
    match install_inner() {
        Ok(()) => println!("CoreBlock kuruldu ve servis başlatıldı."),
        Err(err) => {
            eprintln!("Kurulum hatası: {err}");
            std::process::exit(1);
        }
    }
}

pub fn uninstall() {
    match uninstall_inner() {
        Ok(()) => println!("CoreBlock kaldırıldı."),
        Err(err) => {
            eprintln!("Kaldırma hatası: {err}");
            std::process::exit(1);
        }
    }
}

fn install_inner() -> Result<(), String> {
    let scm = open_scm()?;

    let _ = stop_service(&scm);

    let exe = std::env::current_exe().map_err(|e| format!("Geçerli dosya bulunamadı: {e}"))?;
    let dir = PathBuf::from(r"C:\Program Files\CoreBlock");
    fs::create_dir_all(&dir).map_err(|e| format!("Kurulum dizini oluşturulamadı: {e}"))?;
    let target = dir.join("CoreBlock.exe");
    if !same_file(&exe, &target) {
        fs::copy(&exe, &target)
            .map_err(|e| format!("CoreBlock.exe kopyalanamadı (servis çalışıyor olabilir): {e}"))?;
    }

    paths::ensure_dirs().map_err(|e| format!("Veri dizini oluşturulamadı: {e}"))?;
    let text_path = paths::default_text_path();
    if !text_path.exists() {
        if let Some(parent) = text_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Metin dizini oluşturulamadı: {e}"))?;
        }
        fs::write(&text_path, blockpage::DEFAULT_TEXT)
            .map_err(|e| format!("Varsayılan metin yazılamadı: {e}"))?;
    }
    apply_acls()?;

    if let Some(service) = open_service(&scm, SERVICE_ALL_ACCESS) {
        unsafe {
            DeleteService(service.0);
        }
        thread::sleep(Duration::from_millis(800));
    }

    let service = create_service(&scm, &target)?;
    let ok = unsafe { StartServiceW(service.0, 0, ptr::null()) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(format!("Servis başlatılamadı, kod {code}"));
        }
    }

    let _ = policy::set_run_entry(Some(&format!("\"{}\"", target.display())));
    Ok(())
}

fn uninstall_inner() -> Result<(), String> {
    let scm = open_scm()?;
    let _ = stop_service(&scm);

    {
        let mut store = ConfigStore::load();
        if let Err(err) = policy::restore(&mut store) {
            eprintln!("Tarayıcı politikaları geri yüklenemedi: {err}");
        }
    }

    if let Some(service) = open_service(&scm, SERVICE_ALL_ACCESS) {
        if unsafe { DeleteService(service.0) } == 0 {
            let code = unsafe { GetLastError() };
            return Err(format!("Servis silinemedi, kod {code}"));
        }
    }

    let _ = policy::set_run_entry(None);
    println!(
        "Veriler korundu: {} (tamamen silmek için bu klasörü elle kaldır).",
        paths::data_dir().display()
    );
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
    let handle = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if handle.is_null() {
        Err("Servis yöneticisi açılamadı. Bu komutu yönetici olarak çalıştır.".to_string())
    } else {
        Ok(Scm(handle))
    }
}

fn open_service(scm: &Scm, access: u32) -> Option<Service> {
    let name = wide(SERVICE_NAME);
    let handle = unsafe { OpenServiceW(scm.0, name.as_ptr(), access) };
    if handle.is_null() {
        None
    } else {
        Some(Service(handle))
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
        return Err(format!("Servis oluşturulamadı, kod {code}"));
    }
    let service = Service(handle);
    set_recovery(&service);
    Ok(service)
}

fn set_recovery(service: &Service) {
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
    unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            &failure as *const _ as *const c_void,
        );
    }
    let flag = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            &flag as *const _ as *const c_void,
        );
    }
}

fn stop_service(scm: &Scm) -> Result<(), String> {
    let Some(service) = open_service(scm, SERVICE_STOP | SERVICE_QUERY_STATUS) else {
        return Ok(());
    };
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_SERVICE_NOT_ACTIVE {
            // Servis zaten duruyorsa sorun değil.
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut current: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        if unsafe { QueryServiceStatus(service.0, &mut current) } == 0 {
            break;
        }
        if current.dwCurrentState == SERVICE_STOPPED || Instant::now() > deadline {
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
        run_icacls(&[
            &text,
            "/grant",
            "*S-1-5-32-545:(OI)(CI)M",
            "/T",
            "/C",
            "/Q",
        ])?;
    }
    Ok(())
}

fn run_icacls(args: &[&str]) -> Result<(), String> {
    let status = Command::new("icacls")
        .args(args)
        .status()
        .map_err(|e| format!("icacls çalıştırılamadı: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("icacls başarısız oldu (kod {:?})", status.code()))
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
