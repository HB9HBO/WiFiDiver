//! Mitgeschnittene 802.11-Frames: Radiotap-Kopf, geschätzte Sendedauer, MAC-Adressen.
//!
//! Die Daten kommen aus der Luft und sind nicht vertrauenswürdig: jeder Zugriff ist längengeprüft,
//! kaputte Frames ergeben `None`, nie eine Panik.

use super::ap::Mac;

/// Radiotap-Felder des Standard-Namensraums: Bit → (Ausrichtung, Grösse)
const RT_FIELDS: [(usize, usize); 28] = [
    (8, 8),  // 0 TSFT
    (1, 1),  // 1 Flags
    (1, 1),  // 2 Rate
    (2, 4),  // 3 Channel
    (1, 2),  // 4 FHSS
    (1, 1),  // 5 Antenna signal
    (1, 1),  // 6 Antenna noise
    (2, 2),  // 7 Lock quality
    (2, 2),  // 8 TX attenuation
    (2, 2),  // 9 dB TX attenuation
    (1, 1),  // 10 dBm TX power
    (1, 1),  // 11 Antenna
    (1, 1),  // 12 dB antenna signal
    (1, 1),  // 13 dB antenna noise
    (2, 2),  // 14 RX flags
    (2, 2),  // 15 TX flags
    (1, 1),  // 16 RTS retries
    (1, 1),  // 17 data retries
    (4, 8),  // 18 XChannel
    (1, 3),  // 19 MCS
    (4, 8),  // 20 A-MPDU
    (2, 12), // 21 VHT
    (8, 12), // 22 timestamp
    (2, 12), // 23 HE
    (2, 12), // 24 HE-MU
    (2, 6),  // 25 HE-MU-other-user
    (1, 1),  // 26 0-length PSDU
    (2, 4),  // 27 L-SIG
];

/// Datenraten je räumlichem Strom bei 20 MHz und langem Guard-Intervall (Mbit/s)
const HT20: [f32; 8] = [6.5, 13.0, 19.5, 26.0, 39.0, 52.0, 58.5, 65.0];
const VHT20: [f32; 12] = [
    6.5, 13.0, 19.5, 26.0, 39.0, 52.0, 58.5, 65.0, 78.0, 86.7, 97.5, 108.3,
];
const HE20: [f32; 14] = [
    8.6, 17.2, 25.8, 34.4, 51.6, 68.8, 77.4, 86.0, 103.2, 114.7, 129.0, 143.4, 154.9, 172.1,
];

