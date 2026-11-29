//! WLAN-Scan (nur nativ). Linux: nl80211 direkt über Netlink; andere Plattformen folgen.

#[cfg(target_os = "linux")]
pub mod monitor;
#[cfg(target_os = "linux")]
pub mod nl80211;
pub mod oui;
pub mod scanner;

pub use scanner::{IfaceInfo, WifiEvent, WifiScanner, interfaces};
