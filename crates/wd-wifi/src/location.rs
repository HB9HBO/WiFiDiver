//! macOS: Freigabe der Ortungsdienste. Ohne sie liefert CoreWLAN keine SSIDs und BSSIDs.
//!
//! Die Anfrage zeigt nur dann einen Dialog, wenn das Programm als App-Bündel mit
//! `NSLocationWhenInUseUsageDescription` im `Info.plist` läuft (siehe `packaging/macos`).

use objc2::rc::Retained;
use objc2_core_location::{CLAuthorizationStatus, CLLocationManager};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// noch nicht gefragt
    Unknown,
    Denied,
    Allowed,
}

fn manager() -> Retained<CLLocationManager> {
    // SAFETY: einfacher Konstruktor
    unsafe { CLLocationManager::new() }
}

/// Aktueller Stand der Freigabe
pub fn access() -> Access {
    // SAFETY: Eigenschaft lesen
    match unsafe { manager().authorizationStatus() } {
        CLAuthorizationStatus::AuthorizedAlways | CLAuthorizationStatus::AuthorizedWhenInUse => {
            Access::Allowed
        }
        CLAuthorizationStatus::NotDetermined => Access::Unknown,
        _ => Access::Denied,
    }
}

/// Freigabe anfragen (einmal beim Start auf dem Hauptthread). Der Manager muss leben, bis der
/// Benutzer geantwortet hat – er wird deshalb absichtlich nie freigegeben.
pub fn request() {
    if access() != Access::Unknown {
        return;
    }
    let m = manager();
    // SAFETY: Anfrage auf dem Hauptthread, Antwort kommt über die Run-Loop der Oberfläche
    unsafe { m.requestWhenInUseAuthorization() };
    std::mem::forget(m);
}