fn bw_factor(bw: u32) -> f32 {
    match bw {
        40 => 2.08,
        80 => 4.5,
        160 => 9.0,
        320 => 18.0,
        _ => 1.0,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Phy {
    Dsss,
    #[default]
    Ofdm,
    Ht,
    Vht,
    He,
}

impl Phy {
    /// Präambel und Kopf in µs
    fn preamble_us(self) -> f32 {
        match self {
            Phy::Dsss => 192.0,
            Phy::Ofdm => 20.0,
            Phy::Ht => 36.0,
            Phy::Vht => 40.0,
            Phy::He => 48.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Radiotap {
    /// Länge des Radiotap-Kopfs = Beginn des 802.11-Frames
    pub length: usize,
    pub flags: u8,
    pub signal: Option<i8>,
    /// Mbit/s
    pub rate: Option<f32>,
    /// Referenznummer des A-MPDU
    pub ampdu: Option<u32>,
    pub phy: Phy,
}

impl Radiotap {
    /// Flag „FCS-Fehler“
    pub fn bad_fcs(&self) -> bool {
        self.flags & 0x40 != 0
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

pub fn parse_radiotap(b: &[u8]) -> Option<Radiotap> {
    if b.len() < 8 || b[0] != 0 {
        return None;
    }
    let rtlen = u16_at(b, 2)? as usize;
    if rtlen < 8 || rtlen > b.len() {
        return None;
    }
    let hdr = &b[..rtlen];
    // Present-Wörter (Bit 31 = weiteres Wort folgt)
    let mut p = 4;
    let first = u32_at(hdr, 4)?;
    loop {
        let w = u32_at(hdr, p)?;
        p += 4;
        if w & 0x8000_0000 == 0 {
            break;
        }
        if p > 4 + 4 * 8 {
            return None;
        }
    }
    let mut rt = Radiotap {
        length: rtlen,
        ..Default::default()
    };
    // Felder des ersten Worts in Bit-Reihenfolge; unbekanntes Feld = Rest nicht auswertbar
    let mut off = p;
    let mut at = [None::<usize>; 28];
    for (bit, slot) in at.iter_mut().enumerate() {
        if first & (1 << bit) == 0 {
            continue;
        }
        let (align, size) = RT_FIELDS[bit];
        off = (off + align - 1) & !(align - 1);
        *slot = Some(off);
        off += size;
    }
    let get = |bit: usize, size: usize| at[bit].filter(|&o| o + size <= rtlen);
    if let Some(o) = get(1, 1) {
        rt.flags = hdr[o];
    }
    if let Some(o) = get(5, 1) {
        rt.signal = Some(hdr[o] as i8);
    }
    if let Some(o) = get(2, 1)
        && hdr[o] != 0
    {
        let r = hdr[o] as f32 * 0.5;
        rt.rate = Some(r);
        rt.phy = if [1.0, 2.0, 5.5, 11.0].contains(&r) {
            Phy::Dsss
        } else {
            Phy::Ofdm
        };
    }
    if let Some(o) = get(20, 4) {
        rt.ampdu = u32_at(hdr, o);
    }
    if let Some(o) = get(19, 3) {
        let (known, fl, mcs) = (hdr[o], hdr[o + 1], hdr[o + 2]);
        if known & 0x02 != 0 {
            let bw40 = fl & 0x03 == 1;
            let sgi = known & 0x04 != 0 && fl & 0x04 != 0;
            let nss = (mcs / 8 + 1) as f32;
            let r = HT20[(mcs % 8) as usize] * nss * if bw40 { 2.08 } else { 1.0 };
            rt.rate = Some(r * if sgi { 10.0 / 9.0 } else { 1.0 });
            rt.phy = Phy::Ht;
        }
    }
    if let Some(o) = get(21, 12) {
        let (flags, bwc, mcs_nss) = (hdr[o + 2], hdr[o + 3], hdr[o + 4]);
        let (mcs, nss) = ((mcs_nss >> 4) as usize, (mcs_nss & 0x0f) as f32);
        if nss > 0.0 && mcs < VHT20.len() {
            let bw = match bwc {
                11.. => 160,
                4..=10 => 80,
                1..=3 => 40,
                _ => 20,
            };
            let r = VHT20[mcs] * nss * bw_factor(bw);
            rt.rate = Some(r * if flags & 0x04 != 0 { 10.0 / 9.0 } else { 1.0 });
            rt.phy = Phy::Vht;
        }
    }
    if let Some(o) = get(23, 12) {
        let d1 = u16_at(hdr, o)?;
        let d3 = u16_at(hdr, o + 4)?;
        let d5 = u16_at(hdr, o + 8)?;
        let d6 = u16_at(hdr, o + 10)?;
        if d1 & 0x0020 != 0 {
            let mcs = ((d3 >> 8) & 0x0f) as usize;
            let nss = ((d6 & 0x0f).max(1)) as f32;
            let bw = match d5 & 0x0f {
                1 => 40,
                2 => 80,
                3 => 160,
                _ => 20,
            };
            let gi = ((d5 >> 4) & 0x03).min(2) as usize;
            if mcs < HE20.len() {
                let r = HE20[mcs] * nss * bw_factor(bw);
                rt.rate = Some(r * [1.0, 0.94, 0.85][gi]);
                rt.phy = Phy::He;
            }
        }
    }
    Some(rt)
}

/// Geschätzte Sendedauer eines Frames in µs (ohne Rate: 24 Mbit/s angenommen)
pub fn airtime_us(rt: &Radiotap, frame_len: usize, new_ppdu: bool) -> f32 {
    let rate = rt.rate.filter(|&r| r > 0.0).unwrap_or(24.0);
    let mut t = frame_len as f32 * 8.0 / rate;
    if new_ppdu {
        t += rt.phy.preamble_us();
    }
    t
}

/// MAC-Adresse ab `off` (muss vorher längengeprüft sein, sonst `None`)
pub fn mac_at(b: &[u8], off: usize) -> Option<Mac> {
    Some(Mac(b.get(off..off + 6)?.try_into().ok()?))
}

pub fn is_unicast(m: &Mac) -> bool {
    m.0[0] & 1 == 0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Radiotap-Kopf mit Flags, Rate, Signal (Present-Bits 1, 2, 5)
    pub fn rt_header(signal: i8, rate_500k: u8) -> Vec<u8> {
        let present: u32 = (1 << 1) | (1 << 2) | (1 << 5);
        let mut v = vec![0, 0, 0, 0];
        v.extend(present.to_le_bytes());
        v.push(0); // Flags
        v.push(rate_500k); // Rate
        v.push(signal as u8); // Signal
        let len = v.len() as u16;
        v[2..4].copy_from_slice(&len.to_le_bytes());
        v
    }

    #[test]
    fn radiotap_basic() {
        let h = rt_header(-61, 12);
        let rt = parse_radiotap(&h).unwrap();
        assert_eq!(rt.length, 11);
        assert_eq!(rt.signal, Some(-61));
        assert_eq!(rt.rate, Some(6.0));
        assert_eq!(rt.phy, Phy::Ofdm);
        // 100 Byte bei 6 Mbit/s + 20 µs Präambel
        assert!((airtime_us(&rt, 100, true) - (100.0 * 8.0 / 6.0 + 20.0)).abs() < 0.01);
    }

    #[test]
    fn radiotap_tsft_alignment_and_he() {
        // TSFT (8, ausgerichtet), Flags, Signal, HE
        let present: u32 = 1 | (1 << 1) | (1 << 5) | (1 << 23);
        let mut v = vec![0, 0, 0, 0];
        v.extend(present.to_le_bytes());
        v.extend([0u8; 8]); // TSFT ab 8
        v.push(0x10); // Flags (FCS dabei)
        v.push((-48i8) as u8); // Signal
        // HE ab 18 (2er-Ausrichtung)
        let d1: u16 = 0x0020;
        let d3: u16 = 7 << 8; // MCS 7
        let d5: u16 = 2; // 80 MHz, GI 0,8
        let d6: u16 = 2; // 2 Ströme
        for d in [d1, 0, d3, 0, d5, d6] {
            v.extend(d.to_le_bytes());
        }
        let len = v.len() as u16;
        v[2..4].copy_from_slice(&len.to_le_bytes());
        let rt = parse_radiotap(&v).unwrap();
        assert_eq!(rt.signal, Some(-48));
        assert_eq!(rt.phy, Phy::He);
        assert!((rt.rate.unwrap() - 86.0 * 2.0 * 4.5).abs() < 0.1);
    }

    #[test]
    fn radiotap_junk() {
        for n in 0..64 {
            let junk: Vec<u8> = (0..n).map(|k| ((k * 37 + 3) % 256) as u8).collect();
            let _ = parse_radiotap(&junk);
            let mut j2 = junk.clone();
            if j2.len() >= 4 {
                j2[0] = 0;
                j2[2] = n as u8;
                j2[3] = 0;
                let _ = parse_radiotap(&j2);
            }
        }
    }
}
