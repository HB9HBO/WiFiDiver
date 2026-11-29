//! WifiDiver-Oberfläche (egui). Derselbe Code läuft nativ und als WebAssembly im Browser.

pub mod app;
pub mod history;
pub mod monitor_ui;
pub mod settings;
pub mod source;
pub mod spectrum;
pub mod table;
pub mod view;
pub mod waterfall;
pub mod wifi;

pub use app::{AppOptions, WdApp};
