//! nl80211 über einen rohen Generic-Netlink-Socket (ohne libnl): WLAN-Interfaces auflisten,
//! Scan-Cache des Kernels lesen (ohne root), Scan auslösen (braucht CAP_NET_ADMIN).

use std::io;

use wd_core::wifi::{AccessPoint, Mac};

const NETLINK_GENERIC: i32 = 16;
const NLM_F_REQUEST: u16 = 0x01;
const NLM_F_ACK: u16 = 0x04;
const NLM_F_DUMP: u16 = 0x300;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLA_TYPE_MASK: u16 = 0x3fff;

const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

const CMD_GET_INTERFACE: u8 = 5;
const CMD_GET_SCAN: u8 = 32;
const CMD_TRIGGER_SCAN: u8 = 33;

const ATTR_WIPHY: u16 = 1;
const ATTR_IFINDEX: u16 = 3;
const ATTR_IFNAME: u16 = 4;
const ATTR_IFTYPE: u16 = 5;
const ATTR_MAC: u16 = 6;
const ATTR_BSS: u16 = 47;

const BSS_BSSID: u16 = 1;
const BSS_FREQUENCY: u16 = 2;
const BSS_BEACON_INTERVAL: u16 = 4;
const BSS_CAPABILITY: u16 = 5;
const BSS_INFORMATION_ELEMENTS: u16 = 6;
const BSS_SIGNAL_MBM: u16 = 7;
const BSS_STATUS: u16 = 9;
const BSS_SEEN_MS_AGO: u16 = 10;
const BSS_BEACON_IES: u16 = 11;

pub const IFTYPE_STATION: u32 = 2;
pub const IFTYPE_MONITOR: u32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Interface {
    pub index: u32,
    pub name: String,
    pub iftype: u32,
    pub wiphy: u32,
    pub mac: Mac,
}

/// Ergebnis von [`Nl80211::trigger_scan`]
#[derive(Debug, PartialEq, Eq)]
pub enum Trigger {
    Started,
    /// läuft schon (z.B. von NetworkManager)
    Busy,
    /// keine Berechtigung (CAP_NET_ADMIN fehlt)
    NotPermitted,
    Failed(i32),
}

pub struct Nl80211 {
    fd: i32,
    family: u16,
    seq: u32,
    buf: Vec<u8>,
}

impl Drop for Nl80211 {
    fn drop(&mut self) {
        // SAFETY: eigener, offener Deskriptor
        unsafe { libc::close(self.fd) };
    }
}

/// Netlink-Attribut-Iterator über `b` (Typ ohne Flags, Inhalt)
fn attrs(b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut off = 0usize;
    std::iter::from_fn(move || {
        let h = b.get(off..off + 4)?;
        let len = u16::from_ne_bytes([h[0], h[1]]) as usize;
        let ty = u16::from_ne_bytes([h[2], h[3]]) & NLA_TYPE_MASK;
        if len < 4 {
            return None;
        }
        let data = b.get(off + 4..off + len)?;
        off += (len + 3) & !3;
        Some((ty, data))
    })
}

fn u32_of(d: &[u8]) -> Option<u32> {
    Some(u32::from_ne_bytes(d.get(..4)?.try_into().ok()?))
}

fn u16_of(d: &[u8]) -> Option<u16> {
    Some(u16::from_ne_bytes(d.get(..2)?.try_into().ok()?))
}

fn cstr(d: &[u8]) -> String {
    let end = d.iter().position(|&b| b == 0).unwrap_or(d.len());
    String::from_utf8_lossy(&d[..end]).into_owned()
}

fn put_attr(msg: &mut Vec<u8>, ty: u16, data: &[u8]) {
    let len = 4 + data.len();
    msg.extend_from_slice(&(len as u16).to_ne_bytes());
    msg.extend_from_slice(&ty.to_ne_bytes());
    msg.extend_from_slice(data);
    while !msg.len().is_multiple_of(4) {
        msg.push(0);
    }
}

