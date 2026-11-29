//! Monitormodus: Auswertung der Datensätze des Hilfsprogramms `wifidiver-monitor`
//! (Frames, Kanalwechsel, Meldungen) zu Netzen, Clients, Kanalauslastung und Ereignissen.
//!
//! Plattformunabhängig und ohne Hardware testbar; das Starten des Hilfsprogramms steckt in
//! `wd-wifi`. Zeiten sind Sekunden der monotonen Uhr des Hilfsprogramms (CLOCK_MONOTONIC).

use std::collections::{BTreeSet, HashMap};

use super::ap::{AccessPoint, Mac};
use super::frames::{airtime_us, is_unicast, mac_at, parse_radiotap};
use super::threats::{ThreatDetector, ThreatEvent};

/// Datensatz-Typen des Hilfsprogramms
const R_FRAME: u8 = 1;
const R_CHANNEL: u8 = 2;
const R_MSG: u8 = 3;
const R_READY: u8 = 4;
const R_STATS: u8 = 5;
/// Kopf: Typ u8, Flags u8, Länge u16, Frequenz u32, Originallänge u32, aux u32, Zeit u64 (ns)
pub const HDR_LEN: usize = 24;

/// Netze/Clients ohne Lebenszeichen danach vergessen
const EXPIRE_S: f64 = 300.0;

fn ema(old: Option<f32>, new: f32, a: f32) -> f32 {
    match old {
        None => new,
        Some(o) => o + a * (new - o),
    }
}

/// Ein Netz (BSSID), wie es im Monitormodus gehört wurde
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BssStat {
    pub ssid: String,
    /// Beacon ohne SSID
    pub hidden: bool,
    /// zuletzt ausgewerteter Beacon / Probe Response
    pub ap: Option<AccessPoint>,
    info_t: f64,
    /// gleitender Pegel
    pub signal: Option<f32>,
    pub sig_n: u32,
    pub beacons: u64,
    /// Daten-Frames vom AP
    pub frames: u64,
    pub retries: u64,
    pub first: f64,
    pub last: f64,
    /// Deauth/Disassoc mit dieser BSSID
    pub deauth: u64,
    /// Frequenz, auf der der Beacon gehört wurde
    pub tuned: u32,
    /// verbundene Clients (beim Schnappschuss gezählt)
    pub clients: u32,
    /// Hersteller (vom Aufrufer ergänzt, z.B. aus der OUI-Datenbank)
    pub vendor: String,
}

impl BssStat {
    fn new(now: f64) -> Self {
        Self {
            first: now,
            last: now,
            ..Default::default()
        }
    }

    /// PMF verlangt (laut Beacon)?
    pub fn pmf_required(&self) -> bool {
        self.ap
            .as_ref()
            .is_some_and(|a| a.pmf == super::ies::Pmf::Required)
    }
}

/// Ein Client (Station)
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StaStat {
    /// verbunden mit (zuletzt gesehen)
    pub bssid: Option<Mac>,
    pub signal: Option<f32>,
    pub frames: u64,
    pub bytes: u64,
    pub retries: u64,
    pub first: f64,
    pub last: f64,
    /// gesuchte SSIDs (Probe Requests)
    pub probes: BTreeSet<String>,
    pub freq: u32,
    /// Hersteller (vom Aufrufer ergänzt)
    pub vendor: String,
}

impl StaStat {
    fn new(now: f64) -> Self {
        Self {
            first: now,
            last: now,
            ..Default::default()
        }
    }
}

/// Messwerte eines Kanals (nur während der Adapter dort hört)
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ChanStat {
    /// geschätzte Belegung in % (gleitend)
    pub busy: Option<f32>,
    pub busy_last: f32,
    pub fps: f32,
    /// Anteil Wiederholungen in %
    pub retry: f32,
    /// Sekunden auf diesem Kanal
    pub observed: f64,
    pub frames_tot: u64,
    pub last: f64,
}

