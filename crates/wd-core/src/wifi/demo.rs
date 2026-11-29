//! Simulierte WLAN-Umgebung zum Testen ohne Hardware (wie die Python-Version).

use super::ap::{AccessPoint, Mac};
use super::ies::Pmf;
use crate::Band;
use crate::rng::Rng;

struct Spec {
    ssid: &'static str,
    bssid: &'static str,
    vendor: &'static str,
    band: Band,
    ch: u32,
    width: u32,
    signal: f32,
    security: &'static str,
    generation: u8,
}

#[allow(clippy::too_many_arguments)]
const fn s(
    ssid: &'static str,
    bssid: &'static str,
    vendor: &'static str,
    band: Band,
    ch: u32,
    width: u32,
    signal: f32,
    security: &'static str,
    generation: u8,
) -> Spec {
    Spec {
        ssid,
        bssid,
        vendor,
        band,
        ch,
        width,
        signal,
        security,
        generation,
    }
}

const SPECS: [Spec; 12] = [
    s(
        "Heimnetz",
        "a4:2b:b0:11:22:01",
        "TP-LINK",
        Band::B2g4,
        1,
        20,
        -48.0,
        "WPA2/WPA3-Personal",
        6,
    ),
    s(
        "Heimnetz",
        "a4:2b:b0:11:22:02",
        "TP-LINK",
        Band::B5g,
        36,
        80,
        -55.0,
        "WPA2/WPA3-Personal",
        6,
    ),
    s(
        "Heimnetz",
        "a4:2b:b0:11:22:03",
        "TP-LINK",
        Band::B6g,
        37,
        160,
        -63.0,
        "WPA3-Personal",
        6,
    ),
    s(
        "Nachbar-WLAN",
        "3c:84:6a:aa:bb:01",
        "TP-LINK",
        Band::B2g4,
        6,
        20,
        -67.0,
        "WPA2-Personal",
        4,
    ),
    s(
        "FRITZ!Box 7590",
        "e0:28:6d:01:02:03",
        "AVM GmbH",
        Band::B2g4,
        11,
        20,
        -72.0,
        "WPA2-Personal",
        5,
    ),
    s(
        "FRITZ!Box 7590",
        "e0:28:6d:01:02:04",
        "AVM GmbH",
        Band::B5g,
        100,
        80,
        -70.0,
        "WPA2-Personal",
        5,
    ),
    s(
        "Gast",
        "a6:2b:b0:11:22:05",
        "(lokal verwaltet)",
        Band::B5g,
        36,
        80,
        -56.0,
        "OWE",
        6,
    ),
    s(
        "",
        "16:91:82:33:44:55",
        "(lokal verwaltet)",
        Band::B2g4,
        6,
        40,
        -80.0,
        "WPA2-Personal",
        4,
    ),
    s(
        "Buero-5G",
        "00:1a:1e:12:34:56",
        "Aruba",
        Band::B5g,
        149,
        40,
        -76.0,
        "WPA2-Enterprise",
        5,
    ),
    s(
        "Kamera",
        "b8:27:eb:de:ad:01",
        "Raspberry Pi Foundation",
        Band::B2g4,
        3,
        20,
        -84.0,
        "WPA2-Personal",
        4,
    ),
    s(
        "Labor-7",
        "00:0c:e6:77:00:01",
        "Meru Networks",
        Band::B6g,
        69,
        320,
        -71.0,
        "WPA3-Personal",
        7,
    ),
    s(
        "Hotspot",
        "da:a1:19:00:00:01",
        "(lokal verwaltet)",
        Band::B5g,
        52,
        20,
        -81.0,
        "WPA2-Personal",
        6,
    ),
];

pub struct DemoWifi {
    rng: Rng,
    drift: [f32; SPECS.len()],
}

impl Default for DemoWifi {
    fn default() -> Self {
        Self {
            rng: Rng::new(7),
            drift: [0.0; SPECS.len()],
        }
    }
}

impl DemoWifi {
    pub fn scan(&mut self) -> Vec<AccessPoint> {
        let mut out = Vec::with_capacity(SPECS.len());
        for (k, sp) in SPECS.iter().enumerate() {
            let d = (self.drift[k] + self.rng.gauss(1.2)).clamp(-8.0, 8.0);
            self.drift[k] = d;
            let freq = sp.band.channel_freq(sp.ch);
            let width = sp.width;
            let cch = sp.band.standard_center_channel(sp.ch, width, None);
            let wpa3 = sp.security.contains("WPA3") || sp.security == "OWE";
            out.push(AccessPoint {
                bssid: Mac::parse(sp.bssid).unwrap_or_default(),
                ssid: sp.ssid.into(),
                freq,
                signal_dbm: ((sp.signal + d) * 10.0).round() / 10.0,
                width,
                center: sp.band.channel_freq(cch),
                security: sp.security.into(),
                generation: sp.generation,
                utilization: Some(self.rng.range(2.0, 60.0)),
                stations: Some(self.rng.below(13) as u16),
                last_seen_ms: Some(50 + self.rng.below(3950)),
                vendor: sp.vendor.into(),
                connected: sp.bssid.ends_with("22:02"),
                pmf: if wpa3 { Pmf::Required } else { Pmf::None },
                country: "CH".into(),
                beacon_interval: Some(100),
                rrm: sp.generation >= 6,
                btm: sp.generation >= 6,
                ft: false,
                ies: Vec::new(),
            });
        }
        out
    }
}
