//! Protokoll von `e310d` (helper/e310): Spektrum-Server auf AD9361-Geräten mit Pluto-Firmware.
//!
//! Client → Server: Textzeilen `set key=value ...`, `start <lo_mhz> <hi_mhz>`, `stop`, `info`.
//! Server → Client: Rahmen `"E31D"`, u8 Typ, u8 Version, u16 0, u32 Länge, Nutzdaten.
//! SWEEP-Nutzdaten: `<IIddff` = seq, nbins, f0_hz, df_hz, dur_s, gain_db, dann nbins × i16
//! in 0.01 dB (-32768 = keine Daten).
//!
//! Hier nur Zerlegen und Erzeugen – ohne Netzwerk, damit es testbar ist und überall läuft.

use std::collections::BTreeMap;

use crate::Sweep;

pub const MAGIC: &[u8; 4] = b"E31D";
pub const DEFAULT_PORT: u16 = 7355;
pub const NO_DATA: i16 = -32768;
const HDR: usize = 12;
const SWEEP_HDR: usize = 4 + 4 + 8 + 8 + 4 + 4;
const MAX_FRAME: usize = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameType {
    Info,
    Sweep,
    Error,
    State,
    Unknown(u8),
}

impl From<u8> for FrameType {
    fn from(t: u8) -> Self {
        match t {
            1 => FrameType::Info,
            2 => FrameType::Sweep,
            3 => FrameType::Error,
            4 => FrameType::State,
            x => FrameType::Unknown(x),
        }
    }
}

impl FrameType {
    pub fn code(self) -> u8 {
        match self {
            FrameType::Info => 1,
            FrameType::Sweep => 2,
            FrameType::Error => 3,
            FrameType::State => 4,
            FrameType::Unknown(x) => x,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct OutOfSync;

impl std::fmt::Display for OutOfSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Datenstrom von e310d nicht synchron")
    }
}

impl std::error::Error for OutOfSync {}

/// Zerlegt den Datenstrom in Rahmen (Typ, Nutzdaten); Stücke dürfen beliebig geteilt ankommen.
#[derive(Default)]
pub struct FrameParser {
    buf: Vec<u8>,
}

impl FrameParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<(FrameType, Vec<u8>)>, OutOfSync> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut off = 0;
        while self.buf.len() - off >= HDR {
            let h = &self.buf[off..off + HDR];
            let n = u32::from_le_bytes([h[8], h[9], h[10], h[11]]) as usize;
            if &h[..4] != MAGIC || n > MAX_FRAME {
                self.buf.clear();
                return Err(OutOfSync);
            }
            if self.buf.len() - off < HDR + n {
                break;
            }
            out.push((
                FrameType::from(h[4]),
                self.buf[off + HDR..off + HDR + n].to_vec(),
            ));
            off += HDR + n;
        }
        self.buf.drain(..off);
        Ok(out)
    }
}

/// Rahmen erzeugen (für Tests und einen Simulator)
pub fn frame(t: FrameType, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HDR + payload.len());
    v.extend_from_slice(MAGIC);
    v.push(t.code());
    v.push(1);
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

/// Kopf eines SWEEP-Rahmens
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepHeader {
    pub seq: u32,
    pub nbins: u32,
    pub f0_hz: f64,
    pub df_hz: f64,
    pub dur_s: f32,
    pub gain_db: f32,
}

/// SWEEP-Nutzdaten → Sweep (MHz, dB, `NaN` für fehlende Werte)
pub fn decode_sweep(
    payload: &[u8],
    f_lo: f64,
    f_hi: f64,
    timestamp: f64,
) -> Option<(SweepHeader, Sweep)> {
    if payload.len() < SWEEP_HDR {
        return None;
    }
    let u32_at = |o: usize| u32::from_le_bytes(payload[o..o + 4].try_into().unwrap());
    let f64_at = |o: usize| f64::from_le_bytes(payload[o..o + 8].try_into().unwrap());
    let f32_at = |o: usize| f32::from_le_bytes(payload[o..o + 4].try_into().unwrap());
    let h = SweepHeader {
        seq: u32_at(0),
        nbins: u32_at(4),
        f0_hz: f64_at(8),
        df_hz: f64_at(16),
        dur_s: f32_at(24),
        gain_db: f32_at(28),
    };
    let n = h.nbins as usize;
    let data = &payload[SWEEP_HDR..];
    if data.len() < 2 * n {
        return None;
    }
    let power_db = data[..2 * n]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| {
            let v = i16::from_le_bytes(b);
            if v == NO_DATA {
                f32::NAN
            } else {
                v as f32 * 0.01
            }
        })
        .collect();
    let s = Sweep {
        f0_mhz: h.f0_hz / 1e6,
        df_mhz: h.df_hz / 1e6,
        power_db,
        f_lo,
        f_hi,
        timestamp,
        duration: h.dur_s,
    };
    Some((h, s))
}

