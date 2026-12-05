//! Protokoll zwischen Server (`wifidiver --server`) und Oberfläche (Browser oder nativ) über
//! WebSocket.
//!
//! * Server → Oberfläche, binär: Spektrumszeilen (25/s, Maximum aller Sweeps der letzten 40 ms auf
//!   dem Anzeigeraster), 1 Byte pro Wert in 0,5-dB-Stufen – ca. 300 kbit/s bei 1500 Punkten.
//! * Server → Oberfläche, Text (JSON): Zustand der Quelle ([`Status`]), alle 0,5 s und nach jeder
//!   Änderung.
//! * Server → Oberfläche, binär: WLAN ([`WifiMsg`], postcard) – Scan-Ergebnisse, Verbindung,
//!   Monitormodus.
//! * Oberfläche → Server, Text (JSON): Befehle ([`ToServer`]).

use serde::{Deserialize, Serialize};
use wd_core::Sweep;
use wd_core::e310::E310Settings;
use wd_core::hackrf::HackrfSettings;
use wd_core::uhd::UhdSettings;
use wd_core::wifi::AccessPoint;
use wd_core::wifi::link::LinkInfo;
use wd_core::wifi::monitor::Snapshot;

/// Pfad des WebSockets
pub const WS_PATH: &str = "/ws";
/// Standard-Port des Servers
pub const DEFAULT_PORT: u16 = 8090;

/// Befehle der Oberfläche an den Server
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToServer {
    /// Quelle für den Bereich starten bzw. neu starten
    Start {
        lo: f64,
        hi: f64,
    },
    Stop,
    /// Quelle am Server wählen ("demo", "e310", "hackrf", "uhd")
    Kind {
        kind: String,
    },
    E310 {
        s: E310Settings,
    },
    Hackrf {
        s: HackrfSettings,
    },
    Uhd {
        s: UhdSettings,
    },
    DemoRate {
        rate: f32,
    },
    /// WLAN-Scan am Server ein/aus und einstellen (`iface` leer = automatisch)
    Wifi {
        on: bool,
        iface: String,
        interval_s: f32,
        paused: bool,
    },
    /// Monitormodus am Server starten (Kanalliste in MHz)
    MonStart {
        iface: String,
        freqs: Vec<u32>,
        dwell_ms: u32,
    },
    MonHop {
        freqs: Vec<u32>,
        dwell_ms: u32,
    },
    MonStop,
    /// Zusatzempfänger (ESP32) am Server ein/aus und einstellen
    Aux {
        on: bool,
        cfg: crate::devices_ui::AuxSettings,
    },
}

/// WLAN-Interface am Server
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoteIface {
    pub name: String,
    /// steht im Monitormodus
    pub monitor: bool,
    /// mit einem Netz verbunden (Monitormodus kann den Kanal nicht wechseln)
    #[serde(default)]
    pub connected: bool,
    /// für den Monitormodus freigegebene Frequenzen (MHz)
    pub freqs: Vec<u32>,
}

/// Zustand der Quelle am Server
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// verfügbare Quellen: (Schlüssel, Anzeigename)
    pub kinds: Vec<(String, String)>,
    pub kind: String,
    pub running: bool,
    /// Zustand (Verbinden …) bzw. letzter Fehler
    pub state: String,
    pub error: String,
    /// Statuszeile der Quelle (Sweeps/s, Werte, Bereich)
    pub text: String,
    /// Frequenzbereich des Geräts (MHz)
    pub device: (f64, f64),
    pub range: (f64, f64),
    pub e310: E310Settings,
    pub hackrf: HackrfSettings,
    pub uhd: UhdSettings,
    pub demo_rate: f32,
    /// angemeldete Oberflächen
    pub clients: usize,
    pub wifi_ifaces: Vec<RemoteIface>,
    pub mon_running: bool,
    /// Grund, warum der Monitormodus endete bzw. nicht startete
    pub mon_error: String,
    /// Zusatzempfänger (ESP32) läuft am Server
    pub aux_running: bool,
}

