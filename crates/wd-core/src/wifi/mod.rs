//! WLAN: Datenmodell eines Access Points, Auswertung der Beacon-Elemente, Demo-Umgebung.
//! Plattformunabhängig (auch WebAssembly); das Scannen selbst steckt in `wd-wifi`.

pub mod ap;
pub mod demo;
pub mod details;
pub mod ies;

pub use ap::{AccessPoint, Mac};