/// SWEEP-Nutzdaten erzeugen (für Tests und einen Simulator)
pub fn encode_sweep(
    seq: u32,
    f0_hz: f64,
    df_hz: f64,
    values_db: &[f32],
    dur_s: f32,
    gain_db: f32,
) -> Vec<u8> {
    let mut v = Vec::with_capacity(SWEEP_HDR + 2 * values_db.len());
    v.extend_from_slice(&seq.to_le_bytes());
    v.extend_from_slice(&(values_db.len() as u32).to_le_bytes());
    v.extend_from_slice(&f0_hz.to_le_bytes());
    v.extend_from_slice(&df_hz.to_le_bytes());
    v.extend_from_slice(&dur_s.to_le_bytes());
    v.extend_from_slice(&gain_db.to_le_bytes());
    for &x in values_db {
        let q = if x.is_nan() {
            NO_DATA
        } else {
            (x * 100.0).round().clamp(-32767.0, 32767.0) as i16
        };
        v.extend_from_slice(&q.to_le_bytes());
    }
    v
}

/// INFO-Text `key=value` je Zeile
pub fn parse_info(payload: &[u8]) -> BTreeMap<String, String> {
    String::from_utf8_lossy(payload)
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// Verstärkungsregelung des AD9361
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum GainMode {
    Manual,
    SlowAttack,
    FastAttack,
    Hybrid,
}

impl GainMode {
    pub const ALL: [GainMode; 4] = [
        GainMode::Manual,
        GainMode::SlowAttack,
        GainMode::FastAttack,
        GainMode::Hybrid,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            GainMode::Manual => "manual",
            GainMode::SlowAttack => "slow_attack",
            GainMode::FastAttack => "fast_attack",
            GainMode::Hybrid => "hybrid",
        }
    }
}

/// Einstellungen des E310; Standardwerte wie in der Python-Version
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct E310Settings {
    pub host: String,
    pub port: u16,
    /// Abtastrate in MS/s
    pub rate_msps: f32,
    pub gain_mode: GainMode,
    pub gain_db: f32,
    pub fft_size: u32,
    pub averages: u32,
    /// genutzter Anteil der Bandbreite pro Schritt
    pub usable: f32,
    /// Einschwingzeit nach dem Umstimmen in ms
    pub settle_ms: f32,
    /// höchstens so viele Sweeps/s (0 = frei)
    pub max_rate: u32,
    /// höchstens so viele Werte pro Sweep (Max-Pooling im Gerät)
    pub max_bins: u32,
    /// RF-Eingang (leer = unverändert)
    pub rf_port: String,
}

impl Default for E310Settings {
    fn default() -> Self {
        Self {
            host: "192.168.10.11".into(),
            port: DEFAULT_PORT,
            rate_msps: 30.72,
            gain_mode: GainMode::Manual,
            gain_db: 50.0,
            fft_size: 1024,
            averages: 16,
            usable: 0.75,
            settle_ms: 0.1,
            max_rate: 25,
            max_bins: 4096,
            rf_port: String::new(),
        }
    }
}

impl E310Settings {
    /// `key=value` aller Geräteeinstellungen (ohne Adresse/Port); RF-Port nur, wenn gesetzt
    pub fn args(&self) -> Vec<(&'static str, String)> {
        let mut v = vec![
            ("rate", fmt_g(self.rate_msps)),
            ("gain_mode", self.gain_mode.as_str().to_string()),
            ("gain", format!("{:.0}", self.gain_db)),
            ("fft", self.fft_size.to_string()),
            ("avg", self.averages.to_string()),
            ("usable", format!("{:.3}", self.usable)),
            ("settle", format!("{:.0}", self.settle_ms * 1000.0)),
            ("max_rate", self.max_rate.to_string()),
            ("max_bins", self.max_bins.to_string()),
        ];
        let port = self.rf_port.trim();
        if !port.is_empty() {
            v.push(("port", port.to_string()));
        }
        v
    }

