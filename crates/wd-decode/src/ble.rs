//! BLE-Advertising (D2) mit Drohnen-Remote-ID nach ASTM F3411 (D3). Eingang sind die
//! AD-Strukturen, wie sie ein Scanner (ESP32) zusammen mit Adresse und Pegel meldet.

use crate::{Decoder, Event, Medium, Packet, colon, company, hex};

pub struct BleAdvDecoder;

impl Decoder for BleAdvDecoder {
    fn name(&self) -> &'static str {
        "BLE-Advertising"
    }

    fn decode(&mut self, p: &Packet) -> Option<Event> {
        let Medium::BleAdv {
            addr,
            addr_type,
            props,
            phy,
        } = &p.medium
        else {
            return None;
        };
        let mut e = Event {
            t: p.t,
            protocol: "BLE",
            device: Some(colon(addr)),
            kind: adv_kind(*props).into(),
            channel: p.channel,
            freq_mhz: p.channel.map(ble_freq),
            rssi: p.rssi,
            ..Default::default()
        };
        e.field("Adresse", colon(addr));
        e.field("Adressart", addr_kind(*addr_type, addr[0]));
        if *props & 0x10 == 0 {
            e.field("PHY", format!("{} / {}", phy_name(phy.0), phy_name(phy.1)));
        }
        let mut parts: Vec<String> = Vec::new();
        for (t, d) in ad_structures(&p.data) {
            ad_field(t, d, &mut e, &mut parts);
        }
        if e.name.is_none() && e.vendor.is_none() && p.data.is_empty() {
            parts.push("keine Daten".into());
        }
        e.summary = parts.join(" · ");
        Some(e)
    }
}

/// Frequenz eines BLE-Kanals (0–39) in MHz
pub fn ble_freq(ch: u16) -> f32 {
    match ch {
        37 => 2402.0,
        38 => 2426.0,
        39 => 2480.0,
        0..=10 => 2404.0 + 2.0 * ch as f32,
        _ => 2428.0 + 2.0 * (ch as f32 - 11.0),
    }
}

fn adv_kind(props: u8) -> &'static str {
    if props & 0x10 == 0 {
        return "erweitert";
    }
    match props & 0x0F {
        0x03 => "ADV_IND",
        0x05 | 0x0D => "ADV_DIRECT_IND",
        0x02 => "ADV_SCAN_IND",
        0x00 => "ADV_NONCONN_IND",
        0x0B | 0x0A => "SCAN_RSP",
        _ => "Advertising",
    }
}

fn phy_name(p: u8) -> &'static str {
    match p {
        1 => "1M",
        2 => "2M",
        3 => "Coded",
        _ => "–",
    }
}

fn addr_kind(t: u8, msb: u8) -> &'static str {
    match t {
        0 => "öffentlich",
        2 => "öffentlich (aufgelöst)",
        3 => "zufällig (aufgelöst)",
        _ => match msb >> 6 {
            0b11 => "zufällig, statisch",
            0b01 => "zufällig, privat auflösbar",
            0b00 => "zufällig, nicht auflösbar",
            _ => "zufällig",
        },
    }
}

/// AD-Strukturen: (Typ, Daten)
pub fn ad_structures(d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < d.len() {
        let len = d[i] as usize;
        if len == 0 || i + 1 + len > d.len() {
            break;
        }
        v.push((d[i + 1], &d[i + 2..i + 1 + len]));
        i += 1 + len;
    }
    v
}

fn le16(d: &[u8]) -> u16 {
    u16::from_le_bytes([d[0], d[1]])
}

fn uuid16_name(u: u16) -> String {
    company::service(u).map_or(format!("{u:04X}"), |n| format!("{n} ({u:04X})"))
}

fn ad_field(t: u8, d: &[u8], e: &mut Event, parts: &mut Vec<String>) {
    match t {
        0x01 if !d.is_empty() => e.field("Flags", format!("{:02x}", d[0])),
        0x02 | 0x03 => {
            let u: Vec<String> = d
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| uuid16_name(le16(c)))
                .collect();
            if let Some(n) = d
                .as_chunks::<2>()
                .0
                .iter()
                .find_map(|c| company::service(le16(c)))
            {
                parts.push(n.into());
                e.vendor.get_or_insert_with(|| n.into());
            }
            e.field("Dienste", u.join(", "));
        }
        0x06 | 0x07 => {
            let u: Vec<String> = d.as_chunks::<16>().0.iter().map(|c| uuid128(c)).collect();
            e.field("Dienste (128 Bit)", u.join(", "));
        }
        0x08 | 0x09 => {
            let n = String::from_utf8_lossy(d)
                .trim_end_matches('\0')
                .to_string();
            parts.insert(0, format!("„{n}“"));
            e.field("Name", n.clone());
            e.name = Some(n);
        }
        0x0A if !d.is_empty() => e.field("Sendeleistung", format!("{} dBm", d[0] as i8)),
        0x16 if d.len() >= 2 => service_data(le16(d), &d[2..], e, parts),
        0x19 if d.len() >= 2 => e.field("Erscheinungsbild", format!("{:04x}", le16(d))),
        0xFF if d.len() >= 2 => manufacturer(le16(d), &d[2..], e, parts),
        _ => e.field(&format!("AD {t:02x}"), hex(d)),
    }
}