/// WLAN-Nachricht des Servers (binär)
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum WifiMsg {
    /// vollständige Liste eines Scans
    Aps {
        iface: String,
        aps: Vec<AccessPoint>,
    },
    /// Hinweis des Scanners, leer = alles normal
    Status(String),
    Link(Box<LinkInfo>),
    Error(String),
    /// Monitormodus (zweimal pro Sekunde)
    Snapshot(Box<Snapshot>),
    /// Monitormodus beendet (Grund)
    MonEnd(String),
    /// Zusatzempfänger am Server (gesammelt seit dem letzten Versand)
    Aux(Vec<AuxEvent>),
}

/// Kennung des Zusatzempfängers
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AuxInfo {
    pub port: String,
    pub chip: String,
    pub firmware: String,
    pub ble: bool,
    pub ieee802154: bool,
}

/// Zähler des Zusatzempfängers (seit dessen Start)
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AuxStatus {
    pub channel: u16,
    pub ble: u64,
    pub ieee802154: u64,
    pub lost: u64,
}

/// Meldung des Zusatzempfängers, lokal oder vom Server; dekodiert wird in der Oberfläche
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AuxEvent {
    Info(AuxInfo),
    Status(AuxStatus),
    Packet(wd_decode::Packet),
    Error(String),
}

#[cfg(not(target_arch = "wasm32"))]
impl From<wd_aux::AuxMsg> for AuxEvent {
    fn from(m: wd_aux::AuxMsg) -> Self {
        use wd_aux::AuxMsg;
        match m {
            AuxMsg::Info(i) => AuxEvent::Info(AuxInfo {
                port: i.port,
                chip: i.chip,
                firmware: i.firmware,
                ble: i.ble,
                ieee802154: i.ieee802154,
            }),
            AuxMsg::Status(s) => AuxEvent::Status(AuxStatus {
                channel: s.channel,
                ble: s.ble,
                ieee802154: s.ieee802154,
                lost: s.lost,
            }),
            AuxMsg::Packet(p) => AuxEvent::Packet(p),
            AuxMsg::Error(e) => AuxEvent::Error(e),
        }
    }
}

const WIFI_MAGIC: u8 = b'W';

pub fn encode_wifi(m: &WifiMsg) -> Vec<u8> {
    let mut out = vec![WIFI_MAGIC];
    // kann nur bei nicht darstellbaren Typen scheitern; die gibt es hier nicht
    out.extend(postcard::to_allocvec(m).unwrap_or_default());
    out
}

pub fn decode_wifi(b: &[u8]) -> Option<WifiMsg> {
    match b.split_first() {
        Some((&WIFI_MAGIC, rest)) => postcard::from_bytes(rest).ok(),
        _ => None,
    }
}

/// Nachricht des Servers (Text)
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToClient {
    Status(Box<Status>),
    /// Anmeldung abgelehnt (danach schliesst der Server die Verbindung)
    Denied {
        reason: String,
    },
}

const ROW_MAGIC: u8 = b'R';
const ROW_VERSION: u8 = 1;
const ROW_HEADER: usize = 2 + 8 + 8 + 4 + 4;
/// Stufe der Quantisierung (dB)
pub const ROW_STEP: f32 = 0.5;

/// Spektrumszeile (gleichmässiges Raster über `lo..hi`, Werte in dB, NaN = keine Daten) packen:
/// Kopf, dann 1 Byte pro Wert (0 = keine Daten, sonst `base + (q − 1) · 0,5 dB`).
pub fn encode_row(lo: f64, hi: f64, values: &[f32]) -> Vec<u8> {
    let base = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(f32::INFINITY, f32::min);
    let base = if base.is_finite() { base.floor() } else { 0.0 };
    let mut out = Vec::with_capacity(ROW_HEADER + values.len());
    out.push(ROW_MAGIC);
    out.push(ROW_VERSION);
    out.extend_from_slice(&lo.to_le_bytes());
    out.extend_from_slice(&hi.to_le_bytes());
    out.extend_from_slice(&(values.len() as u32).to_le_bytes());
    out.extend_from_slice(&base.to_le_bytes());
    out.extend(values.iter().map(|&v| {
        if v.is_finite() {
            (((v - base) / ROW_STEP).round() + 1.0).clamp(1.0, 255.0) as u8
        } else {
            0
        }
    }));
    out
}

