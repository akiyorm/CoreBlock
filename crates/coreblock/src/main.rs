#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod client;
mod ipc_server;
mod logger;
mod policy;
mod proxy;
mod service;
mod sni;
mod ui;
mod upstream;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--service") => service::run_dispatcher(),
        Some("install") => service::install(),
        Some("uninstall") => service::uninstall(),
        Some("run") => service::run_console(),
        Some("version") | Some("--version") => {
            println!("CoreBlock {}", coreblock_core::VERSION)
        }
        Some("--help") | Some("-h") => {
            println!(
                "CoreBlock {}\n\nKullanım:\n  CoreBlock            Arayüzü aç\n  CoreBlock --service  Windows servisi olarak çalış (SCM)\n  CoreBlock run        Konsolda çalıştır (geliştirme)\n  CoreBlock install    Servisi kur ve başlat (yönetici)\n  CoreBlock uninstall  Servisi kaldır (yönetici)\n",
                coreblock_core::VERSION
            )
        }
        _ => ui::run(),
    }
}
