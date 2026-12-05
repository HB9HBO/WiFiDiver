//! WifiDiver-Oberfläche (egui). Derselbe Code läuft nativ und als WebAssembly im Browser.

pub mod app;
pub mod density;
pub mod devices_ui;
pub mod history;
pub mod monitor_ui;
pub mod proto;
pub mod remote;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
pub mod settings;
pub mod source;
pub mod spectrum;
pub mod table;
#[cfg(not(target_arch = "wasm32"))]
pub mod tls;
pub mod view;
pub mod waterfall;
pub mod wifi;
pub mod ws;

pub use app::{AppOptions, WdApp};
