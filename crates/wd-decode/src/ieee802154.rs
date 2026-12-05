//! IEEE 802.15.4 (D1): MAC-Kopf (Rahmenart, PAN, Adressen, Sicherheit) und eine Einordnung der
//! Nutzlast als Zigbee (NWK-Kopf), Thread/6LoWPAN oder allgemeines 802.15.4.
//!
//! Zigbee verschlüsselt erst in der NWK-Schicht (MAC-Rahmen offen, NWK-Kopf lesbar), Thread
//! verschlüsselt schon auf MAC-Ebene. Ein MAC-verschlüsselter Datenrahmen ist darum fast immer Thread.

use std::collections::HashMap;

use crate::{Decoder, Event, Medium, Packet, hex};

#[derive(Default)]
pub struct Ieee802154Decoder {
    /// (PAN, Kurzadresse) → erweiterte Adresse, gelernt aus Zigbee-NWK-Köpfen und Thread-Rahmen
    ext_of: HashMap<(u16, u16), u64>,
}

/// Mittenfrequenz eines 2.4-GHz-Kanals (11–26) in MHz
pub fn freq(ch: u16) -> f32 {
    2405.0 + 5.0 * (ch as f32 - 11.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Addr {
    None,
    Short(u16),
    Ext(u64),
}

impl Addr {
    fn show(self) -> String {
        match self {
            Addr::None => "–".into(),
            Addr::Short(s) => format!("{s:04x}"),
            Addr::Ext(e) => ext(e),
        }
    }
}

fn ext(e: u64) -> String {
    e.to_be_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Zerlegter MAC-Kopf
#[derive(Clone, Debug, PartialEq)]
pub struct MacHeader {
    pub frame_type: u8,
    pub security: bool,
    pub pending: bool,
    pub ack_req: bool,
    pub version: u8,
    pub seq: Option<u8>,
    pub dst_pan: Option<u16>,
    pub dst: Addr,
    pub src_pan: Option<u16>,
    pub src: Addr,
    /// Beginn der Nutzlast (nach Sicherheitskopf)
    pub payload: usize,
}

struct Rd<'a> {
    d: &'a [u8],
    i: usize,
}

impl Rd<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.d.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }
    fn u64(&mut self) -> Option<u64> {
        let s = self.d.get(self.i..self.i + 8)?;
        self.i += 8;
        Some(u64::from_le_bytes(s.try_into().ok()?))
    }
    fn addr(&mut self, mode: u8) -> Option<Addr> {
        Some(match mode {
            2 => Addr::Short(self.u16()?),
            3 => Addr::Ext(self.u64()?),
            _ => Addr::None,
        })
    }
}

pub fn parse_mac(d: &[u8]) -> Option<MacHeader> {
    let mut r = Rd { d, i: 0 };
    let fcf = r.u16()?;
    let frame_type = (fcf & 7) as u8;
    let security = fcf & (1 << 3) != 0;
    let pending = fcf & (1 << 4) != 0;
    let ack_req = fcf & (1 << 5) != 0;
    let comp = fcf & (1 << 6) != 0;
    let seq_suppr = fcf & (1 << 8) != 0;
    let ie = fcf & (1 << 9) != 0;
    let dmode = ((fcf >> 10) & 3) as u8;
    let version = ((fcf >> 12) & 3) as u8;
    let smode = ((fcf >> 14) & 3) as u8;
    let seq = if version == 2 && seq_suppr {
        None
    } else {
        Some(r.u8()?)
    };
    // welche PAN-Kennungen vorhanden sind
    let (has_dpan, has_span) = if version < 2 {
        (dmode != 0, smode != 0 && !(comp && dmode != 0))
    } else {
        match (dmode != 0, smode != 0) {
            (true, true) => (true, !comp),
            (true, false) => (!comp, false),
            (false, true) => (false, !comp),
            (false, false) => (comp, false),
        }
    };
    let dst_pan = if has_dpan { Some(r.u16()?) } else { None };
    let dst = r.addr(dmode)?;
    let src_pan = if has_span { Some(r.u16()?) } else { None };
    let src = r.addr(smode)?;
    if security {
        let sc = r.u8()?;
        if !(version == 2 && sc & (1 << 5) != 0) {
            r.u16()?;
            r.u16()?; // Rahmenzähler
        }
        r.i += [0, 1, 5, 9][((sc >> 3) & 3) as usize];
    }
    if ie {
        // Header-IEs bis zum Abschluss-IE überspringen
        loop {
            let h = r.u16()?;
            let len = (h & 0x7f) as usize;
            let id = (h >> 7) & 0xff;
            r.i += len;
            if id == 0x7e || id == 0x7f {
                break;
            }
        }
    }
    if r.i > d.len() {
        return None;
    }
    Some(MacHeader {
        frame_type,
        security,
        pending,
        ack_req,
        version,
        seq,
        dst_pan,
        dst,
        src_pan,
        src,
        payload: r.i,
    })
}

