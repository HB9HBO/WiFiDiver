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
                ies: demo_ies(sp, cch),
            });
        }
        out
    }
}

fn ie(v: &mut Vec<u8>, id: u8, d: &[u8]) {
    v.push(id);
    v.push(d.len() as u8);
    v.extend_from_slice(d);
}

/// Plausible Informationselemente für den Details-Tab
fn demo_ies(sp: &Spec, center_ch: u32) -> Vec<u8> {
    let mut v = Vec::new();
    ie(&mut v, 0, sp.ssid.as_bytes());
    if sp.band == Band::B2g4 {
        ie(&mut v, 1, &[0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24]);
        ie(&mut v, 50, &[0x30, 0x48, 0x60, 0x6c]);
    } else {
        ie(&mut v, 1, &[0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]);
    }
    ie(&mut v, 3, &[sp.ch as u8]);
    ie(&mut v, 5, &[0, 1, 0, 0]);
    ie(
        &mut v,
        7,
        &[b'C', b'H', b' ', 1, 13, 20, 36, 4, 23, 100, 11, 30],
    );
    let wpa3 = sp.security.contains("WPA3");
    let akms: &[u8] = match sp.security {
        "WPA2/WPA3-Personal" => &[2, 8],
        "WPA3-Personal" => &[8],
        "OWE" => &[18],
        "WPA2-Enterprise" => &[1],
        _ => &[2],
    };
    let mut rsn = vec![
        1,
        0,
        0x00,
        0x0f,
        0xac,
        4,
        1,
        0,
        0x00,
        0x0f,
        0xac,
        4,
        akms.len() as u8,
        0,
    ];
    for &a in akms {
        rsn.extend_from_slice(&[0x00, 0x0f, 0xac, a]);
    }
    let caps: u16 = if wpa3 || sp.security == "OWE" {
        0x00cc
    } else {
        0x000c
    };
    rsn.extend_from_slice(&caps.to_le_bytes());
    ie(&mut v, 48, &rsn);
    ie(&mut v, 11, &[4, 0, 60, 0x40, 0x00]);
    let ht_streams: &[u8] = if sp.generation >= 5 {
        &[0xff, 0xff, 0, 0]
    } else {
        &[0xff, 0, 0, 0]
    };
    let mut ht = vec![0x6f, 0x01, 0x17];
    ht.extend_from_slice(ht_streams);
    ht.extend_from_slice(&[0; 19]);
    ie(&mut v, 45, &ht);
    let sec_off = if sp.width >= 40 {
        if sp.band == Band::B2g4 && sp.ch > 7 {
            3
        } else {
            1
        }
    } else {
        0
    };
    ie(
        &mut v,
        61,
        &[
            sp.ch as u8,
            sec_off | if sp.width >= 40 { 4 } else { 0 },
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
    );
    ie(&mut v, 70, &[0x73, 0, 0, 0, 0]);
    ie(
        &mut v,
        127,
        &[
            0x04,
            0,
            if sp.generation >= 6 { 0x08 } else { 0 },
            0,
            0,
            0,
            0,
            0x40,
        ],
    );
    if sp.generation >= 5 && sp.band != Band::B2g4 {
        ie(
            &mut v,
            191,
            &[0xb1, 0x79, 0x8b, 0x0f, 0xfa, 0xff, 0, 0, 0xfa, 0xff, 0, 0],
        );
        let w = if sp.width >= 80 { 1 } else { 0 };
        ie(
            &mut v,
            192,
            &[w, if w == 1 { center_ch as u8 } else { 0 }, 0, 0, 0],
        );
    }
    if sp.generation >= 6 {
        let mut he = vec![
            35, 0x05, 0, 0x08, 0x12, 0, 0x10, 0x22, 0x20, 0x02, 0xc0, 0x0f, 0x03, 0x95, 0x18, 0,
            0xcc, 0,
        ];
        he.extend_from_slice(&[0xfa, 0xff, 0xfa, 0xff]);
        ie(&mut v, 255, &he);
        ie(&mut v, 255, &[36, 0xf4, 0x01, 0, 0x17, 0xfc, 0xff]);
    }
    if sp.generation >= 7 {
        ie(&mut v, 255, &[108, 0, 0, 0, 0, 0, 0, 0, 0]);
    }
    if wpa3 {
        ie(&mut v, 244, &[0x20]);
    }
    ie(
        &mut v,
        221,
        &[
            0x00, 0x50, 0xf2, 0x02, 0x01, 0x01, 0x80, 0x00, 0x03, 0xa4, 0x00, 0x00, 0x27, 0xa4,
            0x00, 0x00, 0x42, 0x43, 0x5e, 0x00, 0x62, 0x32, 0x2f, 0x00,
        ],
    );
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::ies::BeaconInfo;

    #[test]
    fn demo_ies_match_fields() {
        for ap in DemoWifi::default().scan() {
            let i = BeaconInfo::parse(&ap.ies);
            assert_eq!(i.ssid.as_deref(), Some(ap.ssid.as_str()));
            assert_eq!(i.security(true), ap.security, "{}", ap.ssid);
            assert_eq!(i.primary, Some(ap.channel()));
        }
    }
}
