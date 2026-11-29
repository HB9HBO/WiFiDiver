//! Aufbereitete Detailangaben zu einem Access Point (Details-Tab), direkt aus den
//! Informationselementen. Alle Zugriffe sind längengeprüft (Daten aus der Luft).

use super::ap::AccessPoint;
use super::ies::{Pmf, iter_ies};

pub type Row = (String, String);

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: String,
    pub rows: Vec<Row>,
}

impl Section {
    pub fn new(title: &str) -> Self {
        Self {
            title: title.into(),
            rows: Vec::new(),
        }
    }
    pub fn add(&mut self, k: &str, v: impl Into<String>) {
        self.rows.push((k.into(), v.into()));
    }
}

/// Maximale Datenrate pro Strom (Mbit/s) bei höchster MCS und kurzem Guard-Intervall
fn rate_per_stream(generation: u8, width: u32) -> Option<f64> {
    let t: &[(u32, f64)] = match generation {
        4 => &[(20, 72.2), (40, 150.0)],
        5 => &[(20, 86.7), (40, 200.0), (80, 433.3), (160, 866.7)],
        6 => &[(20, 143.4), (40, 286.8), (80, 600.5), (160, 1201.0)],
        7 => &[
            (20, 172.1),
            (40, 344.1),
            (80, 720.6),
            (160, 1441.2),
            (320, 2882.4),
        ],
        _ => return None,
    };
    t.iter().rev().find(|(w, _)| *w <= width).map(|(_, r)| *r)
}

fn phy_name(g: u8) -> &'static str {
    match g {
        7 => "802.11be (EHT)",
        6 => "802.11ax (HE)",
        5 => "802.11ac (VHT)",
        4 => "802.11n (HT)",
        _ => "802.11a/b/g",
    }
}

fn yes(b: bool) -> &'static str {
    if b { "ja" } else { "nein" }
}

fn cipher(s: &[u8]) -> String {
    if s.len() != 4 {
        return "?".into();
    }
    if s[..3] == [0x00, 0x50, 0xf2] {
        return match s[3] {
            2 => "TKIP".into(),
            4 => "CCMP".into(),
            n => format!("WPA-{n}"),
        };
    }
    if s[..3] != [0x00, 0x0f, 0xac] {
        return format!("Vendor {:02x}:{:02x}:{:02x}-{}", s[0], s[1], s[2], s[3]);
    }
    match s[3] {
        0 => "Gruppen-Cipher".into(),
        1 => "WEP-40".into(),
        2 => "TKIP".into(),
        4 => "CCMP-128".into(),
        5 => "WEP-104".into(),
        6 => "BIP-CMAC-128".into(),
        7 => "kein Gruppenverkehr".into(),
        8 => "GCMP-128".into(),
        9 => "GCMP-256".into(),
        10 => "CCMP-256".into(),
        11 => "BIP-GMAC-128".into(),
        12 => "BIP-GMAC-256".into(),
        13 => "BIP-CMAC-256".into(),
        n => format!("Suite {n}"),
    }
}

fn akm(s: &[u8]) -> String {
    if s.len() == 4 && s[..3] == [0x00, 0x50, 0xf2] {
        return match s[3] {
            1 => "802.1X".into(),
            2 => "PSK".into(),
            n => format!("WPA-AKM{n}"),
        };
    }
    super::ies::Akm::from_suite_pub(s).label()
}

/// Liste von 4-Byte-Suiten mit vorangestellter Anzahl ab `p`; liefert (Suiten, neues p)
fn suites(d: &[u8], p: usize) -> Option<(Vec<&[u8]>, usize)> {
    let n = u16::from_le_bytes(d.get(p..p + 2)?.try_into().ok()?) as usize;
    let mut v = Vec::new();
    for k in 0..n {
        v.push(d.get(p + 2 + 4 * k..p + 6 + 4 * k)?);
    }
    Some((v, p + 2 + 4 * n))
}

fn join<T: AsRef<str>>(v: &[T]) -> String {
    v.iter().map(|s| s.as_ref()).collect::<Vec<_>>().join(", ")
}