    /// `set`-Befehl nur mit den gegenüber `old` geänderten Werten; `None` = nichts geändert.
    /// e310d übernimmt alle Werte im laufenden Betrieb.
    pub fn diff_command(&self, old: &E310Settings) -> Option<String> {
        let old: Vec<_> = old.args();
        let changed: Vec<String> = self
            .args()
            .into_iter()
            .filter(|kv| !old.contains(kv))
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        (!changed.is_empty()).then(|| format!("set {}", changed.join(" ")))
    }

    /// Vollständiger `set`-Befehl (ohne Zeilenende)
    pub fn set_command(&self) -> String {
        let kv: Vec<String> = self
            .args()
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        format!("set {}", kv.join(" "))
    }
}

pub fn start_command(lo_mhz: f64, hi_mhz: f64) -> String {
    format!("start {lo_mhz:.6} {hi_mhz:.6}")
}

/// Zahl ohne überflüssige Nullen (30.72, 20)
fn fmt_g(x: f32) -> String {
    let s = format!("{x:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_chunks() {
        let mut data = frame(FrameType::Info, b"fmin_mhz=70\nfmax_mhz=6000\n");
        data.extend(frame(
            FrameType::Sweep,
            &encode_sweep(1, 2400.015e6, 30e3, &[-70.0, -60.5, f32::NAN], 0.03, 50.0),
        ));
        data.extend(frame(FrameType::Error, "ungültig".as_bytes()));
        let mut p = FrameParser::default();
        let mut out = Vec::new();
        for c in data.chunks(7) {
            out.extend(p.feed(c).unwrap());
        }
        let types: Vec<_> = out.iter().map(|(t, _)| *t).collect();
        assert_eq!(types, [FrameType::Info, FrameType::Sweep, FrameType::Error]);

        let info = parse_info(&out[0].1);
        assert_eq!(info["fmin_mhz"], "70");
        assert_eq!(info["fmax_mhz"], "6000");

        let (h, s) = decode_sweep(&out[1].1, 2400.0, 2500.0, 0.0).unwrap();
        assert_eq!(h.gain_db, 50.0);
        assert!((s.freq(0) - 2400.015).abs() < 1e-9);
        assert!((s.freq(2) - 2400.075).abs() < 1e-9);
        assert!((s.power_db[0] + 70.0).abs() < 1e-4);
        assert!((s.power_db[1] + 60.5).abs() < 1e-4);
        assert!(s.power_db[2].is_nan());
        assert_eq!(String::from_utf8_lossy(&out[2].1), "ungültig");
    }

    #[test]
    fn out_of_sync() {
        let mut p = FrameParser::default();
        let mut d = b"XXXX".to_vec();
        d.extend([0u8; 20]);
        assert_eq!(p.feed(&d), Err(OutOfSync));
    }

    #[test]
    fn truncated_sweep_rejected() {
        let mut p = encode_sweep(1, 0.0, 1.0, &[1.0, 2.0], 0.0, 0.0);
        p.pop();
        assert!(decode_sweep(&p, 0.0, 1.0, 0.0).is_none());
    }

    #[test]
    fn commands() {
        let s = E310Settings::default();
        let c = s.set_command();
        for kv in [
            "rate=30.72",
            "gain_mode=manual",
            "gain=50",
            "fft=1024",
            "avg=16",
            "usable=0.750",
            "settle=100",
            "max_rate=25",
            "max_bins=4096",
        ] {
            assert!(c.split(' ').any(|w| w == kv), "{kv} fehlt in {c}");
        }
        assert!(!c.contains("port="));
        assert_eq!(
            start_command(2400.0, 2500.0),
            "start 2400.000000 2500.000000"
        );
        assert_eq!(fmt_g(20.0), "20");

        let mut n = s.clone();
        assert_eq!(n.diff_command(&s), None);
        n.gain_db = 33.0;
        n.averages = 8;
        assert_eq!(n.diff_command(&s).as_deref(), Some("set gain=33 avg=8"));
        n.host = "anders".into(); // Adresse ist kein Geräteparameter
        n.gain_db = 50.0;
        assert_eq!(n.diff_command(&s).as_deref(), Some("set avg=8"));
    }
}
