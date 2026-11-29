//! Erkennung verdächtiger Frames im Monitormodus (rein passiv).
//!
//! Erkannt werden:
//!   - Deauth/Disassoc: Flut, an alle Clients, und Hinweise auf Fälschung
//!       * ungeschützt, obwohl das Netz PMF (802.11w) verlangt → sicher gefälscht
//!       * Pegel passt nicht zum angeblichen Absender
//!       * Sequenznummer passt nicht zu den Beacons des APs
//!       * Sequenznummer bleibt gleich (typisch für Deauther-Werkzeuge)
//!   - Beacon-Flut (sehr viele neue Netze in kurzer Zeit)
//!   - Evil Twin (gleiche SSID wie ein verschlüsseltes Netz, aber offen/WEP)
//!   - Karma-AP (ein Sender antwortet auf viele verschiedene gesuchte SSIDs)
//!
//! Die Absenderadresse eines gefälschten Frames ist die des Opfers; „möglicher Sender“ ist nur ein
//! Verdacht (Geräte, die zur selben Zeit mit ähnlichem Pegel gehört wurden).

use std::collections::{BTreeSet, HashMap, VecDeque};

use super::ap::Mac;
use super::frames::{is_unicast, mac_at};
use super::ies::iter_ies;
use super::monitor::{BssStat, StaStat};

const WINDOW_S: f64 = 10.0;
const FLOOD_N: usize = 10;
const SIG_DELTA: f32 = 10.0;
const SUSPECT_DB: f32 = 4.0;
const BEACON_FLOOD_N: usize = 40;
const KARMA_N: usize = 4;
const KEEP_S: f64 = 3600.0;
const MAX_INCIDENTS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Kind {
    Deauth,
    Disassoc,
    BeaconFlood,
    EvilTwin,
    Karma,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Deauth => "Deauth",
            Kind::Disassoc => "Disassoc",
            Kind::BeaconFlood => "Beacon-Flut",
            Kind::EvilTwin => "Evil Twin?",
            Kind::Karma => "Karma-AP?",
        }
    }
}

pub fn reason_text(code: u16) -> String {
    let t = match code {
        1 => "unbestimmt",
        2 => "Anmeldung ungültig",
        3 | 8 => "verlässt das Netz",
        4 => "Inaktivität",
        5 => "AP überlastet",
        6 => "nicht authentifiziert (Klasse 2)",
        7 => "nicht verbunden (Klasse 3)",
        9 => "nicht authentifiziert",
        14 => "MIC-Fehler",
        15 => "4-Wege-Handshake abgelaufen",
        16 => "Gruppenschlüssel abgelaufen",
        23 => "802.1X fehlgeschlagen",
        34 => "zu viele Verluste",
        _ => return code.to_string(),
    };
    format!("{code} {t}")
}

/// Ziel eines Ereignisses: Client/Netz (MAC) oder gesuchte SSID (Karma)
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Target {
    Mac(Mac),
    Ssid(String),
}

#[derive(Clone, Debug)]
struct Inc {
    kind: Kind,
    bssid: Mac,
    src: Mac,
    targets: BTreeSet<Target>,
    n_targets: usize,
    count: u64,
    first: f64,
    last: f64,
    freq: u32,
    reasons: BTreeSet<u16>,
    sig_sum: f64,
    sig_n: u32,
    sig_last: Option<f32>,
    reference: Option<f32>,
    sig_checked: u32,
    sig_bad: u32,
    seq_checked: u32,
    seq_bad: u32,
    seqs: BTreeSet<u16>,
    pmf_bad: u32,
    protected: u64,
    times: VecDeque<f64>,
    peak: usize,
    note: String,
}