/// Zustand für die Oberfläche (zweimal pro Sekunde)
#[derive(Clone, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Snapshot {
    pub t: f64,
    pub bss: Vec<(Mac, BssStat)>,
    pub sta: Vec<(Mac, StaStat)>,
    /// nach Frequenz sortiert
    pub chan: Vec<(u32, ChanStat)>,
    /// eingestellte Frequenz
    pub freq: u32,
    /// (Interface, Art) sobald das Hilfsprogramm bereit ist
    pub ready: Option<(String, String)>,
    pub messages: Vec<String>,
    pub drops: u64,
    pub frames: u64,
    pub beacons: u64,
    pub bad: u64,
    /// Dauer eines Kanaldurchlaufs
    pub cycle_s: f64,
    /// Pegelwerte für den Signalverlauf seit dem letzten Schnappschuss: (Zeit, BSSID, dBm)
    pub samples: Vec<(f64, Mac, f32)>,
    pub events: Vec<ThreatEvent>,
    /// letzter Deauth/Disassoc für die Ortung: (dBm, Zeit, Frequenz, BSSID)
    pub threat_last: Option<(f32, f64, u32, Mac)>,
}

impl Snapshot {
    /// Netz mit dieser BSSID
    pub fn bss(&self, m: &Mac) -> Option<&BssStat> {
        self.bss.iter().find(|(k, _)| k == m).map(|(_, v)| v)
    }
}

#[derive(Default)]
pub struct MonitorStats {
    pub bss: HashMap<Mac, BssStat>,
    pub sta: HashMap<Mac, StaStat>,
    pub chan: HashMap<u32, ChanStat>,
    pub freq: u32,
    pub ready: Option<(String, String)>,
    pub messages: Vec<String>,
    pub drops: u64,
    pub frames: u64,
    pub beacons: u64,
    pub bad: u64,
    pub hops: u64,
    win_start: u64,
    win_busy: f32,
    win_frames: u32,
    win_retry: u32,
    ampdu: Option<u32>,
    cycle_first: u32,
    cycle_t0: u64,
    pub cycle_s: f64,
    samples: Vec<(f64, Mac, f32)>,
    sample_t: HashMap<Mac, f64>,
    threats: ThreatDetector,
}

fn mode_text(m: u32) -> &'static str {
    match m {
        0 => "vorhandenes Monitor-Interface",
        1 => "zusätzliches Monitor-Interface",
        2 => "Interface in den Monitormodus umgeschaltet",
        _ => "",
    }
}

impl MonitorStats {
    /// Vollständige Datensätze aus `buf` verarbeiten; gibt die Zahl verbrauchter Bytes zurück.
    pub fn feed(&mut self, buf: &[u8]) -> usize {
        let mut off = 0;
        while let Some(h) = buf.get(off..off + HDR_LEN) {
            let typ = h[0];
            let caplen = u16::from_le_bytes([h[2], h[3]]) as usize;
            let freq = u32::from_le_bytes(h[4..8].try_into().unwrap());
            let origlen = u32::from_le_bytes(h[8..12].try_into().unwrap());
            let aux = u32::from_le_bytes(h[12..16].try_into().unwrap());
            let ts = u64::from_le_bytes(h[16..24].try_into().unwrap());
            let end = off + HDR_LEN + caplen;
            let Some(data) = buf.get(off + HDR_LEN..end) else {
                break;
            };
            match typ {
                R_FRAME => self.frame(data, freq, origlen as usize, ts),
                R_CHANNEL => {
                    self.close_window(ts);
                    if self.cycle_first == 0 || freq == self.cycle_first {
                        if self.cycle_first != 0 && self.cycle_t0 != 0 {
                            self.cycle_s = (ts - self.cycle_t0) as f64 / 1e9;
                        }
                        self.cycle_first = freq;
                        self.cycle_t0 = ts;
                    }
                    self.freq = freq;
                    self.hops += 1;
                }
                R_MSG => {
                    self.messages
                        .push(String::from_utf8_lossy(data).into_owned());
                    let n = self.messages.len();
                    if n > 8 {
                        self.messages.drain(..n - 8);
                    }
                }
                R_READY => {
                    let name = String::from_utf8_lossy(data).into_owned();
                    self.ready = Some((name, mode_text(origlen).into()));
                    self.win_start = ts;
                }
                R_STATS => self.drops += aux as u64,
                _ => {}
            }
            off = end;
        }
        off
    }

