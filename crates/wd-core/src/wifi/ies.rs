//! Informationselemente (IEs) von Beacons und Probe-Responses auswerten.
//!
//! Die Daten kommen aus der Luft und sind nicht vertrauenswürdig: jeder Zugriff ist
//! längengeprüft, kaputte Elemente werden übersprungen, nie ein Panic.

use crate::Band;

/// Über alle IEs laufen: (Element-ID, Inhalt). Hört beim ersten abgeschnittenen Element auf.
pub fn iter_ies(b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut off = 0usize;
    std::iter::from_fn(move || {
        let eid = *b.get(off)?;
        let len = *b.get(off + 1)? as usize;
        let data = b.get(off + 2..off + 2 + len)?;
        off += 2 + len;
        Some((eid, data))
    })
}

/// Schlüsselverwaltung (AKM-Suite) aus dem RSN-Element
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Akm {
    Ieee8021x,
    Psk,
    FtIeee8021x,
    FtPsk,
    Ieee8021xSha256,
    PskSha256,
    Sae,
    FtSae,
    SuiteB,
    SuiteB192,
    Owe,
    SaeExtKey,
    FtSaeExtKey,
    Other(u8),
    Vendor,
}

impl Akm {
    /// AKM-Suite (4 Byte) aus dem RSN-Element
    pub fn from_suite_pub(s: &[u8]) -> Akm {
        Self::from_suite(s)
    }

    fn from_suite(s: &[u8]) -> Akm {
        if s.len() != 4 || s[..3] != [0x00, 0x0f, 0xac] {
            return Akm::Vendor;
        }
        match s[3] {
            1 => Akm::Ieee8021x,
            2 => Akm::Psk,
            3 => Akm::FtIeee8021x,
            4 => Akm::FtPsk,
            5 => Akm::Ieee8021xSha256,
            6 => Akm::PskSha256,
            8 => Akm::Sae,
            9 => Akm::FtSae,
            11 => Akm::SuiteB,
            12 => Akm::SuiteB192,
            18 => Akm::Owe,
            24 => Akm::SaeExtKey,
            25 => Akm::FtSaeExtKey,
            n => Akm::Other(n),
        }
    }

    pub fn label(self) -> String {
        match self {
            Akm::Ieee8021x => "802.1X".into(),
            Akm::Psk => "PSK".into(),
            Akm::FtIeee8021x => "FT/802.1X".into(),
            Akm::FtPsk => "FT/PSK".into(),
            Akm::Ieee8021xSha256 => "802.1X/SHA-256".into(),
            Akm::PskSha256 => "PSK/SHA-256".into(),
            Akm::Sae => "SAE".into(),
            Akm::FtSae => "FT/SAE".into(),
            Akm::SuiteB => "802.1X/SUITE-B".into(),
            Akm::SuiteB192 => "802.1X/SUITE-B-192".into(),
            Akm::Owe => "OWE".into(),
            Akm::SaeExtKey => "SAE-EXT-KEY".into(),
            Akm::FtSaeExtKey => "FT/SAE-EXT-KEY".into(),
            Akm::Other(n) => format!("AKM{n}"),
            Akm::Vendor => "Vendor".into(),
        }
    }

    fn is_psk(self) -> bool {
        matches!(self, Akm::Psk | Akm::FtPsk | Akm::PskSha256)
    }
    fn is_sae(self) -> bool {
        matches!(
            self,
            Akm::Sae | Akm::FtSae | Akm::SaeExtKey | Akm::FtSaeExtKey
        )
    }
    fn is_eap(self) -> bool {
        matches!(
            self,
            Akm::Ieee8021x | Akm::FtIeee8021x | Akm::Ieee8021xSha256 | Akm::SuiteB | Akm::SuiteB192
        )
    }
    fn is_ft(self) -> bool {
        matches!(
            self,
            Akm::FtIeee8021x | Akm::FtPsk | Akm::FtSae | Akm::FtSaeExtKey
        )
    }
}

/// Protected Management Frames
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Pmf {
    #[default]
    None,
    Capable,
    Required,
}