fn uuid128(c: &[u8]) -> String {
    let b: Vec<u8> = c.iter().rev().copied().collect();
    format!(
        "{}-{}-{}-{}-{}",
        hex(&b[0..4]),
        hex(&b[4..6]),
        hex(&b[6..8]),
        hex(&b[8..10]),
        hex(&b[10..16])
    )
}

fn manufacturer(id: u16, d: &[u8], e: &mut Event, parts: &mut Vec<String>) {
    let cname = company::name(id).map_or(format!("Hersteller {id:04X}"), str::to_string);
    e.field("Hersteller", format!("{cname} ({id:04X})"));
    e.field("Herstellerdaten", hex(d));
    let detail = match id {
        0x004C => apple(d, e),
        0x0006 if d.first() == Some(&0x01) => Some("Microsoft CDP (Windows-Gerät)".into()),
        0x0006 if d.first() == Some(&0x03) => Some("Microsoft Swift Pair".into()),
        _ => None,
    };
    let s = detail.unwrap_or_else(|| cname.clone());
    parts.push(s.clone());
    e.vendor = Some(s);
}

/// Apple Continuity: Typ-Länge-Wert, häufigste Typen
fn apple(d: &[u8], e: &mut Event) -> Option<String> {
    let t = *d.first()?;
    Some(match t {
        0x02 if d.len() >= 23 => {
            let uuid = uuid128(&d[2..18].iter().rev().copied().collect::<Vec<_>>());
            let major = u16::from_be_bytes([d[18], d[19]]);
            let minor = u16::from_be_bytes([d[20], d[21]]);
            e.field("iBeacon", format!("{uuid} major {major} minor {minor}"));
            e.field("Sendeleistung (1 m)", format!("{} dBm", d[22] as i8));
            format!("iBeacon {major}/{minor}")
        }
        0x05 => "Apple AirDrop".into(),
        0x07 => "Apple AirPods/Beats".into(),
        0x09 => "Apple AirPlay-Ziel".into(),
        0x0C => "Apple Handoff".into(),
        0x0F => "Apple Nearby Action".into(),
        0x10 => "Apple Nearby Info (iPhone/iPad/Mac)".into(),
        0x12 => "Apple Find My (z.B. AirTag)".into(),
        0x16 => "Apple".into(),
        _ => format!("Apple (Typ {t:02x})"),
    })
}

fn service_data(uuid: u16, d: &[u8], e: &mut Event, parts: &mut Vec<String>) {
    e.field(&format!("Dienstdaten {}", uuid16_name(uuid)), hex(d));
    match uuid {
        0xFFFA => {
            e.protocol = "Remote ID";
            let s = remote_id(d, e);
            parts.push(s.clone());
            e.vendor = Some(s);
        }
        0xFEAA => {
            let s = match d.first() {
                Some(0x00) => "Eddystone-UID",
                Some(0x10) => "Eddystone-URL",
                Some(0x20) => "Eddystone-TLM",
                Some(0x30) => "Eddystone-EID",
                _ => "Eddystone",
            };
            parts.push(s.into());
            e.vendor = Some(s.into());
        }
        u => {
            if let Some(n) = company::service(u) {
                parts.push(n.into());
                e.vendor.get_or_insert_with(|| n.into());
            }
        }
    }
}

/// ASTM F3411 über BLE: Dienstdaten 0xFFFA = App-Code 0x0D, Zähler, Nachricht(en) à 25 Byte
fn remote_id(d: &[u8], e: &mut Event) -> String {
    if d.len() < 2 + 25 || d[0] != 0x0D {
        return "Remote ID".into();
    }
    let mut out = Vec::new();
    rid_message(&d[2..], e, &mut out);
    if out.is_empty() {
        "Remote ID".into()
    } else {
        format!("Remote ID: {}", out.join(", "))
    }
}