    /// Messfenster des bisherigen Kanals abschliessen (Kanalwechsel oder Zeitablauf)
    fn close_window(&mut self, ts: u64) {
        if self.freq != 0 && self.win_start != 0 && ts > self.win_start {
            let dt = (ts - self.win_start) as f64 / 1e9;
            if dt >= 0.03 {
                let c = self.chan.entry(self.freq).or_default();
                let pct = (self.win_busy as f64 / (dt * 1e6) * 100.0).min(100.0) as f32;
                c.busy_last = pct;
                c.busy = Some(ema(c.busy, pct, 0.35));
                let seen = c.observed > 0.0;
                c.fps = ema(
                    seen.then_some(c.fps),
                    (self.win_frames as f64 / dt) as f32,
                    0.35,
                );
                let r = if self.win_frames > 0 {
                    self.win_retry as f32 / self.win_frames as f32 * 100.0
                } else {
                    0.0
                };
                c.retry = ema(seen.then_some(c.retry), r, 0.35);
                c.observed += dt;
                c.frames_tot += self.win_frames as u64;
                c.last = ts as f64 / 1e9;
            }
        }
        self.win_start = ts;
        self.win_busy = 0.0;
        self.win_frames = 0;
        self.win_retry = 0;
        self.ampdu = None;
    }

    /// Bei festem Kanal das Fenster jede Sekunde abschliessen (`now_ns` = CLOCK_MONOTONIC)
    pub fn tick(&mut self, now_ns: u64) {
        if self.win_start != 0 && now_ns.saturating_sub(self.win_start) > 1_000_000_000 {
            self.close_window(now_ns);
        }
    }

    fn frame(&mut self, b: &[u8], freq: u32, origlen: usize, ts: u64) {
        let Some(rt) = parse_radiotap(b) else {
            self.bad += 1;
            return;
        };
        if rt.bad_fcs() {
            self.bad += 1;
            return;
        }
        // FCS am Ende (Flag 0x10) abschneiden, wenn der Frame vollständig ist
        let b = if rt.flags & 0x10 != 0 && b.len() >= origlen && b.len() >= rt.length + 4 {
            &b[..b.len() - 4]
        } else {
            b
        };
        let o = rt.length;
        if b.len() < o + 10 {
            self.bad += 1;
            return;
        }
        self.frames += 1;
        let flen = origlen.saturating_sub(o);
        let new_ppdu = rt.ampdu.is_none() || rt.ampdu != self.ampdu;
        self.ampdu = rt.ampdu;
        self.win_busy += airtime_us(&rt, flen, new_ppdu);
        self.win_frames += 1;
        let (fc0, fc1) = (b[o], b[o + 1]);
        let (ftype, sub) = ((fc0 >> 2) & 3, (fc0 >> 4) & 15);
        let retry = fc1 & 0x08 != 0;
        if retry {
            self.win_retry += 1;
        }
        let now = ts as f64 / 1e9;
        let sig = rt.signal.filter(|&s| s != 0);
        if b.len() < o + 24 {
            return;
        }
        match ftype {
            0 => self.mgmt(b, o, sub, freq, sig, now, retry),
            2 => {
                let (Some(a1), Some(a2)) = (mac_at(b, o + 4), mac_at(b, o + 10)) else {
                    return;
                };
                let (to_ds, from_ds) = (fc1 & 1 != 0, fc1 & 2 != 0);
                if to_ds && !from_ds {
                    // Client → AP
                    self.link(a2, a1, sig, now, flen, retry, freq, true);
                } else if from_ds && !to_ds {
                    // AP → Client
                    let bss = self.bss_entry(a2, now);
                    bss.frames += 1;
                    bss.retries += retry as u64;
                    self.sig_bss(a2, sig, now);
                    if is_unicast(&a1) {
                        self.link(a1, a2, None, now, flen, false, freq, false);
                    }
                }
            }
            _ => {}
        }
    }