impl Nl80211 {
    pub fn open() -> io::Result<Self> {
        // SAFETY: einfache Systemaufrufe mit gültigen Argumenten
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                NETLINK_GENERIC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut nl = Nl80211 {
            fd,
            family: 0,
            seq: 1,
            buf: vec![0u8; 1 << 20],
        };
        // SAFETY: sockaddr_nl ist ein einfaches C-Struct; Länge korrekt angegeben
        unsafe {
            let mut sa: libc::sockaddr_nl = std::mem::zeroed();
            sa.nl_family = libc::AF_NETLINK as u16;
            if libc::bind(
                fd,
                (&sa as *const libc::sockaddr_nl).cast(),
                size_of::<libc::sockaddr_nl>() as u32,
            ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            // nicht ewig auf den Kernel warten
            let tv = libc::timeval {
                tv_sec: 3,
                tv_usec: 0,
            };
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&tv as *const libc::timeval).cast(),
                size_of::<libc::timeval>() as u32,
            );
        }
        let mut name = b"nl80211".to_vec();
        name.push(0);
        let mut family = None;
        nl.request(
            GENL_ID_CTRL,
            CTRL_CMD_GETFAMILY,
            0,
            &[(CTRL_ATTR_FAMILY_NAME, &name)],
            |a| {
                for (ty, d) in attrs(a) {
                    if ty == CTRL_ATTR_FAMILY_ID {
                        family = u16_of(d);
                    }
                }
            },
        )?;
        nl.family = family.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "nl80211 nicht verfügbar (kein WLAN-Treiber?)",
            )
        })?;
        Ok(nl)
    }

    /// Anfrage senden und Antworten lesen; `each` bekommt die Attribute jeder Antwortnachricht.
    /// Fehler des Kernels kommen als `io::Error` mit errno zurück.
    fn request(
        &mut self,
        family: u16,
        cmd: u8,
        flags: u16,
        a: &[(u16, &[u8])],
        mut each: impl FnMut(&[u8]),
    ) -> io::Result<()> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let mut msg = vec![0u8; 16];
        msg.extend_from_slice(&[cmd, 1, 0, 0]);
        for (ty, d) in a {
            put_attr(&mut msg, *ty, d);
        }
        let len = msg.len() as u32;
        msg[0..4].copy_from_slice(&len.to_ne_bytes());
        msg[4..6].copy_from_slice(&family.to_ne_bytes());
        msg[6..8].copy_from_slice(&(NLM_F_REQUEST | flags).to_ne_bytes());
        msg[8..12].copy_from_slice(&seq.to_ne_bytes());
        // SAFETY: Puffer mit Länge
        if unsafe { libc::send(self.fd, msg.as_ptr().cast(), msg.len(), 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let expect_more = flags & (NLM_F_DUMP | NLM_F_ACK) != 0;
        loop {
            // SAFETY: Puffer mit Länge
            let n = unsafe { libc::recv(self.fd, self.buf.as_mut_ptr().cast(), self.buf.len(), 0) };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            let data = &self.buf[..n as usize];
            let mut off = 0;
            let mut finished = false;
            while let Some(h) = data.get(off..off + 16) {
                let mlen = u32::from_ne_bytes(h[0..4].try_into().unwrap()) as usize;
                let mtype = u16::from_ne_bytes([h[4], h[5]]);
                let mseq = u32::from_ne_bytes(h[8..12].try_into().unwrap());
                if mlen < 16 || off + mlen > data.len() {
                    break;
                }
                let body = &data[off + 16..off + mlen];
                off += (mlen + 3) & !3;
                if mseq != seq {
                    continue; // alte Antwort
                }
                match mtype {
                    NLMSG_DONE => finished = true,
                    NLMSG_ERROR => {
                        let err = body
                            .get(..4)
                            .map_or(0, |b| i32::from_ne_bytes(b.try_into().unwrap()));
                        if err != 0 {
                            return Err(io::Error::from_raw_os_error(-err));
                        }
                        finished = true; // ACK
                    }
                    _ => {
                        if let Some(a) = body.get(4..) {
                            each(a);
                        }
                        if !expect_more {
                            finished = true;
                        }
                    }
                }
            }
            if finished {
                return Ok(());
            }
        }
    }

    pub fn interfaces(&mut self) -> io::Result<Vec<Interface>> {
        let mut out = Vec::new();
        let fam = self.family;
        self.request(fam, CMD_GET_INTERFACE, NLM_F_DUMP, &[], |a| {
            let mut i = Interface {
                index: 0,
                name: String::new(),
                iftype: 0,
                wiphy: 0,
                mac: Mac::default(),
            };
            for (ty, d) in attrs(a) {
                match ty {
                    ATTR_IFINDEX => i.index = u32_of(d).unwrap_or(0),
                    ATTR_IFNAME => i.name = cstr(d),
                    ATTR_IFTYPE => i.iftype = u32_of(d).unwrap_or(0),
                    ATTR_WIPHY => i.wiphy = u32_of(d).unwrap_or(0),
                    ATTR_MAC if d.len() >= 6 => i.mac = Mac(d[..6].try_into().unwrap()),
                    _ => {}
                }
            }
            if i.index != 0 && !i.name.is_empty() {
                out.push(i);
            }
        })?;
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Scan-Cache des Kernels lesen (geht ohne besondere Rechte)
    pub fn scan_dump(&mut self, ifindex: u32) -> io::Result<Vec<AccessPoint>> {
        let mut out = Vec::new();
        let fam = self.family;
        self.request(
            fam,
            CMD_GET_SCAN,
            NLM_F_DUMP,
            &[(ATTR_IFINDEX, &ifindex.to_ne_bytes())],
            |a| {
                for (ty, d) in attrs(a) {
                    if ty == ATTR_BSS
                        && let Some(ap) = parse_bss(d)
                    {
                        out.push(ap);
                    }
                }
            },
        )?;
        Ok(out)
    }

    /// Neuen Scan auslösen (braucht CAP_NET_ADMIN)
    pub fn trigger_scan(&mut self, ifindex: u32) -> Trigger {
        let fam = self.family;
        match self.request(
            fam,
            CMD_TRIGGER_SCAN,
            NLM_F_ACK,
            &[(ATTR_IFINDEX, &ifindex.to_ne_bytes())],
            |_| {},
        ) {
            Ok(()) => Trigger::Started,
            Err(e) => match e.raw_os_error() {
                Some(libc::EBUSY) => Trigger::Busy,
                Some(libc::EPERM) | Some(libc::EACCES) => Trigger::NotPermitted,
                Some(n) => Trigger::Failed(n),
                None => Trigger::Failed(0),
            },
        }
    }
}

fn parse_bss(b: &[u8]) -> Option<AccessPoint> {
    let mut bssid = None;
    let mut freq = 0u32;
    let mut cap = 0u16;
    let mut interval = None;
    let mut ies: &[u8] = &[];
    let mut beacon_ies: &[u8] = &[];
    let mut signal = -100.0f32;
    let mut status = None;
    let mut seen = None;
    for (ty, d) in attrs(b) {
        match ty {
            BSS_BSSID if d.len() >= 6 => bssid = Some(Mac(d[..6].try_into().unwrap())),
            BSS_FREQUENCY => freq = u32_of(d).unwrap_or(0),
            BSS_CAPABILITY => cap = u16_of(d).unwrap_or(0),
            BSS_BEACON_INTERVAL => interval = u16_of(d),
            BSS_INFORMATION_ELEMENTS => ies = d,
            BSS_BEACON_IES => beacon_ies = d,
            BSS_SIGNAL_MBM => signal = u32_of(d).map_or(-100.0, |v| v as i32 as f32 / 100.0),
            BSS_STATUS => status = u32_of(d),
            BSS_SEEN_MS_AGO => seen = u32_of(d),
            _ => {}
        }
    }
    // Probe-Response-IEs sind vollständiger (SSID auch bei versteckten Netzen); sonst Beacon
    let raw = if ies.is_empty() { beacon_ies } else { ies };
    let mut ap = AccessPoint::from_scan(bssid?, freq as f64, signal, cap, raw.to_vec())?;
    if ap.ssid.is_empty() && !beacon_ies.is_empty() && raw.as_ptr() != beacon_ies.as_ptr() {
        // manche Treiber liefern nur im Beacon die SSID
        if let Some(s) = wd_core::wifi::ies::BeaconInfo::parse(beacon_ies).ssid {
            ap.ssid = s;
        }
    }
    ap.beacon_interval = interval;
    ap.last_seen_ms = seen;
    ap.connected = status == Some(1);
    Some(ap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_roundtrip() {
        let mut m = Vec::new();
        put_attr(&mut m, 3, &7u32.to_ne_bytes());
        put_attr(&mut m, 4, b"wlan0\0");
        put_attr(&mut m, 0x8000 | 47, &[1, 2, 3]); // verschachtelt-Flag wird ausgeblendet
        let v: Vec<(u16, Vec<u8>)> = attrs(&m).map(|(t, d)| (t, d.to_vec())).collect();
        assert_eq!(v.len(), 3);
        assert_eq!(u32_of(&v[0].1), Some(7));
        assert_eq!(cstr(&v[1].1), "wlan0");
        assert_eq!(v[2], (47, vec![1, 2, 3]));
        // abgeschnitten: keine Panik
        assert_eq!(attrs(&m[..m.len() - 3]).count(), 2);
    }

    #[test]
    fn bss_parsing() {
        let mut ies = vec![0u8, 4, b'T', b'e', b's', b't', 3, 1, 6];
        ies.extend([
            48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
        ]);
        let mut b = Vec::new();
        put_attr(&mut b, BSS_BSSID, &[0xa4, 0x2b, 0xb0, 1, 2, 3]);
        put_attr(&mut b, BSS_FREQUENCY, &2437u32.to_ne_bytes());
        put_attr(&mut b, BSS_CAPABILITY, &0x0011u16.to_ne_bytes());
        put_attr(&mut b, BSS_SIGNAL_MBM, &(-5600i32).to_ne_bytes());
        put_attr(&mut b, BSS_STATUS, &1u32.to_ne_bytes());
        put_attr(&mut b, BSS_SEEN_MS_AGO, &120u32.to_ne_bytes());
        put_attr(&mut b, BSS_INFORMATION_ELEMENTS, &ies);
        let ap = parse_bss(&b).unwrap();
        assert_eq!(ap.ssid, "Test");
        assert_eq!(ap.channel(), 6);
        assert_eq!(ap.signal_dbm, -56.0);
        assert!(ap.connected);
        assert_eq!(ap.last_seen_ms, Some(120));
        assert_eq!(ap.security, "WPA2-Personal");
    }
}