fn rate_list(v: &[u8]) -> (Vec<String>, Vec<String>) {
    let fmt = |b: u8| {
        let r = (b & 0x7f) as f32 * 0.5;
        if r.fract() == 0.0 {
            format!("{r:.0}")
        } else {
            format!("{r}")
        }
    };
    // 0xff / 0xfe: Kennungen (HT/VHT/SAE-H2E), keine Raten
    let rates: Vec<u8> = v
        .iter()
        .copied()
        .filter(|&b| !matches!(b & 0x7f, 0x7f | 0x7e | 0x7b | 0x7a))
        .collect();
    (
        rates.iter().map(|&b| fmt(b)).collect(),
        rates
            .iter()
            .filter(|&&b| b & 0x80 != 0)
            .map(|&b| fmt(b))
            .collect(),
    )
}

/// Anzahl räumlicher Ströme aus einer MCS-Map (2 Bit je Strom, 3 = nicht unterstützt)
fn streams_from_map(map: u16) -> u32 {
    (0..8).filter(|i| (map >> (2 * i)) & 3 != 3).count() as u32
}

/// Name eines Informationselements (für die Rohdaten)
pub fn ie_name(id: u8, d: &[u8]) -> String {
    let n = match id {
        0 => "SSID",
        1 => "Supported Rates",
        3 => "DS Parameter Set",
        5 => "TIM",
        7 => "Country",
        11 => "BSS Load",
        32 => "Power Constraint",
        35 => "TPC Report",
        42 => "ERP",
        45 => "HT Capabilities",
        48 => "RSN",
        50 => "Extended Supported Rates",
        54 => "Mobility Domain",
        59 => "Supported Operating Classes",
        61 => "HT Operation",
        70 => "RM Enabled Capabilities",
        72 => "20/40 BSS Coexistence",
        74 => "Overlapping BSS Scan Parameters",
        107 => "Interworking",
        111 => "Roaming Consortium",
        113 => "Mesh Configuration",
        127 => "Extended Capabilities",
        191 => "VHT Capabilities",
        192 => "VHT Operation",
        195 => "Transmit Power Envelope",
        201 => "Reduced Neighbor Report",
        221 => {
            return match d.get(..4) {
                Some([0x00, 0x50, 0xf2, 1]) => "Vendor: WPA".into(),
                Some([0x00, 0x50, 0xf2, 2]) => "Vendor: WMM".into(),
                Some([0x00, 0x50, 0xf2, 4]) => "Vendor: WPS".into(),
                Some([0x50, 0x6f, 0x9a, t]) => format!("Vendor: Wi-Fi Alliance ({t})"),
                Some([a, b, c, _]) => format!("Vendor {a:02x}:{b:02x}:{c:02x}"),
                _ => "Vendor".into(),
            };
        }
        244 => "RSN Extension (RSNX)",
        255 => {
            return match d.first() {
                Some(35) => "HE Capabilities".into(),
                Some(36) => "HE Operation".into(),
                Some(38) => "MU EDCA Parameter Set".into(),
                Some(39) => "Spatial Reuse Parameter Set".into(),
                Some(59) => "HE 6 GHz Band Capabilities".into(),
                Some(106) => "EHT Operation".into(),
                Some(107) => "Multi-Link".into(),
                Some(108) => "EHT Capabilities".into(),
                Some(n) => format!("Erweiterung {n}"),
                None => "Erweiterung".into(),
            };
        }
        _ => "",
    };
    if n.is_empty() {
        format!("Element {id}")
    } else {
        n.into()
    }
}

/// Rohdaten als Text: eine Zeile je Element mit Name und Hex-Inhalt
pub fn raw_text(ies: &[u8]) -> String {
    let mut s = String::new();
    for (id, d) in iter_ies(ies) {
        let hex: Vec<String> = d.iter().map(|b| format!("{b:02x}")).collect();
        s += &format!(
            "{id:3} {:<30} ({:3}) {}\n",
            ie_name(id, d),
            d.len(),
            hex.join(" ")
        );
    }
    s
}

/// WPS-Attribute (Big Endian TLV)
fn wps_attrs(d: &[u8]) -> Vec<(u16, &[u8])> {
    let mut v = Vec::new();
    let mut p = 4;
    while let Some(h) = d.get(p..p + 4) {
        let t = u16::from_be_bytes([h[0], h[1]]);
        let l = u16::from_be_bytes([h[2], h[3]]) as usize;
        let Some(val) = d.get(p + 4..p + 4 + l) else {
            break;
        };
        v.push((t, val));
        p += 4 + l;
    }
    v
}

