//! Ein gefundenes BSS (Access Point).

use super::ies::{BeaconInfo, Pmf};
use crate::Band;

/// MAC-Adresse
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Mac(pub [u8; 6]);

impl Mac {
    pub fn parse(s: &str) -> Option<Mac> {
        let mut m = [0u8; 6];
        let mut it = s.split([':', '-']);
        for b in &mut m {
            *b = u8::from_str_radix(it.next()?, 16).ok()?;
        }
        it.next().is_none().then_some(Mac(m))
    }

    /// Lokal verwaltete Adresse (oft zufällig oder virtuelle BSS)
    pub fn is_local(&self) -> bool {
        self.0[0] & 0x02 != 0
    }

    pub fn oui(&self) -> u32 {
        (self.0[0] as u32) << 16 | (self.0[1] as u32) << 8 | self.0[2] as u32
    }
}

impl std::fmt::Display for Mac {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let m = self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            m[0], m[1], m[2], m[3], m[4], m[5]
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AccessPoint {
    pub bssid: Mac,
    pub ssid: String,
    /// Primärfrequenz (MHz)
    pub freq: f64,
    pub signal_dbm: f32,
    /// Kanalbreite (MHz)
    pub width: u32,
    /// Mitte des belegten Kanals (MHz)
    pub center: f64,
    pub security: String,
    /// 4…7, 0 = älter
    pub generation: u8,
    pub utilization: Option<f32>,
    pub stations: Option<u16>,
    pub last_seen_ms: Option<u32>,
    pub vendor: String,
    pub connected: bool,
    pub pmf: Pmf,
    pub country: String,
    pub beacon_interval: Option<u16>,
    pub rrm: bool,
    pub btm: bool,
    pub ft: bool,
    /// Rohdaten der Informationselemente (für den Details-Tab)
    pub ies: Vec<u8>,
}

impl AccessPoint {
    /// Aus einem Scan-Ergebnis (Kernel oder Monitormodus) zusammensetzen.
    /// `freq` = gemeldete Frequenz, `capability` = Capability-Feld des Beacons.
    pub fn from_scan(
        bssid: Mac,
        freq: f64,
        signal_dbm: f32,
        capability: u16,
        ies: Vec<u8>,
    ) -> Option<Self> {
        let band = Band::of_freq(freq)?;
        let i = BeaconInfo::parse(&ies);
        let mut width = i.width;
        if band == Band::B2g4 {
            width = width.min(40);
        }
        // Primärkanal aus dem Beacon nur übernehmen, wenn er im selben Band liegt
        let freq = i
            .primary
            .map(|p| band.channel_freq(p))
            .filter(|&f| Band::of_freq(f) == Some(band) && (f - freq).abs() < 400.0)
            .unwrap_or(freq);
        let primary = band.freq_channel(freq);
        let center_ch = i
            .center_ch
            .unwrap_or_else(|| band.standard_center_channel(primary, width, i.ht_above));
        let security = i.security(capability & 0x0010 != 0);
        Some(Self {
            bssid,
            ssid: i.ssid.clone().unwrap_or_default(),
            freq,
            signal_dbm,
            width,
            center: band.channel_freq(center_ch),
            ft: security.contains("802.11r"),
            security,
            generation: i.generation,
            utilization: i.utilization,
            stations: i.stations,
            last_seen_ms: None,
            vendor: String::new(),
            connected: false,
            pmf: i.pmf,
            country: i.country,
            beacon_interval: None,
            rrm: i.rrm,
            btm: i.btm,
            ies,
        })
    }

    pub fn band(&self) -> Option<Band> {
        Band::of_freq(self.freq)
    }

    pub fn channel(&self) -> u32 {
        self.band().map_or(0, |b| b.freq_channel(self.freq))
    }

    pub fn display_ssid(&self) -> &str {
        if self.ssid.is_empty() {
            "<versteckt>"
        } else {
            &self.ssid
        }
    }

    pub fn generation_label(&self) -> &'static str {
        match self.generation {
            7 => "Wi-Fi 7",
            6 => "Wi-Fi 6",
            5 => "Wi-Fi 5",
            4 => "Wi-Fi 4",
            _ => "Legacy",
        }
    }

    /// Belegter Frequenzbereich (MHz)
    pub fn span(&self) -> (f64, f64) {
        let h = self.width as f64 / 2.0;
        (self.center - h, self.center + h)
    }

    /// Kanal (oder Teil davon) im DFS-Bereich
    pub fn dfs(&self) -> bool {
        let Some(b) = self.band() else { return false };
        let (lo, hi) = self.span();
        (b.freq_channel(lo + 10.0)..=b.freq_channel(hi - 10.0))
            .step_by(4)
            .any(|c| b.is_dfs(c))
            || b.is_dfs(self.channel())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_roundtrip() {
        let m = Mac::parse("A4:2b:b0:11:22:01").unwrap();
        assert_eq!(m.to_string(), "a4:2b:b0:11:22:01");
        assert!(Mac::parse("a4:2b:b0").is_none());
        assert!(Mac::parse("a4:2b:b0:11:22:01:02").is_none());
        assert!(Mac::parse("16:00:00:00:00:00").unwrap().is_local());
    }

    #[test]
    fn from_scan_80mhz() {
        // DS 40, HT 40 oberhalb … VHT 80 ohne Mitte → Standardraster (42)
        let mut ies = vec![0, 4, b'T', b'e', b's', b't', 3, 1, 40, 61, 22, 40, 0x05];
        ies.extend([0u8; 20]);
        ies.extend([192, 5, 1, 0, 0, 0, 0]);
        let ap = AccessPoint::from_scan(Mac::default(), 5200.0, -55.0, 0, ies).unwrap();
        assert_eq!(ap.channel(), 40);
        assert_eq!(ap.width, 80);
        assert_eq!(ap.center, 5210.0);
        assert_eq!(ap.security, "Offen");
        assert!(!ap.dfs());
        assert!(AccessPoint::from_scan(Mac::default(), 900.0, -55.0, 0, vec![]).is_none());
    }

    #[test]
    fn dfs_span() {
        let mut ies = vec![3, 1, 36];
        ies.extend([192, 5, 2, 50, 0, 0, 0]); // 160 MHz Mitte 50 → 36–64, teils DFS
        let ap = AccessPoint::from_scan(Mac::default(), 5180.0, -60.0, 0, ies).unwrap();
        assert_eq!((ap.width, ap.center), (160, 5250.0));
        assert!(ap.dfs());
    }
}