fn frame_name(t: u8) -> &'static str {
    match t {
        0 => "Beacon",
        1 => "Daten",
        2 => "ACK",
        3 => "MAC-Befehl",
        5 => "Multipurpose",
        6 => "Fragment",
        _ => "erweitert",
    }
}

fn mac_cmd(id: u8) -> &'static str {
    match id {
        1 => "Association Request",
        2 => "Association Response",
        3 => "Disassociation",
        4 => "Data Request",
        5 => "PAN ID Conflict",
        6 => "Orphan",
        7 => "Beacon Request",
        8 => "Coordinator Realignment",
        9 => "GTS Request",
        _ => "MAC-Befehl",
    }
}

/// Zigbee-NWK-Kopf: (Rahmenart, Zieladresse, Quelladresse, Quell-IEEE, Sicherheit, Radius)
struct Nwk {
    frame_type: u8,
    dst: u16,
    src: u16,
    src_ieee: Option<u64>,
    secured: bool,
    radius: u8,
}

fn parse_zigbee_nwk(p: &[u8]) -> Option<Nwk> {
    let mut r = Rd { d: p, i: 0 };
    let fcf = r.u16()?;
    let frame_type = (fcf & 3) as u8;
    let proto = ((fcf >> 2) & 0xf) as u8;
    if !(proto == 2 || proto == 3) || frame_type == 2 {
        return None;
    }
    if frame_type == 3 {
        // Inter-PAN: kein weiterer Kopf
        return Some(Nwk {
            frame_type,
            dst: 0xffff,
            src: 0xffff,
            src_ieee: None,
            secured: false,
            radius: 0,
        });
    }
    let dst = r.u16()?;
    let src = r.u16()?;
    let radius = r.u8()?;
    r.u8()?; // Folgenummer
    if fcf & (1 << 11) != 0 {
        r.u64()?;
    }
    let src_ieee = if fcf & (1 << 12) != 0 {
        Some(r.u64()?)
    } else {
        None
    };
    Some(Nwk {
        frame_type,
        dst,
        src,
        src_ieee,
        secured: fcf & (1 << 9) != 0,
        radius,
    })
}

/// 6LoWPAN-Dispatch (RFC 4944/6282): IPHC, Mesh, Fragment, unkomprimiertes IPv6
fn lowpan_dispatch(b: u8) -> Option<&'static str> {
    match b {
        0x41 => Some("IPv6"),
        0x60..=0x7f => Some("IPHC"),
        0x80..=0xbf => Some("Mesh"),
        0xc0..=0xc7 => Some("Fragment (erstes)"),
        0xe0..=0xe7 => Some("Fragment"),
        _ => None,
    }
}

impl Ieee802154Decoder {
    fn device_key(&self, pan: Option<u16>, a: Addr) -> Option<String> {
        match a {
            Addr::None => None,
            Addr::Ext(e) => Some(ext(e)),
            Addr::Short(s) => {
                let pan = pan.unwrap_or(0xffff);
                match self.ext_of.get(&(pan, s)) {
                    Some(&e) => Some(ext(e)),
                    None => Some(format!("PAN {pan:04x} / {s:04x}")),
                }
            }
        }
    }
}