    fn bss_entry(&mut self, m: Mac, now: f64) -> &mut BssStat {
        let b = self.bss.entry(m).or_insert_with(|| BssStat::new(now));
        b.last = now;
        b
    }

    fn sig_bss(&mut self, m: Mac, sig: Option<i8>, now: f64) {
        let Some(s) = sig else { return };
        let Some(b) = self.bss.get_mut(&m) else {
            return;
        };
        let v = ema(b.signal, s as f32, 0.3);
        b.signal = Some(v);
        b.sig_n += 1;
        let t = self.sample_t.entry(m).or_insert(f64::NEG_INFINITY);
        if now - *t >= 0.5 {
            *t = now;
            self.samples.push((now, m, (v * 10.0).round() / 10.0));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn link(
        &mut self,
        sta: Mac,
        bssid: Mac,
        sig: Option<i8>,
        now: f64,
        flen: usize,
        retry: bool,
        freq: u32,
        from_sta: bool,
    ) {
        if !is_unicast(&sta) || sta == bssid {
            return;
        }
        let st = self.sta.entry(sta).or_insert_with(|| StaStat::new(now));
        st.last = now;
        st.bssid = Some(bssid);
        st.freq = freq;
        if from_sta {
            st.frames += 1;
            st.bytes += flen as u64;
            st.retries += retry as u64;
            if let Some(s) = sig {
                st.signal = Some(ema(st.signal, s as f32, 0.3));
            }
        }
        self.bss_entry(bssid, now);
    }

    #[allow(clippy::too_many_arguments)]
    fn mgmt(
        &mut self,
        b: &[u8],
        o: usize,
        sub: u8,
        freq: u32,
        sig: Option<i8>,
        now: f64,
        retry: bool,
    ) {
        let (Some(_a1), Some(a2), Some(a3)) =
            (mac_at(b, o + 4), mac_at(b, o + 10), mac_at(b, o + 16))
        else {
            return;
        };
        match sub {
            8 | 5 => {
                // Beacon / Probe Response
                let new = !self.bss.contains_key(&a3);
                let bss = self.bss_entry(a3, now);
                if sub == 8 {
                    bss.beacons += 1;
                }
                bss.tuned = freq;
                let refresh =
                    bss.ap.is_none() || now - bss.info_t > 5.0 || (sub == 5 && bss.hidden);
                self.beacons += 1;
                self.sig_bss(a3, sig, now);
                if refresh
                    && let Some(body) = b.get(o + 24..)
                    && body.len() >= 12
                {
                    let interval = u16::from_le_bytes([body[8], body[9]]);
                    let cap = u16::from_le_bytes([body[10], body[11]]);
                    let signal = self.bss[&a3].signal.unwrap_or(-100.0);
                    if let Some(mut ap) =
                        AccessPoint::from_scan(a3, freq as f64, signal, cap, body[12..].to_vec())
                    {
                        ap.beacon_interval = Some(interval);
                        let bss = self.bss.get_mut(&a3).unwrap();
                        if !ap.ssid.is_empty() {
                            bss.ssid = ap.ssid.clone();
                        } else if sub == 8 {
                            bss.hidden = true;
                        }
                        bss.ap = Some(ap);
                        bss.info_t = now;
                    }
                }
                self.threats.beacon(b, o, a3, a2, now, new && sub == 8);
                if sub == 5 {
                    // SSID direkt (erstes Element) für die Karma-Erkennung
                    let p = o + 36;
                    if let Some(&[0, l]) = b.get(p..p + 2)
                        && (1..=32).contains(&l)
                        && let Some(s) = b.get(p + 2..p + 2 + l as usize)
                    {
                        self.threats
                            .probe_response(a2, &String::from_utf8_lossy(s), freq, now);
                    }
                }
            }
            4 => {
                // Probe Request
                if !is_unicast(&a2) {
                    return;
                }
                let st = self.sta.entry(a2).or_insert_with(|| StaStat::new(now));
                st.last = now;
                st.freq = freq;
                if let Some(s) = sig {
                    st.signal = Some(ema(st.signal, s as f32, 0.3));
                }
                if let Some(&[0, l]) = b.get(o + 24..o + 26)
                    && (1..=32).contains(&l)
                    && let Some(s) = b.get(o + 26..o + 26 + l as usize)
                    && st.probes.len() < 64
                {
                    st.probes.insert(String::from_utf8_lossy(s).into_owned());
                }
            }
            0 | 2 => self.link(a2, a3, sig, now, 0, retry, freq, true), // (Re)Association Request
            10 | 12 => {
                // Disassoc / Deauth
                if let Some(bss) = self.bss.get_mut(&a3) {
                    bss.deauth += 1;
                }
                self.threats
                    .deauth(b, o, sub, freq, sig, now, &self.bss, &self.sta);
            }
            _ => {}
        }
    }

    fn expire(&mut self, now: f64) {
        self.bss.retain(|_, v| now - v.last <= EXPIRE_S);
        self.sta.retain(|_, v| now - v.last <= EXPIRE_S);
        let bss = &self.bss;
        self.sample_t.retain(|k, _| bss.contains_key(k));
    }

    /// Zustand für die Oberfläche; `now` = CLOCK_MONOTONIC in s
    pub fn snapshot(&mut self, now: f64) -> Snapshot {
        self.expire(now);
        let mut clients: HashMap<Mac, u32> = HashMap::new();
        for st in self.sta.values() {
            if let Some(b) = st.bssid {
                *clients.entry(b).or_default() += 1;
            }
        }
        let events = self.threats.snapshot(now, &self.bss, &self.sta);
        let bss = self
            .bss
            .iter()
            .map(|(k, v)| {
                let mut v = v.clone();
                v.clients = clients.get(k).copied().unwrap_or(0);
                if let Some(ap) = v.ap.as_mut() {
                    if ap.ssid.is_empty() {
                        ap.ssid = v.ssid.clone();
                    }
                    if let Some(s) = v.signal {
                        ap.signal_dbm = s;
                    }
                    ap.last_seen_ms = Some(((now - v.last).max(0.0) * 1000.0) as u32);
                }
                (*k, v)
            })
            .collect();
        let mut chan: Vec<(u32, ChanStat)> =
            self.chan.iter().map(|(k, v)| (*k, v.clone())).collect();
        chan.sort_by_key(|(f, _)| *f);
        Snapshot {
            t: now,
            bss,
            sta: self.sta.iter().map(|(k, v)| (*k, v.clone())).collect(),
            chan,
            freq: self.freq,
            ready: self.ready.clone(),
            messages: self.messages.clone(),
            drops: self.drops,
            frames: self.frames,
            beacons: self.beacons,
            bad: self.bad,
            cycle_s: self.cycle_s,
            samples: std::mem::take(&mut self.samples),
            events,
            threat_last: self.threats.last_hit,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wifi::frames::tests::rt_header;

    pub fn rec(typ: u8, freq: u32, origlen: u32, aux: u32, ts: u64, data: &[u8]) -> Vec<u8> {
        let mut v = vec![typ, 0];
        v.extend((data.len() as u16).to_le_bytes());
        v.extend(freq.to_le_bytes());
        v.extend(origlen.to_le_bytes());
        v.extend(aux.to_le_bytes());
        v.extend(ts.to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    pub fn mgmt(sub: u8, a1: [u8; 6], a2: [u8; 6], a3: [u8; 6], seq: u16, body: &[u8]) -> Vec<u8> {
        let mut f = vec![sub << 4, 0, 0, 0];
        f.extend(a1);
        f.extend(a2);
        f.extend(a3);
        f.extend((seq << 4).to_le_bytes());
        f.extend_from_slice(body);
        f
    }

    pub fn beacon_body(ssid: &str, ch: u8, rsn_pmf: Option<u16>) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        b.extend(100u16.to_le_bytes());
        b.extend(if rsn_pmf.is_some() { 0x0011u16 } else { 0x0001 }.to_le_bytes());
        b.push(0);
        b.push(ssid.len() as u8);
        b.extend(ssid.as_bytes());
        b.extend([3, 1, ch]);
        if let Some(caps) = rsn_pmf {
            let mut rsn = vec![
                1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2,
            ];
            rsn.extend(caps.to_le_bytes());
            b.push(48);
            b.push(rsn.len() as u8);
            b.extend(rsn);
        }
        b
    }

    pub fn frame_rec(freq: u32, ts: u64, sig: i8, f: &[u8]) -> Vec<u8> {
        let mut d = rt_header(sig, 12);
        d.extend_from_slice(f);
        rec(R_FRAME, freq, d.len() as u32, 0, ts, &d)
    }

    pub const AP: [u8; 6] = [0xa4, 0x2b, 0xb0, 1, 2, 3];
    pub const CL: [u8; 6] = [0x3c, 0x22, 0xfb, 9, 9, 9];
    pub const BC: [u8; 6] = [0xff; 6];

    #[test]
    fn beacons_clients_channels() {
        let mut s = MonitorStats::default();
        let mut buf = rec(R_READY, 2437, 1, 0, 1_000_000_000, b"mon0");
        buf.extend(rec(R_CHANNEL, 2437, 0, 250, 1_000_000_000, &[]));
        for k in 0..20u64 {
            let t = 1_000_000_000 + k * 10_000_000;
            buf.extend(frame_rec(
                2437,
                t,
                -50,
                &mgmt(8, BC, AP, AP, k as u16, &beacon_body("Heim", 6, Some(0x80))),
            ));
        }
        // Daten Client → AP
        let mut data = vec![0x08, 0x01, 0, 0];
        data.extend(AP);
        data.extend(CL);
        data.extend(AP);
        data.extend([0, 0]);
        data.extend([0u8; 100]);
        buf.extend(frame_rec(2437, 1_200_000_000, -60, &data));
        // Probe Request des Clients
        let mut pr = vec![0u8, 5];
        pr.extend(b"Hotel");
        buf.extend(frame_rec(
            2437,
            1_210_000_000,
            -61,
            &mgmt(4, BC, CL, BC, 1, &pr),
        ));
        buf.extend(rec(R_CHANNEL, 2462, 0, 250, 1_250_000_000, &[]));
        // unvollständiger Datensatz am Ende bleibt liegen
        let tail = rec(R_MSG, 0, 0, 0, 0, b"hallo");
        buf.extend(&tail[..10]);
        let used = s.feed(&buf);
        assert_eq!(used, buf.len() - 10);

        let snap = s.snapshot(2.0);
        let b = snap.bss(&Mac(AP)).unwrap();
        assert_eq!(b.ssid, "Heim");
        assert_eq!(b.beacons, 20);
        assert_eq!(b.clients, 1);
        let ap = b.ap.as_ref().unwrap();
        assert_eq!(ap.channel(), 6);
        assert_eq!(ap.security, "WPA2-Personal");
        assert_eq!(ap.beacon_interval, Some(100));
        assert!((b.signal.unwrap() + 50.0).abs() < 0.01);
        let (_, cl) = snap.sta.iter().find(|(m, _)| *m == Mac(CL)).unwrap();
        assert_eq!(cl.bssid, Some(Mac(AP)));
        assert!(cl.probes.contains("Hotel"));
        assert_eq!(cl.bytes, 100 + 24);
        let (f, ch) = &snap.chan[0];
        assert_eq!(*f, 2437);
        assert!(ch.busy.unwrap() > 0.0 && ch.fps > 50.0, "{ch:?}");
        assert_eq!(snap.ready.as_ref().unwrap().0, "mon0");
        assert!(!snap.samples.is_empty());
        assert_eq!(snap.freq, 2462);
    }

    #[test]
    fn junk_frames_are_safe() {
        let mut s = MonitorStats::default();
        for n in 0..120usize {
            let junk: Vec<u8> = (0..n).map(|k| ((k * 31 + n * 7) % 256) as u8).collect();
            let mut d = rt_header(-40, 2);
            d.extend(&junk);
            s.feed(&rec(R_FRAME, 5180, d.len() as u32, 0, 5 + n as u64, &d));
            s.feed(&rec(R_FRAME, 5180, 9999, 0, 5, &junk));
        }
        let _ = s.snapshot(1.0);
    }
}
