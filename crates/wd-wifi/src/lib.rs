//! WLAN-Scan (nur nativ). Linux: nl80211 direkt über Netlink; macOS: CoreWLAN.

#[cfg(target_os = "macos")]
pub mod corewlan;
#[cfg(target_os = "macos")]
pub mod location;
#[cfg(target_os = "linux")]
pub mod monitor;
#[cfg(target_os = "linux")]
pub mod nl80211;
pub mod oui;
pub mod scanner;

pub use scanner::{IfaceInfo, WifiEvent, WifiScanner, interfaces};
