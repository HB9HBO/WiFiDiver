//! SDR-Quellen, die Threads oder Netzwerk brauchen (nur nativ).
//!
//! Jede Quelle liefert [`SdrEvent`]s über einen Kanal; die Oberfläche holt sie pro Bild ab.

use std::collections::BTreeMap;

use wd_core::Sweep;

pub mod e310;
pub mod hackrf;
pub mod uhd;

#[derive(Debug)]
pub enum SdrEvent {
    Sweep(Sweep),
    /// Geräteangaben (key=value)
    Info(BTreeMap<String, String>),
    /// Zustandstext (Verbinden, keine Daten, …); leer = alles normal
    State(String),
    /// Fehler; bei einem Verbindungsfehler ist die Quelle danach gestoppt
    Error(String),
    /// Verbindung beendet (nach Fehler oder `stop`)
    Stopped,
}

/// Sekunden seit 1970 (gemeinsame Zeitbasis der Quellen)
pub fn now_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
