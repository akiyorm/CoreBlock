//! CoreBlock shared core: configuration, domain matching, crypto, IPC types
//! and the local block page. No Windows-only code lives here so the logic can
//! be unit tested on any platform.

pub mod blockpage;
pub mod config;
pub mod crypto;
pub mod domain;
pub mod ipc;
pub mod paths;
pub mod util;

pub const APP_NAME: &str = "CoreBlock";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