impl Decoder for Ieee802154Decoder {
    fn name(&self) -> &'static str {
        "IEEE 802.15.4 (Zigbee, Thread)"
    }

    fn decode(&mut self, p: &Packet) -> Option<Event> {
        let Medium::Ieee802154 { lqi } = p.medium else {
            return None;
        };
        let mut e = Event {
            t: p.t,
            protocol: "802.15.4",
            channel: p.channel,
            freq_mhz: p.channel.map(freq),
            rssi: p.rssi,
            ..Default::default()
        };
        e.field("LQI", lqi.to_string());
        let Some(h) = parse_mac(&p.data) else {
            e.kind = "ungültig".into();
            e.summary = format!("{} Byte, Kopf unvollständig", p.data.len());
            e.field("Rohdaten", hex(&p.data));
            return Some(e);
        };
        e.kind = frame_name(h.frame_type).into();
        let pan = h.src_pan.or(h.dst_pan);
        e.field("Rahmenart", e.kind.clone());
        e.field("Version", ["2003", "2006", "2015", "?"][h.version as usize]);
        if let Some(s) = h.seq {
            e.field("Folgenummer", s.to_string());
        }
        if let Some(pn) = pan {
            e.field("PAN", format!("{pn:04x}"));
        }
        e.field("Quelle", h.src.show());
        e.field("Ziel", h.dst.show());
        let mut flags = Vec::new();
        if h.security {
            flags.push("MAC-verschlüsselt");
        }
        if h.ack_req {
            flags.push("ACK verlangt");
        }
        if h.pending {
            flags.push("Daten ausstehend");
        }
        if !flags.is_empty() {
            e.field("Merkmale", flags.join(", "));
        }
        let pl = &p.data[h.payload.min(p.data.len())..];
        let mut summary = Vec::new();
        match h.frame_type {
            2 => {
                summary.push(format!("ACK #{}", h.seq.unwrap_or(0)));
            }
            0 => beacon(pl, &mut e, &mut summary),
            3 => {
                if h.security {
                    summary.push("MAC-Befehl (verschlüsselt)".into());
                } else if let Some(&id) = pl.first() {
                    e.kind = mac_cmd(id).into();
                    summary.push(e.kind.clone());
                }
            }
            1 => {
                if h.security {
                    e.protocol = "Thread";
                    summary.push("Daten (MAC-verschlüsselt)".into());
                } else if let Some(n) = parse_zigbee_nwk(pl) {
                    e.protocol = "Zigbee";
                    if let (Some(ie), Some(pn)) = (n.src_ieee, pan) {
                        self.ext_of.insert((pn, n.src), ie);
                    }
                    let k = match n.frame_type {
                        0 => "NWK-Daten",
                        1 => "NWK-Befehl",
                        _ => "Inter-PAN",
                    };
                    e.kind = k.into();
                    e.field("NWK-Quelle", format!("{:04x}", n.src));
                    e.field("NWK-Ziel", format!("{:04x}", n.dst));
                    e.field("Radius", n.radius.to_string());
                    if let Some(ie) = n.src_ieee {
                        e.field("NWK-Quell-IEEE", ext(ie));
                    }
                    summary.push(format!(
                        "{k} {:04x} → {:04x}{}",
                        n.src,
                        n.dst,
                        if n.secured {
                            " (NWK-verschlüsselt)"
                        } else {
                            ""
                        }
                    ));
                } else if let Some(d) = pl.first().and_then(|&b| lowpan_dispatch(b)) {
                    e.protocol = "Thread";
                    e.kind = format!("6LoWPAN {d}");
                    // MLE (UDP 19788) ist unverschlüsselt auf MAC-Ebene: Mesh-Aufbau, Advertisements
                    summary.push(format!("6LoWPAN {d}"));
                } else {
                    summary.push(format!("Daten, {} Byte", pl.len()));
                }
            }
            _ => summary.push(format!("{} Byte", pl.len())),
        }
        e.device = self.device_key(pan, h.src);
        if e.device.is_none() && h.frame_type == 0 {
            e.device = pan.map(|p| format!("PAN {p:04x}"));
        }
        if !pl.is_empty() {
            e.field("Nutzlast", hex(pl));
        }
        let route = match (h.src, h.dst) {
            (Addr::None, Addr::None) => String::new(),
            (s, d) => format!("{} → {}", s.show(), d.show()),
        };
        if !route.is_empty() && h.frame_type != 2 {
            summary.push(route);
        }
        e.summary = summary.join(" · ");
        Some(e)
    }
}