fn rid_message(m: &[u8], e: &mut Event, out: &mut Vec<String>) {
    if m.len() < 25 {
        return;
    }
    match m[0] >> 4 {
        0x0 => {
            // Basic ID: Art der Kennung (oberes Nibble), Art des Luftfahrzeugs, 20 Byte Kennung
            let id_type = m[1] >> 4;
            let id = String::from_utf8_lossy(&m[2..22])
                .trim_end_matches('\0')
                .to_string();
            let kind = match id_type {
                1 => "Seriennummer",
                2 => "CAA-Registrierung",
                3 => "UTM-Kennung",
                4 => "Sitzungskennung",
                _ => "Kennung",
            };
            e.field(kind, id.clone());
            e.name.get_or_insert(id.clone());
            out.push(id);
        }
        0x1 => {
            let lat = i32::from_le_bytes([m[5], m[6], m[7], m[8]]) as f64 * 1e-7;
            let lon = i32::from_le_bytes([m[9], m[10], m[11], m[12]]) as f64 * 1e-7;
            let alt = u16::from_le_bytes([m[15], m[16]]) as f32 * 0.5 - 1000.0;
            let height = u16::from_le_bytes([m[17], m[18]]) as f32 * 0.5 - 1000.0;
            e.field("Position", format!("{lat:.6}, {lon:.6}"));
            e.field("Höhe (WGS84)", format!("{alt:.1} m"));
            e.field("Höhe über Start", format!("{height:.1} m"));
            out.push(format!("{lat:.5}, {lon:.5}, {height:.0} m"));
        }
        0x4 => {
            let lat = i32::from_le_bytes([m[2], m[3], m[4], m[5]]) as f64 * 1e-7;
            let lon = i32::from_le_bytes([m[6], m[7], m[8], m[9]]) as f64 * 1e-7;
            e.field("Pilot", format!("{lat:.6}, {lon:.6}"));
            out.push("Pilotposition".into());
        }
        0x5 => {
            let id = String::from_utf8_lossy(&m[2..22])
                .trim_end_matches('\0')
                .to_string();
            e.field("Betreiber", id.clone());
            out.push(format!("Betreiber {id}"));
        }
        0xF => {
            // Paket aus mehreren Nachrichten: Grösse, Anzahl, Nachrichten
            let (size, n) = (m[1] as usize, m[2] as usize);
            if size == 25 {
                for k in 0..n {
                    let s = 3 + k * 25;
                    if s + 25 <= m.len() {
                        rid_message(&m[s..s + 25], e, out);
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(data: Vec<u8>, props: u8) -> Packet {
        Packet {
            t: 1.0,
            t_dev_us: None,
            channel: None,
            rssi: Some(-50.0),
            medium: Medium::BleAdv {
                addr: [0x46, 0x9d, 0xcf, 0x67, 0x8b, 0x5c],
                addr_type: 1,
                props,
                phy: (1, 0),
            },
            data,
        }
    }

    #[test]
    fn apple_nearby_from_esp32() {
        // echte Zeile vom ESP32-C5
        let d = (0..54)
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(
                    &"02011a17ff4c0009081302c0a80ac71b581608004530faa054d71a"[i..i + 2],
                    16,
                )
                .unwrap()
            })
            .collect();
        let e = BleAdvDecoder.decode(&pkt(d, 0x13)).unwrap();
        assert_eq!(e.kind, "ADV_IND");
        assert_eq!(e.device.as_deref(), Some("46:9d:cf:67:8b:5c"));
        assert!(e.vendor.unwrap().starts_with("Apple"));
        assert!(
            e.fields
                .iter()
                .any(|(k, v)| k == "Adressart" && v == "zufällig, privat auflösbar")
        );
    }

    #[test]
    fn name_and_service() {
        let mut d = vec![0x02, 0x01, 0x06];
        d.extend([0x05, 0x09, b'H', b'R', b'M', b'1']);
        d.extend([0x03, 0x03, 0x0D, 0x18]);
        let e = BleAdvDecoder.decode(&pkt(d, 0x10)).unwrap();
        assert_eq!(e.name.as_deref(), Some("HRM1"));
        assert_eq!(e.vendor.as_deref(), Some("Herzfrequenz"));
        assert_eq!(e.kind, "ADV_NONCONN_IND");
    }

    #[test]
    fn remote_id_basic_id() {
        let mut m = vec![0x02u8, 0x12]; // Basic ID v2, Seriennummer
        let mut id = b"1581F5FKD229400C".to_vec();
        id.resize(20, 0);
        m.extend(id);
        m.resize(25, 0);
        let mut sd = vec![0xFA, 0xFF, 0x0D, 0x01];
        sd.extend(m);
        let mut d = vec![sd.len() as u8 + 1, 0x16];
        d.extend(sd);
        let e = BleAdvDecoder.decode(&pkt(d, 0x10)).unwrap();
        assert_eq!(e.protocol, "Remote ID");
        assert_eq!(e.name.as_deref(), Some("1581F5FKD229400C"));
    }

    #[test]
    fn truncated_ad_is_safe() {
        let e = BleAdvDecoder
            .decode(&pkt(vec![0x09, 0xff, 0x4c], 0x13))
            .unwrap();
        assert!(e.vendor.is_none());
        assert!(
            BleAdvDecoder
                .decode(&pkt(vec![0x03, 0xff, 0x4c, 0x00], 0x13))
                .is_some()
        );
    }
}
