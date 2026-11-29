//! Aktuelle WLAN-Verbindung (Verbindung-Tab): Rohdaten aus nl80211 (Station, Survey) und ihre
//! Aufbereitung. Zähler werden zwischen zwei Abfragen differenziert, damit aktuelle Raten
//! angezeigt werden statt Summen seit dem Verbindungsaufbau.

use super::ap::{AccessPoint, Mac};
use super::details::Section;

/// Datenrate eines Pakets (nl80211 rate_info)
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RateInfo {
    /// in 100 kbit/s
    pub rate: u32,
    /// 4 = 802.11n, 5 = ac, 6 = ax, 7 = be, 0 = Legacy
    pub generation: u8,
    pub mcs: Option<u8>,
    pub nss: Option<u8>,
    pub width: Option<u32>,
    pub short_gi: bool,
    /// HE/EHT-Guard-Intervall: 0 = 0,8 µs, 1 = 1,6 µs, 2 = 3,2 µs
    pub gi: Option<u8>,
}

impl RateInfo {
    /// z.B. „866.7 Mbit/s (802.11ac, MCS 9, 2 Ströme, 80 MHz, kurzes GI)“
    pub fn describe(&self) -> String {
        let mbit = self.rate as f64 / 10.0;
        let mut s = if mbit.fract() == 0.0 {
            format!("{mbit:.0} Mbit/s")
        } else {
            format!("{mbit:.1} Mbit/s")
        };
        let mut d: Vec<String> = Vec::new();
        match self.generation {
            7 => d.push("802.11be".into()),
            6 => d.push("802.11ax".into()),
            5 => d.push("802.11ac".into()),
            4 => d.push("802.11n".into()),
            _ => {}
        }
        if let Some(m) = self.mcs {
            d.push(format!("MCS {m}"));
        }
        let nss = self.nss.or_else(|| {
            (self.generation == 4)
                .then(|| self.mcs.map(|m| m / 8 + 1))
                .flatten()
        });
        if let Some(n) = nss {
            d.push(if n == 1 {
                "1 Strom".into()
            } else {
                format!("{n} Ströme")
            });
        }
        if let Some(w) = self.width {
            d.push(format!("{w} MHz"));
        }
        if self.short_gi {
            d.push("kurzes GI".into());
        }
        if let Some(g) = self.gi {
            d.push(
                match g {
                    0 => "GI 0,8 µs",
                    1 => "GI 1,6 µs",
                    2 => "GI 3,2 µs",
                    _ => "GI ?",
                }
                .into(),
            );
        }
        if !d.is_empty() {
            s += &format!(" ({})", d.join(", "));
        }
        s
    }
}

/// Angaben zum verbundenen AP aus Sicht dieses Geräts (nl80211 station info)
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StationInfo {
    pub mac: Mac,
    pub inactive_ms: Option<u32>,
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    pub rx_packets: Option<u32>,
    pub tx_packets: Option<u32>,
    pub tx_retries: Option<u32>,
    pub tx_failed: Option<u32>,
    pub rx_drop_misc: Option<u64>,
    pub signal: Option<i8>,
    pub signal_avg: Option<i8>,
    /// Signal je Antenne
    pub chains: Vec<i8>,
    pub tx_rate: Option<RateInfo>,
    pub rx_rate: Option<RateInfo>,
    pub connected_s: Option<u32>,
    pub authorized: Option<bool>,
    pub expected_kbps: Option<u32>,
    pub dtim: Option<u8>,
    pub beacon_interval: Option<u16>,
    pub beacon_rx: Option<u64>,
    pub beacon_signal_avg: Option<i8>,
}

/// Kanalmessung (nl80211 survey) des benutzten Kanals
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SurveyInfo {
    pub freq: u32,
    pub noise: Option<i8>,
    pub active_ms: Option<u64>,
    pub busy_ms: Option<u64>,
    pub rx_ms: Option<u64>,
    pub tx_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LinkInfo {
    pub iface: String,
    pub ssid: String,
    /// Frequenz laut Interface (MHz)
    pub freq: Option<u32>,
    pub station: Option<StationInfo>,
    pub survey: Option<SurveyInfo>,
    /// Zeitpunkt der Abfrage in s (nur Differenzen zählen)
    pub t: f64,
}

impl LinkInfo {
    pub fn connected(&self) -> bool {
        self.station.is_some()
    }

    pub fn bssid(&self) -> Option<Mac> {
        self.station.as_ref().map(|s| s.mac)
    }
}

fn bytes(n: Option<u64>) -> String {
    let Some(n) = n else { return "–".into() };
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if v < 1024.0 || unit == "TB" {
            return if unit == "B" {
                format!("{v:.0} B")
            } else {
                format!("{v:.1} {unit}")
            };
        }
        v /= 1024.0;
    }
    unreachable!()
}