fn beacon(pl: &[u8], e: &mut Event, summary: &mut Vec<String>) {
    let mut r = Rd { d: pl, i: 0 };
    let Some(sf) = r.u16() else { return };
    let coord = sf & (1 << 14) != 0;
    let assoc = sf & (1 << 15) != 0;
    e.field(
        "Superframe",
        format!(
            "{:04x}{}{}",
            sf,
            if coord { ", PAN-Koordinator" } else { "" },
            if assoc { ", Beitritt erlaubt" } else { "" }
        ),
    );
    let Some(gts) = r.u8() else { return };
    let ng = (gts & 7) as usize;
    if ng > 0 {
        r.i += 1 + 3 * ng;
    }
    let Some(pend) = r.u8() else { return };
    r.i += 2 * (pend & 7) as usize + 8 * ((pend >> 4) & 7) as usize;
    let bp = pl.get(r.i..).unwrap_or(&[]);
    match bp.first() {
        Some(0x00) if bp.len() >= 11 => {
            e.protocol = "Zigbee";
            let stack = bp[1] & 0x0f;
            let xpan = u64::from_le_bytes(bp[3..11].try_into().unwrap());
            e.field(
                "Stack-Profil",
                match stack {
                    2 => "Zigbee PRO".to_string(),
                    1 => "Zigbee 2006".to_string(),
                    s => s.to_string(),
                },
            );
            e.field("Erweiterte PAN", ext(xpan));
            summary.push(format!(
                "Zigbee-Beacon{}",
                if assoc { ", Beitritt erlaubt" } else { "" }
            ));
        }
        Some(0x03) if bp.len() >= 18 => {
            e.protocol = "Thread";
            let name = String::from_utf8_lossy(&bp[2..18])
                .trim_end_matches('\0')
                .to_string();
            e.field("Netzname", name.clone());
            e.name = Some(name.clone());
            summary.push(format!("Thread-Beacon „{name}“"));
        }
        _ => summary.push("Beacon".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(d: &[u8]) -> Packet {
        Packet {
            t: 0.0,
            t_dev_us: None,
            channel: Some(15),
            rssi: Some(-60.0),
            medium: Medium::Ieee802154 { lqi: 200 },
            data: d.to_vec(),
        }
    }

    fn h(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn ack() {
        let e = Ieee802154Decoder::default()
            .decode(&pkt(&h("02002a")))
            .unwrap();
        assert_eq!(e.kind, "ACK");
        assert!(e.device.is_none());
        assert_eq!(e.freq_mhz, Some(2425.0));
    }

    #[test]
    fn beacon_request() {
        // Beacon Request: FCF 0803, Folgenummer, Ziel-PAN ffff, Ziel ffff, Befehl 07
        let e = Ieee802154Decoder::default()
            .decode(&pkt(&h("030801ffffffff07")))
            .unwrap();
        assert_eq!(e.kind, "Beacon Request");
    }

    #[test]
    fn zigbee_data_learns_ieee() {
        // MAC: Daten, PAN-Kompression, kurze Adressen; PAN 1a62, Ziel 0000, Quelle 796f
        // NWK: Daten, Version 2, Quell-IEEE vorhanden (Bit 12), Ziel 0000, Quelle 796f, Radius 30
        let mac = "4188".to_string() + "17" + "621a" + "0000" + "6f79";
        let nwk = "0810".to_string() + "0000" + "6f79" + "1e" + "05" + "0807060504030201" + "aabb";
        let mut dec = Ieee802154Decoder::default();
        let e = dec.decode(&pkt(&h(&(mac.clone() + &nwk)))).unwrap();
        assert_eq!(e.protocol, "Zigbee");
        assert_eq!(e.device.as_deref(), Some("01:02:03:04:05:06:07:08"));
        // nächster Rahmen ohne IEEE wird demselben Gerät zugeordnet
        let nwk2 = "0800".to_string() + "0000" + "6f79" + "1e" + "06" + "aabb";
        let e2 = dec.decode(&pkt(&h(&(mac + &nwk2)))).unwrap();
        assert_eq!(e2.device, e.device);
    }

    #[test]
    fn thread_secured_data() {
        // Daten, Sicherheit, PAN-Kompression, Version 2006, erweiterte Adressen; Sicherheitsstufe 5,
        // Schlüsselmodus 1
        let d = "69dc".to_string()
            + "33"
            + "cdab"
            + "1122334455667788"
            + "8877665544332211"
            + "0d"
            + "01000000"
            + "01"
            + "deadbeef";
        let e = Ieee802154Decoder::default().decode(&pkt(&h(&d))).unwrap();
        assert_eq!(e.protocol, "Thread");
        assert_eq!(e.device.as_deref(), Some("11:22:33:44:55:66:77:88"));
    }

    #[test]
    fn garbage_is_safe() {
        let mut dec = Ieee802154Decoder::default();
        for n in 0..40 {
            let d: Vec<u8> = (0..n).map(|i| (i * 37 + n) as u8).collect();
            let _ = dec.decode(&pkt(&d));
        }
        let _ = dec.decode(&pkt(&h("ffffffffffffffffffff")));
    }
}