/// Ausgewertete Beacon-Angaben
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BeaconInfo {
    /// `None` = kein SSID-Element, `Some("")` = versteckt
    pub ssid: Option<String>,
    /// Primärkanal laut DS-/HT-/HE-Element
    pub primary: Option<u32>,
    pub width: u32,
    pub center_ch: Option<u32>,
    /// 2.4 GHz, 40 MHz: zweiter Kanal oberhalb (`true`) oder unterhalb
    pub ht_above: Option<bool>,
    /// 80+80 MHz: beide Mittenkanäle
    pub eighty_plus_eighty: Option<(u32, u32)>,
    /// `None` = kein RSN-Element
    pub akms: Option<Vec<Akm>>,
    pub wpa1: bool,
    pub pmf: Pmf,
    /// Wi-Fi-Generation 4…7, 0 = älter
    pub generation: u8,
    pub stations: Option<u16>,
    /// Kanalauslastung laut AP in %
    pub utilization: Option<f32>,
    pub country: String,
    /// 802.11k (RRM), 802.11v (BSS Transition)
    pub rrm: bool,
    pub btm: bool,
}

impl BeaconInfo {
    /// IEs auswerten (ohne die festen Felder Zeitstempel/Intervall/Capability)
    pub fn parse(ies: &[u8]) -> Self {
        let mut i = BeaconInfo {
            width: 20,
            ..Default::default()
        };
        let mut he6: Option<(u32, u32, u32)> = None;
        let mut eht: Option<(u32, u32)> = None;
        for (eid, d) in iter_ies(ies) {
            match eid {
                0 if i.ssid.is_none() => {
                    i.ssid = Some(if d.iter().all(|&b| b == 0) {
                        String::new()
                    } else {
                        String::from_utf8_lossy(d).into_owned()
                    });
                }
                3 if !d.is_empty() => i.primary = Some(d[0] as u32),
                7 if d.len() >= 2 => i.country = String::from_utf8_lossy(&d[..2]).into_owned(),
                11 if d.len() >= 3 => {
                    i.stations = Some(u16::from_le_bytes([d[0], d[1]]));
                    i.utilization = Some(d[2] as f32 * 100.0 / 255.0);
                }
                45 => i.generation = i.generation.max(4),
                61 if d.len() >= 2 => {
                    i.primary = i.primary.or(Some(d[0] as u32));
                    let off = d[1] & 0x03;
                    if d[1] & 0x04 != 0 && (off == 1 || off == 3) {
                        i.width = 40;
                        i.ht_above = Some(off == 1);
                    }
                }
                70 if !d.is_empty() => i.rrm = true,
                127 if d.len() >= 3 => i.btm = d[2] & 0x08 != 0,
                191 => i.generation = i.generation.max(5),
                192 if d.len() >= 3 => {
                    let (w, c0, c1) = (d[0], d[1] as u32, d[2] as u32);
                    if w == 1 && c0 == 0 {
                        // 80 MHz ohne Mittenkanal → später nach Standardraster
                        (i.width, i.center_ch) = (80, None);
                    } else if w == 1 {
                        if c1 == 0 {
                            (i.width, i.center_ch) = (80, Some(c0));
                        } else if c1.abs_diff(c0) == 8 {
                            (i.width, i.center_ch) = (160, Some(c1));
                        } else {
                            (i.width, i.center_ch) = (160, Some(c0));
                            i.eighty_plus_eighty = Some((c0, c1));
                        }
                    } else if w == 2 && c0 != 0 {
                        (i.width, i.center_ch) = (160, Some(c0));
                    }
                }
                48 => parse_rsn(d, &mut i),
                221 if d.len() >= 4 && d[..4] == [0x00, 0x50, 0xf2, 0x01] => i.wpa1 = true,
                255 if !d.is_empty() => match d[0] {
                    35 => i.generation = i.generation.max(6),
                    108 => i.generation = i.generation.max(7),
                    36 if d.len() >= 7 => he6 = parse_he_op(d).or(he6),
                    106 if d.len() >= 9 && d[1] & 0x01 != 0 => {
                        let w = match d[6] & 0x07 {
                            0 => 20,
                            1 => 40,
                            2 => 80,
                            3 => 160,
                            4 => 320,
                            _ => 0,
                        };
                        let (c0, c1) = (d[7] as u32, d[8] as u32);
                        if w > 0 {
                            eht = Some((w, if w >= 160 && c1 != 0 { c1 } else { c0 }));
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if let Some((prim, w, cch)) = he6 {
            i.primary = Some(prim);
            i.width = w;
            i.center_ch = Some(cch);
        }
        if let Some((w, c)) = eht
            && w > i.width
        {
            i.width = w;
            i.center_ch = Some(c);
        }
        i
    }

    /// Sicherheit als Text wie in der Python-Version („WPA2/WPA3-Personal + 802.11r“ …)
    pub fn security(&self, privacy: bool) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(akms) = &self.akms {
            let psk = akms.iter().any(|a| a.is_psk());
            let sae = akms.iter().any(|a| a.is_sae());
            let eap = akms.iter().any(|a| a.is_eap());
            match (sae, psk) {
                (true, true) => parts.push("WPA2/WPA3-Personal"),
                (true, false) => parts.push("WPA3-Personal"),
                (false, true) => parts.push("WPA2-Personal"),
                _ => {}
            }
            if eap {
                let wpa3 = akms
                    .iter()
                    .any(|a| matches!(a, Akm::SuiteB | Akm::SuiteB192 | Akm::Ieee8021xSha256));
                parts.push(if wpa3 {
                    "WPA3-Enterprise"
                } else {
                    "WPA2-Enterprise"
                });
            }
            if akms.contains(&Akm::Owe) {
                parts.push("OWE");
            }
            if parts.is_empty() {
                parts.push("WPA2");
            }
            if akms.iter().any(|a| a.is_ft()) {
                parts.push("802.11r");
            }
        }
        if self.wpa1 {
            parts.insert(0, "WPA");
        }
        if parts.is_empty() {
            return if privacy {
                "WEP".into()
            } else {
                "Offen".into()
            };
        }
        parts.join(" + ")
    }
}

fn parse_rsn(d: &[u8], i: &mut BeaconInfo) {
    // Version (2), Gruppen-Cipher (4), Paarweise (2 + 4n), AKM (2 + 4n), Fähigkeiten (2)
    let mut akms = Vec::new();
    let mut p = 6;
    let Some(npw) = d
        .get(p..p + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
    else {
        i.akms = Some(akms);
        return;
    };
    p += 2 + 4 * npw;
    if let Some(b) = d.get(p..p + 2) {
        let nak = u16::from_le_bytes([b[0], b[1]]) as usize;
        p += 2;
        for k in 0..nak {
            if let Some(s) = d.get(p + 4 * k..p + 4 * k + 4) {
                akms.push(Akm::from_suite(s));
            }
        }
        p += 4 * nak;
        if let Some(c) = d.get(p..p + 2) {
            let caps = u16::from_le_bytes([c[0], c[1]]);
            i.pmf = if caps & 0x40 != 0 {
                Pmf::Required
            } else if caps & 0x80 != 0 {
                Pmf::Capable
            } else {
                Pmf::None
            };
        }
    }
    i.akms = Some(akms);
}

/// HE Operation: 6-GHz-Betriebsangaben (Primärkanal, Breite, Mittenkanal)
fn parse_he_op(d: &[u8]) -> Option<(u32, u32, u32)> {
    let params = d[1] as u32 | (d[2] as u32) << 8 | (d[3] as u32) << 16;
    let mut p = 7;
    if params & (1 << 14) != 0 {
        p += 3; // VHT Operation Information
    }
    if params & (1 << 15) != 0 {
        p += 1; // Co-Hosted BSS
    }
    if params & (1 << 17) == 0 {
        return None;
    }
    let s = d.get(p..p + 5)?;
    let (prim, ctrl, c0, c1) = (s[0] as u32, s[1], s[2] as u32, s[3] as u32);
    let w = [20, 40, 80, 160][(ctrl & 0x03) as usize];
    Some((prim, w, if w == 160 && c1 != 0 { c1 } else { c0 }))
}

/// Kanalnummer → Frequenz im Band der Messfrequenz (Kanalnummern sind nur je Band eindeutig)
pub fn channel_in_band_of(freq: f64, ch: u32) -> Option<f64> {
    Band::of_freq(freq).map(|b| b.channel_freq(ch))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ie(id: u8, d: &[u8]) -> Vec<u8> {
        let mut v = vec![id, d.len() as u8];
        v.extend_from_slice(d);
        v
    }

    fn rsn(akms: &[u8], caps: u16) -> Vec<u8> {
        let mut d = vec![1, 0, 0x00, 0x0f, 0xac, 4, 1, 0, 0x00, 0x0f, 0xac, 4];
        d.extend_from_slice(&(akms.len() as u16).to_le_bytes());
        for &a in akms {
            d.extend_from_slice(&[0x00, 0x0f, 0xac, a]);
        }
        d.extend_from_slice(&caps.to_le_bytes());
        ie(48, &d)
    }

    #[test]
    fn ssid_security_generation() {
        let mut b = ie(0, b"Heimnetz");
        b.extend(ie(3, &[36]));
        b.extend(rsn(&[2, 8, 4], 0x80));
        b.extend(ie(45, &[0; 26]));
        b.extend(ie(191, &[0; 12]));
        b.extend(ie(255, &[35, 0, 0]));
        b.extend(ie(11, &[5, 0, 51, 0, 0]));
        let i = BeaconInfo::parse(&b);
        assert_eq!(i.ssid.as_deref(), Some("Heimnetz"));
        assert_eq!(i.primary, Some(36));
        assert_eq!(i.generation, 6);
        assert_eq!(i.pmf, Pmf::Capable);
        assert_eq!(i.security(true), "WPA2/WPA3-Personal + 802.11r");
        assert_eq!(i.stations, Some(5));
        assert!((i.utilization.unwrap() - 20.0).abs() < 0.01);
    }

    #[test]
    fn open_wep_hidden() {
        let i = BeaconInfo::parse(&ie(0, &[0, 0, 0]));
        assert_eq!(i.ssid.as_deref(), Some(""));
        assert_eq!(i.security(false), "Offen");
        assert_eq!(i.security(true), "WEP");
        assert_eq!(
            BeaconInfo::parse(&rsn(&[1], 0x40)).security(true),
            "WPA2-Enterprise"
        );
        assert_eq!(BeaconInfo::parse(&rsn(&[18], 0x40)).pmf, Pmf::Required);
    }

    #[test]
    fn widths() {
        // HT 40 oberhalb + VHT 80 (Mitte 42)
        let mut b = ie(61, &[36, 0x05, 0, 0, 0, 0]);
        b.extend(ie(192, &[1, 42, 0]));
        let i = BeaconInfo::parse(&b);
        assert_eq!(
            (i.width, i.center_ch, i.ht_above),
            (80, Some(42), Some(true))
        );
        // VHT 160 als 80+Mitte
        let i = BeaconInfo::parse(&ie(192, &[1, 106, 114]));
        assert_eq!((i.width, i.center_ch), (160, Some(114)));
        // EHT 320 (6 GHz): Breite 4, CCFS1 = 31
        let i = BeaconInfo::parse(&ie(255, &[106, 0x01, 0, 0, 0, 0, 4, 15, 31]));
        assert_eq!((i.width, i.center_ch, i.generation), (320, Some(31), 0));
    }

    #[test]
    fn truncated_is_safe() {
        let mut b = ie(0, b"x");
        b.extend([48, 40, 1, 0]); // RSN länger als die Daten
        let i = BeaconInfo::parse(&b);
        assert_eq!(i.ssid.as_deref(), Some("x"));
        assert!(i.akms.is_none());
        // kaputtes RSN-Element: nicht abstürzen
        let i = BeaconInfo::parse(&ie(48, &[1, 0, 0, 0x0f, 0xac, 4, 9, 9]));
        assert_eq!(i.akms, Some(vec![]));
        for n in 0..40 {
            let junk: Vec<u8> = (0..n).map(|k| (k * 37 + 11) as u8).collect();
            let _ = BeaconInfo::parse(&junk);
        }
    }
}