/// Gegenstück zu [`encode_row`]; ergibt einen Sweep auf dem Raster der Zeile
pub fn decode_row(b: &[u8], timestamp: f64) -> Option<Sweep> {
    if b.len() < ROW_HEADER || b[0] != ROW_MAGIC || b[1] != ROW_VERSION {
        return None;
    }
    let f64_at = |i: usize| f64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let lo = f64_at(2);
    let hi = f64_at(10);
    let n = u32::from_le_bytes(b[18..22].try_into().unwrap()) as usize;
    let base = f32::from_le_bytes(b[22..26].try_into().unwrap());
    let q = b.get(ROW_HEADER..ROW_HEADER + n)?;
    if n == 0 || hi <= lo {
        return None;
    }
    let df = (hi - lo) / n as f64;
    Some(Sweep {
        f0_mhz: lo + df / 2.0,
        df_mhz: df,
        power_db: q
            .iter()
            .map(|&x| {
                if x == 0 {
                    f32::NAN
                } else {
                    base + (x - 1) as f32 * ROW_STEP
                }
            })
            .collect(),
        f_lo: lo,
        f_hi: hi,
        timestamp,
        duration: 0.04,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_roundtrip() {
        let v = vec![-95.2, f32::NAN, -40.26, -120.0];
        let b = encode_row(2400.0, 2500.0, &v);
        assert_eq!(b.len(), ROW_HEADER + 4);
        let s = decode_row(&b, 1.0).unwrap();
        assert_eq!(s.power_db.len(), 4);
        assert!((s.power_db[0] - -95.2).abs() <= 0.25);
        assert!(s.power_db[1].is_nan());
        assert!((s.power_db[2] - -40.26).abs() <= 0.25);
        assert!((s.power_db[3] - -120.0).abs() <= 0.25);
        assert_eq!(s.f0_mhz, 2400.0 + 12.5);
        assert!(decode_row(&b[..10], 0.0).is_none());
    }

    #[test]
    fn json_commands() {
        let c = serde_json::to_string(&ToServer::Start { lo: 1.0, hi: 2.0 }).unwrap();
        assert_eq!(c, r#"{"t":"start","lo":1.0,"hi":2.0}"#);
        let back: ToServer = serde_json::from_str(r#"{"t":"stop"}"#).unwrap();
        assert!(matches!(back, ToServer::Stop));
        let st = ToClient::Status(Box::default());
        let txt = serde_json::to_string(&st).unwrap();
        assert!(matches!(
            serde_json::from_str::<ToClient>(&txt).unwrap(),
            ToClient::Status(_)
        ));
    }

    #[test]
    fn wifi_roundtrip() {
        let aps = wd_core::wifi::demo::DemoWifi::default().scan();
        let n = aps.len();
        let b = encode_wifi(&WifiMsg::Aps {
            iface: "wlan0".into(),
            aps: aps.clone(),
        });
        assert_eq!(b[0], b'W');
        assert!(decode_row(&b, 0.0).is_none());
        match decode_wifi(&b) {
            Some(WifiMsg::Aps { iface, aps: back }) => {
                assert_eq!(iface, "wlan0");
                assert_eq!(back.len(), n);
                assert_eq!(back, aps);
            }
            other => panic!("{other:?}"),
        }
        let snap = Snapshot {
            t: 12.5,
            freq: 2412,
            ..Default::default()
        };
        let b = encode_wifi(&WifiMsg::Snapshot(Box::new(snap)));
        assert!(
            matches!(decode_wifi(&b), Some(WifiMsg::Snapshot(s)) if s.t == 12.5 && s.freq == 2412)
        );
    }
}
