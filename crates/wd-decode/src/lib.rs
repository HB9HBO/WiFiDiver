//! Decoder-Schnittstelle (§5.5): Ein Decoder nimmt rohe Pakete eines Empfängers entgegen und liefert
//! einheitliche Ereignisse (Protokoll, Gerät, Kanal, Pegel, Felder). Die Oberfläche zeigt sie
//! generisch als Geräte- und Ereignisliste, ohne eigene Ansicht pro Decoder.
//!
//! Neue Decoder setzen [`Decoder`] um und werden in [`all`] eingetragen (Cargo-Feature je Decoder).

#[cfg(feature = "ble")]
pub mod ble;
#[cfg(feature = "ble")]
mod company;
#[cfg(feature = "ieee802154")]
pub mod ieee802154;

/// Herkunft und Metadaten eines rohen Pakets
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Medium {
    /// BLE-Advertising aus einem Scanner (ESP32): Adresse und Art kommen vom Controller,
    /// `data` sind die AD-Strukturen
    BleAdv {
        addr: [u8; 6],
        /// 0 öffentlich, 1 zufällig, 2/3 aufgelöste Identität
        addr_type: u8,
        /// Eigenschaften des Berichts (HCI LE Extended Advertising Report, Bit 4 = Legacy)
        props: u8,
        /// primäres/sekundäres PHY (1 = 1M, 2 = 2M, 3 = Coded, 0 = keins)
        phy: (u8, u8),
    },
    /// IEEE-802.15.4-PSDU ohne FCS
    Ieee802154 { lqi: u8 },
}

/// Rohes Paket eines Empfängers
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Packet {
    /// Zeit in Sekunden (Uhr der Anwendung)
    pub t: f64,
    /// Zeitstempel des Empfängers in µs (für genaue Abstände), falls vorhanden
    pub t_dev_us: Option<i64>,
    /// Kanal im Protokoll (802.15.4: 11–26; BLE-Scanner melden keinen)
    pub channel: Option<u16>,
    pub rssi: Option<f32>,
    pub medium: Medium,
    pub data: Vec<u8>,
}

/// Ergebnis eines Decoders
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Event {
    pub t: f64,
    /// z.B. "BLE", "Zigbee", "Thread", "802.15.4", "Remote ID"
    pub protocol: &'static str,
    /// eindeutiger Geräteschlüssel (Adresse); `None` = keinem Gerät zuzuordnen (z.B. ACK)
    pub device: Option<String>,
    /// Paketart, z.B. "ADV_IND", "Daten", "Beacon"
    pub kind: String,
    /// Gerätename, falls im Paket
    pub name: Option<String>,
    /// Hersteller oder Geräteart (kurz)
    pub vendor: Option<String>,
    pub channel: Option<u16>,
    pub freq_mhz: Option<f32>,
    pub rssi: Option<f32>,
    /// Inhalt in einer Zeile
    pub summary: String,
    /// alle dekodierten Felder (Schlüssel, Wert)
    pub fields: Vec<(String, String)>,
}

impl Event {
    pub fn field(&mut self, k: &str, v: impl Into<String>) {
        self.fields.push((k.into(), v.into()));
    }
}

pub trait Decoder: Send {
    /// Anzeigename des Decoders
    fn name(&self) -> &'static str;
    /// `None`: Paket gehört nicht zu diesem Decoder
    fn decode(&mut self, p: &Packet) -> Option<Event>;
}

/// alle eingebauten Decoder
#[allow(unused_mut, clippy::vec_init_then_push)]
pub fn all() -> Vec<Box<dyn Decoder>> {
    let mut v: Vec<Box<dyn Decoder>> = Vec::new();
    #[cfg(feature = "ble")]
    v.push(Box::new(ble::BleAdvDecoder));
    #[cfg(feature = "ieee802154")]
    v.push(Box::new(ieee802154::Ieee802154Decoder::default()));
    v
}

/// Paket durch alle Decoder schicken; der erste, der es versteht, liefert das Ereignis
pub fn decode(decoders: &mut [Box<dyn Decoder>], p: &Packet) -> Option<Event> {
    decoders.iter_mut().find_map(|d| d.decode(p))
}

pub(crate) fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Adresse mit Doppelpunkten, Bytes in der gegebenen Reihenfolge
pub(crate) fn colon(d: &[u8]) -> String {
    d.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}
