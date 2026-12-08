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
            println!("CoreBlock v{}", coreblock_core::VERSION)
        }
        Some("--help") | Some("-h") => {
            println!(
                "CoreBlock v{}\n\nUsage:\n  CoreBlock            Open the desktop interface\n  CoreBlock --service  Run under the Windows service manager\n  CoreBlock run        Run in the console\n  CoreBlock install    Install and start the service (administrator)\n  CoreBlock uninstall  Remove the service (administrator)\n",
                coreblock_core::VERSION
            )
        }
        None => ui::run(),
        Some(arg) => {
            eprintln!("Unknown command: {arg}");
            std::process::exit(2);
        }
    }
}