fn duration(s: Option<u32>) -> String {
    let Some(s) = s else { return "–".into() };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h} h {m:02} min")
    } else if m > 0 {
        format!("{m} min {s:02} s")
    } else {
        format!("{s} s")
    }
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map_or("–".into(), |v| v.to_string())
}

/// Bildet aus aufeinanderfolgenden Abfragen die Anzeige; merkt sich die vorige für Raten.
#[derive(Default)]
pub struct ConnectionView {
    prev: Option<LinkInfo>,
    last: Option<LinkInfo>,
}

impl ConnectionView {
    /// Neue Abfrage übernehmen
    pub fn push(&mut self, info: LinkInfo) {
        self.prev = self.last.take();
        self.last = Some(info);
    }

    pub fn clear(&mut self) {
        self.prev = None;
        self.last = None;
    }

    pub fn last(&self) -> Option<&LinkInfo> {
        self.last.as_ref()
    }

    /// Titel und Abschnitte; `aps` = letzter Scan (für Kanal, Sicherheit, Roaming-Kandidaten)
    pub fn sections(&self, aps: &[AccessPoint]) -> (String, Vec<Section>) {
        let Some(info) = &self.last else {
            return ("Noch keine Abfrage der Verbindung".into(), Vec::new());
        };
        let Some(st) = &info.station else {
            return (format!("Nicht verbunden ({})", info.iface), Vec::new());
        };
        let prev = self
            .prev
            .as_ref()
            .filter(|p| p.bssid() == Some(st.mac) && info.t > p.t);
        let dt = prev.map_or(0.0, |p| info.t - p.t);
        let pst = prev.and_then(|p| p.station.as_ref());
        // Zuwachs eines Zählers seit der vorigen Abfrage
        let delta = |f: fn(&StationInfo) -> Option<u64>| -> Option<f64> {
            let (a, b) = (f(pst?)?, f(st)?);
            (b >= a).then_some((b - a) as f64)
        };
        let ap = aps.iter().find(|a| a.bssid == st.mac);
        let ssid = if info.ssid.is_empty() {
            ap.map_or(String::new(), |a| a.ssid.clone())
        } else {
            info.ssid.clone()
        };

        let mut conn = Section::new("Verbindung");
        conn.add(
            "Status",
            if st.authorized == Some(true) {
                "verbunden (autorisiert)"
            } else {
                "verbunden"
            },
        );
        conn.add("Interface", info.iface.clone());
        conn.add(
            "SSID",
            if ssid.is_empty() {
                "<versteckt>".to_string()
            } else {
                ssid.clone()
            },
        );
        conn.add("BSSID", st.mac.to_string());
        if let Some(ap) = ap {
            if !ap.vendor.is_empty() {
                conn.add("Hersteller", ap.vendor.clone());
            }
            conn.add(
                "Band / Kanal",
                format!(
                    "{}, Kanal {}, {} MHz",
                    ap.band().map_or("?", |b| b.label()),
                    ap.channel(),
                    ap.width
                ),
            );
            conn.add("Wi-Fi-Generation", ap.generation_label());
            conn.add("Sicherheit", ap.security.clone());
        } else if let Some(f) = info.freq {
            conn.add("Frequenz", format!("{f} MHz"));
        }
        conn.add("Verbunden seit", duration(st.connected_s));
        conn.add(
            "Beacon-Intervall",
            st.beacon_interval.map_or("–".into(), |b| {
                format!("{b} TU ({:.1} ms)", b as f32 * 1.024)
            }),
        );
        conn.add("DTIM-Periode", opt(st.dtim));

        let mut radio = Section::new("Funk");
        let sig = st.signal.or(st.beacon_signal_avg);
        radio.add("Signal", sig.map_or("–".into(), |s| format!("{s} dBm")));
        if st.chains.len() > 1 {
            let c: Vec<String> = st.chains.iter().map(|c| c.to_string()).collect();
            radio.add("Signal pro Antenne", format!("{} dBm", c.join(" / ")));
        }
        if let Some(a) = st.signal_avg {
            radio.add("Signal (Mittel)", format!("{a} dBm"));
        }
        let sv = info.survey.as_ref();
        if let Some(n) = sv.and_then(|s| s.noise) {
            radio.add("Rauschboden", format!("{n} dBm"));
            if let Some(s) = sig {
                radio.add("SNR", format!("{} dB", s as i32 - n as i32));
            }
        }
        // Kanalbelegung: aus der Differenz, sonst seit Start der Messung
        let psv = prev.and_then(|p| p.survey.as_ref());
        let busy = match (sv, psv) {
            (Some(a), Some(b)) => match (a.busy_ms, b.busy_ms, a.active_ms, b.active_ms) {
                (Some(bu1), Some(bu0), Some(ac1), Some(ac0)) if ac1 > ac0 && bu1 >= bu0 => Some((
                    100.0 * (bu1 - bu0) as f64 / (ac1 - ac0) as f64,
                    "eigene Messung",
                )),
                _ => None,
            },
            _ => None,
        }
        .or_else(|| {
            let s = sv?;
            let (b, a) = (s.busy_ms?, s.active_ms?);
            (a > 0).then(|| (100.0 * b as f64 / a as f64, "seit Start"))
        });
        if let Some((p, how)) = busy {
            radio.add("Kanal belegt", format!("{p:.0} %  ({how})"));
        }

        let mut rates = Section::new("Datenraten");
        rates.add(
            "Empfangsrate (RX)",
            st.rx_rate.as_ref().map_or("–".into(), |r| r.describe()),
        );
        rates.add(
            "Senderate (TX)",
            st.tx_rate.as_ref().map_or("–".into(), |r| r.describe()),
        );
        if let Some(e) = st.expected_kbps {
            rates.add(
                "Erwarteter Durchsatz",
                format!("{:.1} Mbit/s", e as f64 / 1000.0),
            );
        }
        let (rxb, txb) = (delta(|s| s.rx_bytes), delta(|s| s.tx_bytes));
        rates.add(
            "Aktueller Verkehr",
            match (rxb, txb) {
                (Some(r), Some(t)) if dt > 0.0 => format!(
                    "RX {:.2}  TX {:.2} Mbit/s",
                    r * 8.0 / dt / 1e6,
                    t * 8.0 / dt / 1e6
                ),
                _ => "– (wird gemessen)".into(),
            },
        );

        let mut stats = Section::new("Statistik");
        stats.add(
            "Empfangen",
            format!("{}  ({} Pakete)", bytes(st.rx_bytes), opt(st.rx_packets)),
        );
        stats.add(
            "Gesendet",
            format!("{}  ({} Pakete)", bytes(st.tx_bytes), opt(st.tx_packets)),
        );
        let txp = st.tx_packets.filter(|&p| p > 0);
        if let Some(r) = st.tx_retries {
            let pct = txp.map_or(String::new(), |p| {
                format!("  ({:.1} %)", 100.0 * r as f64 / p as f64)
            });
            stats.add("TX-Wiederholungen", format!("{r}{pct}"));
            // immer anzeigen, sonst springt die Anzeige
            let cur = match (
                delta(|s| s.tx_retries.map(u64::from)),
                delta(|s| s.tx_packets.map(u64::from)),
            ) {
                (Some(_), Some(0.0)) => "– (keine Pakete gesendet)".into(),
                (Some(dr), Some(dp)) => format!("{:.1} %", 100.0 * dr / dp),
                _ => "– (wird gemessen)".into(),
            };
            stats.add("TX-Wiederholungen aktuell", cur);
        }
        if let Some(f) = st.tx_failed {
            let pct = txp.map_or(String::new(), |p| {
                format!("  ({:.2} %)", 100.0 * f as f64 / p as f64)
            });
            stats.add("TX fehlgeschlagen", format!("{f}{pct}"));
        }
        if let Some(d) = st.rx_drop_misc {
            stats.add("RX verworfen", d.to_string());
        }
        if let Some(b) = st.beacon_rx {
            stats.add("Beacons empfangen", b.to_string());
        }
        if let Some(i) = st.inactive_ms {
            stats.add("Inaktiv seit", format!("{i} ms"));
        }

        let mut out = vec![conn, radio, rates, stats];
        if !ssid.is_empty() {
            let mut roam = Section::new("Roaming-Kandidaten (gleiche SSID)");
            let mut c: Vec<&AccessPoint> = aps
                .iter()
                .filter(|a| a.ssid == ssid && a.bssid != st.mac)
                .collect();
            c.sort_by(|a, b| b.signal_dbm.total_cmp(&a.signal_dbm));
            let base = ap.map(|a| a.signal_dbm).or(sig.map(f32::from));
            for a in c.iter().take(8) {
                let d = base.map_or(String::new(), |b| {
                    format!("  ({:+.0} dB)", a.signal_dbm - b)
                });
                roam.add(
                    &a.bssid.to_string(),
                    format!(
                        "{}, Kanal {}, {:.0} dBm{d}",
                        a.band().map_or("?", |b| b.label()),
                        a.channel(),
                        a.signal_dbm
                    ),
                );
            }
            if roam.rows.is_empty() {
                roam.add("–", "keine weiteren APs mit dieser SSID gefunden");
            }
            out.push(roam);
        }
        let title = format!(
            "Verbunden mit {}",
            if ssid.is_empty() {
                st.mac.to_string()
            } else {
                ssid
            }
        );
        (title, out)
    }
}