pub fn ap_details(ap: &AccessPoint) -> Vec<Section> {
    let mut general = Section::new("Allgemein");
    let ch = ap.channel();
    general.add("SSID", ap.display_ssid());
    general.add("BSSID", ap.bssid.to_string());
    general.add(
        "Hersteller",
        if ap.vendor.is_empty() {
            "–".to_string()
        } else {
            ap.vendor.clone()
        },
    );
    general.add("Wi-Fi-Generation", ap.generation_label());
    general.add("Standard", phy_name(ap.generation));
    general.add("Band", ap.band().map_or("–", |b| b.label()));
    general.add(
        "Kanal",
        if ap.dfs() {
            format!("{ch}  (DFS)")
        } else {
            ch.to_string()
        },
    );
    general.add("Primärfrequenz", format!("{:.0} MHz", ap.freq));
    general.add("Mittenfrequenz", format!("{:.0} MHz", ap.center));
    general.add("Kanalbreite", format!("{} MHz", ap.width));
    general.add("Signal", format!("{:.0} dBm", ap.signal_dbm));
    general.add(
        "Zuletzt gesehen",
        match ap.last_seen_ms {
            None => "–".into(),
            Some(ms) if ms < 1000 => format!("vor {ms} ms"),
            Some(ms) => format!("vor {:.1} s", ms as f32 / 1000.0),
        },
    );
    general.add(
        "Verbunden",
        if ap.connected {
            "ja (dieses Gerät)"
        } else {
            "nein"
        },
    );
    if let Some(bi) = ap.beacon_interval {
        general.add(
            "Beacon-Intervall",
            format!("{bi} TU ({:.1} ms)", bi as f32 * 1.024),
        );
    }

    if ap.ies.is_empty() {
        general.add("Hinweis", "keine Informationselemente (Demo-Daten)");
        let mut sec = Section::new("Sicherheit");
        sec.add("Profil", ap.security.clone());
        return vec![general, sec];
    }

    let mut phy = Section::new("Funk / PHY");
    let mut power = Section::new("Sendeleistung");
    let mut sec = Section::new("Sicherheit");
    let mut roam = Section::new("Roaming & Auslastung");
    sec.add("Profil", ap.security.clone());

    let mut rates: Vec<u8> = Vec::new();
    let mut streams = 0u32;
    let mut feats: Vec<&str> = Vec::new();
    let mut rrm_neighbor = false;
    let mut btm = false;
    let mut mobility: Option<String> = None;
    let mut vendors: Vec<String> = Vec::new();
    let mut eighty80: Option<(u8, u8)> = None;

    for (id, d) in iter_ies(&ap.ies) {
        match id {
            1 | 50 => rates.extend_from_slice(d),
            5 if d.len() >= 2 => general.add("DTIM-Periode", d[1].to_string()),
            7 if d.len() >= 3 => {
                let code = String::from_utf8_lossy(&d[..2]).into_owned();
                let env = match d[2] {
                    b'O' => "nur draussen",
                    b'I' => "nur drinnen",
                    b'X' => "keine Landesangabe",
                    _ => "drinnen und draussen",
                };
                general.add("Land (802.11d)", format!("{code}  ({env})"));
                let lim: Vec<String> = d[3..]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .filter(|t| t[0] < 201) // ≥ 201: Betriebsklassen-Erweiterung
                    .map(|t| {
                        format!(
                            "Kanal {}–{}: {} dBm",
                            t[0],
                            t[0] as u32 + (t[1].max(1) as u32 - 1) * if t[0] > 14 { 4 } else { 1 },
                            t[2] as i8
                        )
                    })
                    .collect();
                if !lim.is_empty() {
                    power.add("Grenzwerte (802.11d)", lim.join("; "));
                }
            }
            11 if d.len() >= 5 => {
                let aac = u16::from_le_bytes([d[3], d[4]]) as u32 * 32;
                roam.add(
                    "Clients (BSS Load)",
                    u16::from_le_bytes([d[0], d[1]]).to_string(),
                );
                roam.add(
                    "Kanalauslastung",
                    format!("{:.0} %  ({}/255)", d[2] as f32 * 100.0 / 255.0, d[2]),
                );
                roam.add("Freie Zugangskapazität", format!("{aac} µs/s"));
            }
            11 if d.len() >= 3 => {
                roam.add(
                    "Clients (BSS Load)",
                    u16::from_le_bytes([d[0], d[1]]).to_string(),
                );
                roam.add(
                    "Kanalauslastung",
                    format!("{:.0} %  ({}/255)", d[2] as f32 * 100.0 / 255.0, d[2]),
                );
            }
            32 if !d.is_empty() => power.add("Leistungsreduktion", format!("{} dB", d[0])),
            35 if d.len() >= 2 => power.add(
                "Sendeleistung (TPC)",
                format!("{} dBm, Reserve {} dB", d[0] as i8, d[1] as i8),
            ),
            45 if d.len() >= 7 => {
                let cap = u16::from_le_bytes([d[0], d[1]]);
                if cap & 0x0001 != 0 {
                    feats.push("LDPC");
                }
                if cap & 0x0060 != 0 {
                    feats.push("HT Short GI");
                }
                streams = streams.max(d[3..7].iter().filter(|&&b| b != 0).count() as u32);
            }
            48 => rsn_rows(d, &mut sec),
            54 if d.len() >= 3 => {
                let md = u16::from_le_bytes([d[0], d[1]]);
                mobility = Some(format!(
                    "ja (Mobility Domain {md:04x}{})",
                    if d[2] & 1 != 0 { ", über DS" } else { "" }
                ));
            }
            70 if !d.is_empty() => rrm_neighbor = d[0] & 0x02 != 0,
            127 if d.len() >= 3 => btm = d[2] & 0x08 != 0,
            191 if d.len() >= 6 => {
                let cap = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                if cap & (1 << 11) != 0 {
                    feats.push("VHT SU-Beamformer");
                }
                if cap & (1 << 19) != 0 {
                    feats.push("VHT MU-MIMO");
                }
                streams = streams.max(streams_from_map(u16::from_le_bytes([d[4], d[5]])));
            }
            192 if d.len() >= 3
                && d[0] == 1
                && d[2] != 0
                && (d[2] as i32 - d[1] as i32).abs() != 8 =>
            {
                eighty80 = Some((d[1], d[2]));
            }
            244 if !d.is_empty() => {
                let mut v = Vec::new();
                if d[0] & 0x20 != 0 {
                    v.push("SAE Hash-to-Element");
                }
                if d[0] & 0x40 != 0 {
                    v.push("SAE-PK");
                }
                if d[0] & 0x10 != 0 {
                    v.push("Protected TWT");
                }
                if !v.is_empty() {
                    sec.add("RSNX (SAE-Erweiterungen)", join(&v));
                }
            }
            221 if d.len() >= 4 => {
                let oui = format!("{:02x}:{:02x}:{:02x}", d[0], d[1], d[2]);
                let name = match (d[0], d[1], d[2]) {
                    (0x00, 0x50, 0xf2) => "Microsoft (WMM/WPA/WPS)",
                    (0x50, 0x6f, 0x9a) => "Wi-Fi Alliance",
                    (0x00, 0x10, 0x18) => "Broadcom",
                    (0x00, 0x03, 0x7f) => "Qualcomm Atheros",
                    (0x8c, 0xfd, 0xf0) => "Qualcomm",
                    (0x00, 0x0c, 0x43) => "MediaTek",
                    (0x00, 0xe0, 0x4c) => "Realtek",
                    (0x00, 0x17, 0xf2) | (0x00, 0xa0, 0x40) => "Apple",
                    (0x00, 0x40, 0x96) => "Cisco",
                    (0x00, 0x0b, 0x86) => "Aruba",
                    (0x00, 0x13, 0x92) => "Ruckus",
                    (0x00, 0x90, 0x4c) => "Epigram (Broadcom HT)",
                    (0x00, 0x26, 0x86) => "Quantenna",
                    (0xf4, 0xf5, 0xe8) => "Google",
                    _ => "?",
                };
                let e = format!("{oui} ({name})");
                if !vendors.contains(&e) {
                    vendors.push(e);
                }
                if d[..4] == [0x00, 0x50, 0xf2, 0x01] {
                    wpa1_rows(d, &mut sec);
                }
                if d[..4] == [0x00, 0x50, 0xf2, 0x04] {
                    wps_rows(d, &mut sec);
                }
            }
            255 if !d.is_empty() => match d[0] {
                35 if d.len() >= 20 => {
                    let mac = &d[1..7];
                    let phyc = &d[7..18];
                    if mac[0] & 0x04 != 0 {
                        feats.push("TWT");
                    }
                    if phyc[3] & 0x80 != 0 {
                        feats.push("HE SU-Beamformer");
                    }
                    if phyc[4] & 0x02 != 0 {
                        feats.push("HE MU-MIMO");
                    }
                    streams = streams.max(streams_from_map(u16::from_le_bytes([d[18], d[19]])));
                }
                36 if d.len() >= 5 => {
                    let color = d[4] & 0x3f;
                    if color != 0 {
                        phy.add("BSS-Color (HE)", color.to_string());
                    }
                    if let Some(t) = he6_power_type(d) {
                        power.add("6-GHz-Leistungsklasse", t);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    if streams > 0 {
        phy.add("Räumliche Ströme (MIMO)", streams.to_string());
        if let Some(r) = rate_per_stream(ap.generation, ap.width) {
            let mbit = (r * streams as f64).round() as u64;
            let s = mbit.to_string();
            let grouped = if s.len() > 3 {
                format!("{}'{}", &s[..s.len() - 3], &s[s.len() - 3..])
            } else {
                s
            };
            phy.add("Max. PHY-Rate (geschätzt)", format!("{grouped} Mbit/s"));
        }
    }
    if !rates.is_empty() {
        let (all, basic) = rate_list(&rates);
        phy.add("Legacy-Raten", format!("{} Mbit/s", all.join(" ")));
        if !basic.is_empty() {
            phy.add("Basisraten", format!("{} Mbit/s", basic.join(" ")));
        }
    }
    if !feats.is_empty() {
        let mut f = feats.clone();
        f.dedup();
        phy.add("PHY-Merkmale", join(&f));
    }
    if let Some((a, b)) = eighty80 {
        phy.add("80+80-Segmente", format!("Kanal {a} und {b}"));
    }

    roam.rows.insert(
        0,
        ("802.11k (Neighbor Report)".into(), yes(rrm_neighbor).into()),
    );
    roam.rows
        .insert(1, ("802.11v (BSS Transition)".into(), yes(btm).into()));
    roam.rows.insert(
        2,
        (
            "802.11r (Fast Transition)".into(),
            mobility.unwrap_or_else(|| if ap.ft { "ja".into() } else { "nein".into() }),
        ),
    );

    let mut out = vec![general];
    if !phy.rows.is_empty() {
        out.push(phy);
    }
    if !power.rows.is_empty() {
        out.push(power);
    }
    out.push(sec);
    out.push(roam);
    if !vendors.is_empty() {
        let mut v = Section::new("Hersteller-IEs");
        v.add("OUIs", join(&vendors));
        out.push(v);
    }
    out
}

fn rsn_rows(d: &[u8], sec: &mut Section) {
    let Some(ver) = d.get(..2) else { return };
    sec.add(
        "RSN-Version",
        u16::from_le_bytes([ver[0], ver[1]]).to_string(),
    );
    let Some(g) = d.get(2..6) else { return };
    sec.add("Gruppen-Cipher", cipher(g));
    let Some((pw, p)) = suites(d, 6) else { return };
    sec.add(
        "Paarweise Cipher",
        join(&pw.iter().map(|s| cipher(s)).collect::<Vec<_>>()),
    );
    let Some((ak, mut p)) = suites(d, p) else {
        return;
    };
    sec.add(
        "AKM (Authentifizierung)",
        join(&ak.iter().map(|s| akm(s)).collect::<Vec<_>>()),
    );
    let Some(c) = d.get(p..p + 2) else { return };
    let caps = u16::from_le_bytes([c[0], c[1]]);
    let pmf = match (caps & 0x40 != 0, caps & 0x80 != 0) {
        (true, _) => Pmf::Required,
        (false, true) => Pmf::Capable,
        _ => Pmf::None,
    };
    sec.add(
        "PMF / 802.11w",
        match pmf {
            Pmf::Required => "erforderlich",
            Pmf::Capable => "optional (unterstützt)",
            Pmf::None => "nein",
        },
    );
    let mut cv = Vec::new();
    if caps & 0x01 != 0 {
        cv.push("Pre-Auth".to_string());
    }
    let ptksa = 1 << ((caps >> 2) & 3);
    let gtksa = 1 << ((caps >> 4) & 3);
    cv.push(format!("{ptksa}-PTKSA-RC, {gtksa}-GTKSA-RC"));
    if caps & 0x0800 != 0 {
        cv.push("Extended Key ID".into());
    }
    if caps & 0x2000 != 0 {
        cv.push("OCVC".into());
    }
    sec.add("RSN-Capabilities", cv.join(", "));
    p += 2;
    // PMKID-Liste überspringen, dann Gruppen-Mgmt-Cipher
    if let Some(n) = d.get(p..p + 2) {
        p += 2 + 16 * u16::from_le_bytes([n[0], n[1]]) as usize;
        if let Some(gm) = d.get(p..p + 4) {
            sec.add("Mgmt-Cipher (BIP)", cipher(gm));
        }
    }
}

fn wpa1_rows(d: &[u8], sec: &mut Section) {
    // OUI(3)+Typ(1)+Version(2)+Gruppe(4)
    let Some((pw, p)) = suites(d, 10) else { return };
    let Some((ak, _)) = suites(d, p) else { return };
    sec.add(
        "WPA (alt)",
        format!(
            "{} / {}",
            join(&pw.iter().map(|s| cipher(s)).collect::<Vec<_>>()),
            join(&ak.iter().map(|s| akm(s)).collect::<Vec<_>>())
        ),
    );
}

fn wps_rows(d: &[u8], sec: &mut Section) {
    let attrs = wps_attrs(d);
    let txt = |t: u16| {
        attrs
            .iter()
            .find(|(k, _)| *k == t)
            .map(|(_, v)| String::from_utf8_lossy(v).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let state = attrs
        .iter()
        .find(|(k, _)| *k == 0x1044)
        .and_then(|(_, v)| v.first().copied());
    sec.add(
        "WPS",
        match state {
            Some(2) => "aktiv, konfiguriert",
            Some(1) => "aktiv, nicht konfiguriert",
            _ => "aktiv",
        },
    );
    for (t, label) in [
        (0x1021u16, "WPS: Hersteller"),
        (0x1023, "WPS: Modell"),
        (0x1024, "WPS: Modellnummer"),
        (0x1011, "WPS: Gerätename"),
    ] {
        if let Some(v) = txt(t) {
            sec.add(label, v);
        }
    }
}

/// Leistungsklasse eines 6-GHz-AP aus dem HE-Operation-Element
fn he6_power_type(d: &[u8]) -> Option<String> {
    let params = d[1] as u32 | (d[2] as u32) << 8 | (d[3] as u32) << 16;
    if params & (1 << 17) == 0 {
        return None;
    }
    let mut p = 7;
    if params & (1 << 14) != 0 {
        p += 3;
    }
    if params & (1 << 15) != 0 {
        p += 1;
    }
    let ctrl = *d.get(p + 1)?;
    Some(match (ctrl >> 3) & 0x07 {
        0 => "Low Power Indoor (LPI)".into(),
        1 => "Standard Power (SP)".into(),
        2 => "Very Low Power (VLP)".into(),
        n => format!("Typ {n}"),
    })
}

/// Was der Monitormodus über dieses Netz weiss (`now` = Zeit des Schnappschusses)
pub fn monitor_section(d: &super::monitor::BssStat, now: f64) -> Section {
    let mut sec = Section::new("Monitormodus");
    sec.add("Clients (beobachtet)", d.clients.to_string());
    sec.add(
        "Signal (Beacons)",
        d.signal.map_or("–".into(), |v| format!("{v:.0} dBm")),
    );
    sec.add("Beacons empfangen", d.beacons.to_string());
    sec.add("Daten-Frames vom AP", d.frames.to_string());
    if d.frames > 0 {
        sec.add(
            "Wiederholungen vom AP",
            format!("{:.0} %", d.retries as f64 / d.frames as f64 * 100.0),
        );
    }
    if d.deauth > 0 {
        sec.add(
            "Deauth/Disassoc",
            format!("{}  (viele in kurzer Zeit: Störung oder Angriff)", d.deauth),
        );
    }
    if d.hidden {
        sec.add(
            "Versteckte SSID",
            if d.ssid.is_empty() {
                "ja".to_string()
            } else {
                format!("ja – aufgedeckt: {}", d.ssid)
            },
        );
    }
    sec.add(
        "Zuletzt gehört",
        format!("vor {:.0} s", (now - d.last).max(0.0)),
    );
    sec
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::Mac;

    fn ie(id: u8, d: &[u8]) -> Vec<u8> {
        let mut v = vec![id, d.len() as u8];
        v.extend_from_slice(d);
        v
    }

    fn sample() -> AccessPoint {
        let mut ies = ie(0, b"Heimnetz");
        ies.extend(ie(1, &[0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c]));
        ies.extend(ie(3, &[36]));
        ies.extend(ie(5, &[0, 3, 0, 0]));
        ies.extend(ie(7, &[b'C', b'H', b' ', 36, 4, 23, 100, 11, 30]));
        ies.extend(ie(11, &[3, 0, 64, 0x10, 0x00]));
        ies.extend(ie(
            48,
            &[
                1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 2, 0, 0, 0x0f, 0xac, 2, 0, 0x0f,
                0xac, 8, 0x80, 0, 0, 0, 0, 0x0f, 0xac, 6,
            ],
        ));
        ies.extend(ie(
            45,
            &[
                0x6f, 0, 0x17, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0,
            ],
        ));
        ies.extend(ie(70, &[0x73, 0, 0, 0, 0]));
        ies.extend(ie(127, &[0, 0, 0x08, 0]));
        ies.extend(ie(
            191,
            &[0x00, 0x08, 0x00, 0x00, 0xfa, 0xff, 0, 0, 0xfa, 0xff, 0, 0],
        ));
        ies.extend(ie(192, &[1, 42, 0, 0, 0]));
        ies.extend(ie(
            221,
            &[
                0x00, 0x50, 0xf2, 0x04, 0x10, 0x44, 0, 1, 2, 0x10, 0x21, 0, 3, b'A', b'V', b'M',
            ],
        ));
        AccessPoint::from_scan(
            Mac::parse("a4:2b:b0:11:22:02").unwrap(),
            5180.0,
            -55.0,
            0x0011,
            ies,
        )
        .unwrap()
    }

    fn val<'a>(s: &'a [Section], k: &str) -> &'a str {
        s.iter()
            .flat_map(|x| &x.rows)
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("{k} fehlt"))
    }

    #[test]
    fn details_from_ies() {
        let s = ap_details(&sample());
        assert_eq!(val(&s, "Kanalbreite"), "80 MHz");
        assert_eq!(val(&s, "DTIM-Periode"), "3");
        assert_eq!(val(&s, "Land (802.11d)"), "CH  (drinnen und draussen)");
        assert_eq!(val(&s, "Legacy-Raten"), "6 9 12 18 24 36 48 54 Mbit/s");
        assert_eq!(val(&s, "Basisraten"), "6 12 24 Mbit/s");
        assert_eq!(val(&s, "Räumliche Ströme (MIMO)"), "2");
        assert_eq!(val(&s, "Max. PHY-Rate (geschätzt)"), "867 Mbit/s");
        assert_eq!(val(&s, "Paarweise Cipher"), "CCMP-128");
        assert_eq!(val(&s, "AKM (Authentifizierung)"), "PSK, SAE");
        assert_eq!(val(&s, "PMF / 802.11w"), "optional (unterstützt)");
        assert_eq!(val(&s, "Mgmt-Cipher (BIP)"), "BIP-CMAC-128");
        assert_eq!(val(&s, "802.11k (Neighbor Report)"), "ja");
        assert_eq!(val(&s, "802.11v (BSS Transition)"), "ja");
        assert_eq!(val(&s, "Clients (BSS Load)"), "3");
        assert_eq!(val(&s, "Freie Zugangskapazität"), "512 µs/s");
        assert_eq!(val(&s, "WPS"), "aktiv, konfiguriert");
        assert_eq!(val(&s, "WPS: Hersteller"), "AVM");
        assert!(val(&s, "PHY-Merkmale").contains("VHT SU-Beamformer"));
        assert!(val(&s, "Grenzwerte (802.11d)").contains("Kanal 36–48: 23 dBm"));
        assert!(raw_text(&sample().ies).contains("RSN"));
    }

    #[test]
    fn junk_is_safe() {
        for n in 0..200 {
            let junk: Vec<u8> = (0..n).map(|k| ((k * 73 + n * 11) % 256) as u8).collect();
            let mut ap = sample();
            ap.ies = junk;
            let _ = ap_details(&ap);
            let _ = raw_text(&ap.ies);
        }
        // abgeschnittene Elemente einzeln
        for id in [
            5u8, 7, 11, 32, 35, 45, 48, 54, 70, 127, 191, 192, 221, 244, 255,
        ] {
            for len in 0..12 {
                let mut ap = sample();
                ap.ies = ie(id, &vec![0xff; len]);
                let _ = ap_details(&ap);
            }
        }
    }
}