impl Inc {
    fn new(kind: Kind, bssid: Mac, src: Mac, now: f64, freq: u32) -> Self {
        Self {
            kind,
            bssid,
            src,
            targets: BTreeSet::new(),
            n_targets: 0,
            count: 0,
            first: now,
            last: now,
            freq,
            reasons: BTreeSet::new(),
            sig_sum: 0.0,
            sig_n: 0,
            sig_last: None,
            reference: None,
            sig_checked: 0,
            sig_bad: 0,
            seq_checked: 0,
            seq_bad: 0,
            seqs: BTreeSet::new(),
            pmf_bad: 0,
            protected: 0,
            times: VecDeque::new(),
            peak: 0,
            note: String::new(),
        }
    }

    fn hit(&mut self, now: f64) {
        self.count += 1;
        self.last = now;
        self.times.push_back(now);
        while self.times.front().is_some_and(|&t| now - t > WINDOW_S) {
            self.times.pop_front();
        }
        self.peak = self.peak.max(self.times.len());
    }
}

/// Ereignis für die Anzeige
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ThreatEvent {
    pub kind: Kind,
    pub bssid: Mac,
    /// angeblicher Absender
    pub src: Mac,
    pub targets: Vec<Target>,
    pub n_targets: usize,
    pub count: u64,
    pub first: f64,
    pub last: f64,
    pub freq: u32,
    pub reasons: Vec<String>,
    /// mittlerer Pegel der Frames
    pub signal: Option<f32>,
    pub sig_last: Option<f32>,
    /// Pegel des angeblichen Absenders
    pub reference: Option<f32>,
    pub peak: usize,
    pub verdict: String,
    /// 0 = normal, 1 = auffällig, 2 = Angriff
    pub severity: u8,
    pub hints: Vec<String>,
    /// mögliche Sender: (MAC, Pegel)
    pub suspects: Vec<(Mac, f32)>,
}

type Key = (Kind, Mac, Mac);

#[derive(Default)]
pub struct ThreatDetector {
    inc: HashMap<Key, Inc>,
    /// BSSID → (Sequenznummer, Zeit) aus Beacons
    ap_seq: HashMap<Mac, (u16, f64)>,
    /// Sender → SSIDs in Probe Responses
    pr_ssids: HashMap<Mac, BTreeSet<String>>,
    new_bss: VecDeque<f64>,
    /// (Pegel, Zeit, Frequenz, BSSID) für die Ortung
    pub last_hit: Option<(f32, f64, u32, Mac)>,
}

fn seq_of(b: &[u8], o: usize) -> u16 {
    b.get(o + 22..o + 24)
        .map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) >> 4)
}

impl ThreatDetector {
    fn get(&mut self, kind: Kind, bssid: Mac, src: Mac, now: f64, freq: u32) -> &mut Inc {
        let key = (kind, bssid, src);
        let stale = self.inc.get(&key).is_none_or(|i| now - i.last > 300.0);
        if stale {
            if !self.inc.contains_key(&key)
                && self.inc.len() >= MAX_INCIDENTS
                && let Some(oldest) = self
                    .inc
                    .iter()
                    .min_by(|a, b| a.1.last.total_cmp(&b.1.last))
                    .map(|(k, _)| *k)
            {
                self.inc.remove(&oldest);
            }
            self.inc.insert(key, Inc::new(kind, bssid, src, now, freq));
        }
        self.inc.get_mut(&key).unwrap()
    }

    pub fn beacon(&mut self, b: &[u8], o: usize, bssid: Mac, src: Mac, now: f64, new: bool) {
        if src == bssid {
            self.ap_seq.insert(bssid, (seq_of(b, o), now));
        }
        if new {
            self.new_bss.push_back(now);
            while self.new_bss.front().is_some_and(|&t| now - t > WINDOW_S) {
                self.new_bss.pop_front();
            }
            let n = self.new_bss.len();
            if n >= BEACON_FLOOD_N {
                let inc = self.get(Kind::BeaconFlood, Mac::default(), Mac::default(), now, 0);
                inc.hit(now);
                inc.peak = inc.peak.max(n);
                inc.note = format!("{n} neue Netze in {WINDOW_S:.0} s");
            }
        }
    }