/// Demo-Verbindung (zum Demo-AP „Heimnetz“ 5 GHz) mit fortlaufenden Zählern
pub fn demo_link(t: f64) -> LinkInfo {
    let mac = Mac([0xa4, 0x2b, 0xb0, 0x11, 0x22, 0x02]);
    let wobble = |p: f64, a: f64| (t * p).sin() * a;
    let rx = (t * 2.4e6 + wobble(0.7, 3e5) * t.min(1.0)) as u64;
    let tx = (t * 3.1e5) as u64;
    let txp = (t * 210.0) as u32;
    LinkInfo {
        iface: "demo".into(),
        ssid: "Heimnetz".into(),
        freq: Some(5180),
        station: Some(StationInfo {
            mac,
            inactive_ms: Some(20 + (t * 37.0) as u32 % 200),
            rx_bytes: Some(1_800_000_000 + rx),
            tx_bytes: Some(240_000_000 + tx),
            rx_packets: Some(1_400_000 + (t * 1700.0) as u32),
            tx_packets: Some(310_000 + txp),
            tx_retries: Some(21_000 + (t * 9.0 + wobble(0.3, 4.0)) as u32),
            tx_failed: Some(37),
            rx_drop_misc: Some(112),
            signal: Some((-55.0 + wobble(0.5, 2.0)).round() as i8),
            signal_avg: Some(-55),
            chains: vec![
                (-56.0 + wobble(0.5, 2.0)).round() as i8,
                (-58.0 + wobble(0.4, 2.0)).round() as i8,
            ],
            tx_rate: Some(RateInfo {
                rate: 12010,
                generation: 6,
                mcs: Some(11),
                nss: Some(2),
                width: Some(80),
                short_gi: false,
                gi: Some(0),
            }),
            rx_rate: Some(RateInfo {
                rate: 8647,
                generation: 6,
                mcs: Some(9),
                nss: Some(2),
                width: Some(80),
                short_gi: false,
                gi: Some(0),
            }),
            connected_s: Some(3 * 3600 + 1240 + t as u32),
            authorized: Some(true),
            expected_kbps: Some(612_000),
            dtim: Some(1),
            beacon_interval: Some(100),
            beacon_rx: Some(98_000 + (t * 9.77) as u64),
            beacon_signal_avg: Some(-55),
        }),
        survey: Some(SurveyInfo {
            freq: 5180,
            noise: Some(-92),
            active_ms: Some(10_000_000 + (t * 1000.0) as u64),
            busy_ms: Some(2_900_000 + (t * 300.0 + wobble(0.2, 40.0)) as u64),
            rx_ms: None,
            tx_ms: None,
        }),
        t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::demo::DemoWifi;

    fn val<'a>(s: &'a [Section], k: &str) -> &'a str {
        s.iter()
            .flat_map(|x| &x.rows)
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("{k} fehlt"))
    }

    #[test]
    fn rates_and_deltas() {
        let aps = DemoWifi::default().scan();
        let mut v = ConnectionView::default();
        v.push(demo_link(10.0));
        let (title, s) = v.sections(&aps);
        assert_eq!(title, "Verbunden mit Heimnetz");
        assert_eq!(val(&s, "Aktueller Verkehr"), "– (wird gemessen)");
        assert_eq!(val(&s, "Rauschboden"), "-92 dBm");
        assert!(val(&s, "SNR").ends_with(" dB"));
        assert_eq!(
            val(&s, "Senderate (TX)"),
            "1201 Mbit/s (802.11ax, MCS 11, 2 Ströme, 80 MHz, GI 0,8 µs)"
        );
        v.push(demo_link(11.0));
        let (_, s) = v.sections(&aps);
        assert!(
            val(&s, "Aktueller Verkehr").starts_with("RX 1"),
            "{}",
            val(&s, "Aktueller Verkehr")
        );
        assert!(val(&s, "Kanal belegt").ends_with("(eigene Messung)"));
        assert!(val(&s, "TX-Wiederholungen aktuell").ends_with('%'));
        // Roaming: andere BSSIDs mit SSID „Heimnetz“
        assert!(
            s.iter()
                .any(|x| x.title.starts_with("Roaming") && x.rows.len() >= 2)
        );
    }

    #[test]
    fn not_connected() {
        let mut v = ConnectionView::default();
        v.push(LinkInfo {
            iface: "wlan0".into(),
            ..Default::default()
        });
        assert_eq!(v.sections(&[]).0, "Nicht verbunden (wlan0)");
    }

    #[test]
    fn ht_streams_from_mcs() {
        let r = RateInfo {
            rate: 1300,
            generation: 4,
            mcs: Some(15),
            width: Some(40),
            short_gi: true,
            ..Default::default()
        };
        assert_eq!(
            r.describe(),
            "130 Mbit/s (802.11n, MCS 15, 2 Ströme, 40 MHz, kurzes GI)"
        );
    }
}