    pub fn probe_response(&mut self, src: Mac, ssid: &str, freq: u32, now: f64) {
        if ssid.is_empty() {
            return;
        }
        if !self.pr_ssids.contains_key(&src) && self.pr_ssids.len() > 4000 {
            self.pr_ssids.clear();
        }
        let s = self.pr_ssids.entry(src).or_default();
        if s.contains(ssid) || s.len() > 64 {
            return;
        }
        s.insert(ssid.to_string());
        if s.len() >= KARMA_N {
            let n = s.len();
            let targets: BTreeSet<Target> = s.iter().take(8).cloned().map(Target::Ssid).collect();
            let inc = self.get(Kind::Karma, src, src, now, freq);
            inc.hit(now);
            inc.targets = targets;
            inc.n_targets = n;
            inc.note = format!("antwortet auf {n} verschiedene SSIDs");
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn deauth(
        &mut self,
        b: &[u8],
        o: usize,
        sub: u8,
        freq: u32,
        sig: Option<i8>,
        now: f64,
        bss: &HashMap<Mac, BssStat>,
        sta: &HashMap<Mac, StaStat>,
    ) {
        let (Some(dst), Some(src), Some(bssid)) =
            (mac_at(b, o + 4), mac_at(b, o + 10), mac_at(b, o + 16))
        else {
            return;
        };
        let fc1 = b[o + 1];
        let seq = seq_of(b, o);
        let protected = fc1 & 0x40 != 0;
        let mut reason = None;
        let mut mme = false;
        if !protected && let Some(r) = b.get(o + 24..o + 26) {
            reason = Some(u16::from_le_bytes([r[0], r[1]]));
            mme = iter_ies(b.get(o + 26..).unwrap_or(&[])).any(|(id, _)| id == 76);
        }
        let kind = if sub == 12 {
            Kind::Deauth
        } else {
            Kind::Disassoc
        };
        let ap_seq = self.ap_seq.get(&bssid).copied();
        let inc = self.get(kind, bssid, src, now, freq);
        inc.hit(now);
        inc.freq = freq;
        if inc.targets.len() < 256 {
            inc.targets.insert(Target::Mac(dst));
        }
        if let Some(r) = reason {
            inc.reasons.insert(r);
        }
        if inc.seqs.len() < 64 {
            inc.seqs.insert(seq);
        }
        if protected {
            inc.protected += 1;
        }
        let b_stat = bss.get(&bssid);
        // Pegel des angeblichen Absenders
        let reference = if src == bssid {
            b_stat.and_then(|x| x.signal)
        } else {
            sta.get(&src).and_then(|x| x.signal)
        };
        let mut hit = None;
        if let Some(s) = sig {
            let s = s as f32;
            inc.sig_sum += s as f64;
            inc.sig_n += 1;
            inc.sig_last = Some(s);
            hit = Some((s, now, freq, bssid));
            if let Some(r) = reference {
                inc.reference = Some(r);
                inc.sig_checked += 1;
                if (s - r).abs() >= SIG_DELTA {
                    inc.sig_bad += 1;
                }
            }
        }
        // Sequenznummer im Vergleich zu den Beacons des APs
        if src == bssid
            && let Some((last, t)) = ap_seq
            && now - t <= 5.0
        {
            inc.seq_checked += 1;
            if seq.wrapping_sub(last) & 0xfff > 1024 {
                inc.seq_bad += 1;
            }
        }
        // PMF verlangt: Unicast muss verschlüsselt sein, Broadcast ein MME (BIP) tragen
        if b_stat.is_some_and(|x| x.pmf_required()) && !protected && (is_unicast(&dst) || !mme) {
            inc.pmf_bad += 1;
        }
        if hit.is_some() {
            self.last_hit = hit;
        }
    }

    fn evil_twins(&mut self, now: f64, bss: &HashMap<Mac, BssStat>) {
        let mut by_ssid: HashMap<&str, Vec<(&Mac, &BssStat)>> = HashMap::new();
        for (k, v) in bss {
            if !v.ssid.is_empty() && v.ap.is_some() && now - v.last < 120.0 {
                by_ssid.entry(v.ssid.as_str()).or_default().push((k, v));
            }
        }
        let open = |v: &BssStat| {
            v.ap.as_ref()
                .is_some_and(|a| a.security == "Offen" || a.security == "WEP")
        };
        for (ssid, list) in by_ssid {
            if list.len() < 2 {
                continue;
            }
            let strong: Vec<Mac> = list
                .iter()
                .filter(|(_, v)| !open(v))
                .map(|(k, _)| **k)
                .collect();
            if strong.is_empty() {
                continue;
            }
            for (k, v) in &list {
                if !open(v) {
                    continue;
                }
                let ap = v.ap.as_ref().unwrap();
                let sec = ap.security.clone();
                let freq = ap.freq as u32;
                let inc = self.get(Kind::EvilTwin, **k, **k, now, freq);
                inc.last = v.last;
                inc.count = v.beacons;
                if let Some(s) = v.signal {
                    inc.sig_last = Some(s);
                    inc.sig_sum = s as f64;
                    inc.sig_n = 1;
                }
                inc.targets = strong.iter().take(8).map(|m| Target::Mac(*m)).collect();
                inc.n_targets = strong.len();
                inc.note = format!("„{ssid}“ ist sonst verschlüsselt, dieser AP sendet {sec}");
            }
        }
    }

    fn suspects(
        inc: &Inc,
        bss: &HashMap<Mac, BssStat>,
        sta: &HashMap<Mac, StaStat>,
    ) -> Vec<(Mac, f32)> {
        if inc.sig_n == 0 {
            return Vec::new();
        }
        let avg = (inc.sig_sum / inc.sig_n as f64) as f32;
        let skip =
            |m: &Mac| *m == inc.src || *m == inc.bssid || inc.targets.contains(&Target::Mac(*m));
        let mut out: Vec<(f32, Mac, f32)> = Vec::new();
        let cands = sta
            .iter()
            .map(|(k, v)| (k, v.signal, v.last))
            .chain(bss.iter().map(|(k, v)| (k, v.signal, v.last)));
        for (k, s, last) in cands {
            let Some(s) = s else { continue };
            if skip(k) || (last - inc.last).abs() > 15.0 {
                continue;
            }
            let d = (s - avg).abs();
            if d <= SUSPECT_DB {
                out.push((d, *k, s.round()));
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        out.into_iter().take(3).map(|(_, k, s)| (k, s)).collect()
    }

    pub fn snapshot(
        &mut self,
        now: f64,
        bss: &HashMap<Mac, BssStat>,
        sta: &HashMap<Mac, StaStat>,
    ) -> Vec<ThreatEvent> {
        self.evil_twins(now, bss);
        self.inc.retain(|_, v| now - v.last <= KEEP_S);
        self.ap_seq.retain(|k, _| bss.contains_key(k));
        let mut out = Vec::with_capacity(self.inc.len());
        for inc in self.inc.values() {
            let mut hints: Vec<String> = Vec::new();
            let (mut forged, mut likely) = (false, false);
            let deauth = matches!(inc.kind, Kind::Deauth | Kind::Disassoc);
            let flood = deauth && inc.peak >= FLOOD_N;
            let (verdict, severity);
            if deauth {
                if inc.pmf_bad > 0 {
                    forged = true;
                    hints.push(
                        "ungeschützt, obwohl das Netz PMF verlangt – sicher gefälscht".into(),
                    );
                }
                if inc.sig_checked > 0 && inc.sig_bad * 2 >= inc.sig_checked {
                    likely = true;
                    hints.push(format!(
                        "Pegel {:.0} dBm, angeblicher Absender {:.0} dBm",
                        inc.sig_sum / inc.sig_n.max(1) as f64,
                        inc.reference.unwrap_or(f32::NAN)
                    ));
                }
                if inc.seq_checked > 0 && inc.seq_bad * 2 >= inc.seq_checked {
                    // allein nicht beweiskräftig: manche APs zählen Beacons getrennt
                    likely = likely || inc.count >= 3;
                    hints.push("Sequenznummern passen nicht zu den Beacons des APs".into());
                }
                if inc.count >= 5 && inc.seqs.len() <= 2 {
                    likely = true;
                    hints.push("Sequenznummer bleibt gleich (typisch für Deauther)".into());
                }
                let broadcast = inc
                    .targets
                    .iter()
                    .any(|t| matches!(t, Target::Mac(m) if !is_unicast(m)));
                if broadcast {
                    hints.push("an alle Clients".into());
                }
                if inc.protected > 0 && inc.protected == inc.count {
                    hints.push("geschützt (PMF) – vom echten Absender".into());
                }
                if flood {
                    hints.push(format!("bis {} in {WINDOW_S:.0} s", inc.peak));
                }
                (verdict, severity) = if forged {
                    (
                        if flood {
                            "Angriff – gefälscht"
                        } else {
                            "gefälscht"
                        },
                        2,
                    )
                } else if flood {
                    (
                        if likely {
                            "Angriff – wahrscheinlich gefälscht"
                        } else {
                            "Flut"
                        },
                        2,
                    )
                } else if likely {
                    ("wahrscheinlich gefälscht", 1)
                } else if broadcast {
                    ("auffällig", 1)
                } else {
                    ("vermutlich normal", 0)
                };
            } else {
                (verdict, severity) =
                    ("verdächtig", if inc.kind == Kind::EvilTwin { 1 } else { 2 });
                hints.push(inc.note.clone());
            }
            let suspects = if (likely || forged) && now - inc.last < 120.0 {
                Self::suspects(inc, bss, sta)
            } else {
                Vec::new()
            };
            out.push(ThreatEvent {
                kind: inc.kind,
                bssid: inc.bssid,
                src: inc.src,
                targets: inc.targets.iter().take(8).cloned().collect(),
                n_targets: inc.n_targets.max(inc.targets.len()),
                count: inc.count,
                first: inc.first,
                last: inc.last,
                freq: inc.freq,
                reasons: inc.reasons.iter().map(|&r| reason_text(r)).collect(),
                signal: (inc.sig_n > 0).then(|| (inc.sig_sum / inc.sig_n as f64) as f32),
                sig_last: inc.sig_last,
                reference: inc.reference,
                peak: inc.peak,
                verdict: verdict.into(),
                severity,
                hints,
                suspects,
            });
        }
        out.sort_by(|a, b| b.last.total_cmp(&a.last));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wifi::monitor::MonitorStats;
    use crate::wifi::monitor::tests::{AP, BC, CL, beacon_body, frame_rec, mgmt};

    fn deauth_frame(dst: [u8; 6], src: [u8; 6], bssid: [u8; 6], seq: u16) -> Vec<u8> {
        mgmt(12, dst, src, bssid, seq, &7u16.to_le_bytes())
    }

    #[test]
    fn forged_deauth_flood_with_pmf() {
        let mut s = MonitorStats::default();
        let mut buf = Vec::new();
        // AP mit PMF verlangt (RSN-Fähigkeiten 0x00c0), Pegel -40
        for k in 0..5u64 {
            buf.extend(frame_rec(
                5180,
                1_000_000_000 + k * 100_000_000,
                -40,
                &mgmt(
                    8,
                    BC,
                    AP,
                    AP,
                    100 + k as u16,
                    &beacon_body("Heim", 36, Some(0x00c0)),
                ),
            ));
        }
        // 15 Deauths an alle, gleiche Sequenznummer, Pegel -75
        for k in 0..15u64 {
            buf.extend(frame_rec(
                5180,
                2_000_000_000 + k * 50_000_000,
                -75,
                &deauth_frame(BC, AP, AP, 7),
            ));
        }
        s.feed(&buf);
        let snap = s.snapshot(3.0);
        let e = snap.events.iter().find(|e| e.kind == Kind::Deauth).unwrap();
        assert_eq!(e.count, 15);
        assert_eq!(e.severity, 2);
        assert_eq!(e.verdict, "Angriff – gefälscht");
        assert!(e.hints.iter().any(|h| h.contains("PMF verlangt")));
        assert!(
            e.hints
                .iter()
                .any(|h| h.contains("Sequenznummer bleibt gleich"))
        );
        assert!(e.hints.iter().any(|h| h == "an alle Clients"));
        assert!(e.hints.iter().any(|h| h.starts_with("Pegel -75 dBm")));
        assert_eq!(e.reasons, vec!["7 nicht verbunden (Klasse 3)".to_string()]);
        assert_eq!(snap.threat_last.unwrap().0, -75.0);
        assert_eq!(snap.bss(&Mac(AP)).unwrap().deauth, 15);
    }

    #[test]
    fn single_normal_deauth() {
        let mut s = MonitorStats::default();
        let buf = frame_rec(2412, 1_000_000_000, -50, &deauth_frame(CL, AP, AP, 3));
        s.feed(&buf);
        let e = &s.snapshot(2.0).events[0];
        assert_eq!((e.severity, e.verdict.as_str()), (0, "vermutlich normal"));
    }

    #[test]
    fn evil_twin_and_karma() {
        let mut s = MonitorStats::default();
        let twin = [0x02, 0, 0, 0, 0, 1];
        let mut buf = frame_rec(
            2412,
            1_000_000_000,
            -50,
            &mgmt(8, BC, AP, AP, 1, &beacon_body("Firma", 1, Some(0))),
        );
        buf.extend(frame_rec(
            2412,
            1_100_000_000,
            -45,
            &mgmt(8, BC, twin, twin, 1, &beacon_body("Firma", 1, None)),
        ));
        // Karma: Probe Responses mit 5 verschiedenen SSIDs vom selben Sender
        for (k, ssid) in ["a", "bb", "ccc", "dddd", "eeeee"].iter().enumerate() {
            let body = beacon_body(ssid, 6, None);
            buf.extend(frame_rec(
                2437,
                1_200_000_000 + k as u64,
                -60,
                &mgmt(5, CL, twin, twin, 2, &body),
            ));
        }
        s.feed(&buf);
        let ev = s.snapshot(2.0).events;
        let et = ev.iter().find(|e| e.kind == Kind::EvilTwin).unwrap();
        assert_eq!(et.bssid, Mac(twin));
        assert_eq!(et.targets, vec![Target::Mac(Mac(AP))]);
        let k = ev.iter().find(|e| e.kind == Kind::Karma).unwrap();
        assert_eq!(k.n_targets, 5);
        assert_eq!(k.severity, 2);
    }

    #[test]
    fn beacon_flood() {
        let mut s = MonitorStats::default();
        let mut buf = Vec::new();
        for k in 0..45u8 {
            let m = [0x02, 0, 0, 0, 1, k];
            buf.extend(frame_rec(
                2412,
                1_000_000_000 + k as u64 * 10_000_000,
                -70,
                &mgmt(8, BC, m, m, 1, &beacon_body("x", 1, None)),
            ));
        }
        s.feed(&buf);
        let ev = s.snapshot(2.0).events;
        let f = ev.iter().find(|e| e.kind == Kind::BeaconFlood).unwrap();
        assert!(f.peak >= 40);
    }
}
