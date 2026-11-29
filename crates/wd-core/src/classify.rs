//! Automatische Einordnung von Bursts im Wasserfall (nur WLAN-Bänder), Port der Python-Version.
//!
//! Keine Dekodierung: Jede Wasserfallzeile wird gegen einen gleitenden Rauschboden geprüft,
//! zusammenhängende Bereiche über der Schwelle werden über aufeinanderfolgende Zeilen zu *Bursts*
//! verfolgt. Ein Burst wird anhand von Frequenzraster (BLE-Advertising, 802.15.4, WLAN-Kanäle,
//! FPV, ITS-G5), Breite, Dauer und Wiederholung im Zeitfenster einer Klasse zugeordnet. Ein
//! Sweep-SDR sieht kurze Bursts nur, wenn es gerade auf deren Frequenz steht – die Auswertung ist
//! daher statistisch.

use std::collections::{HashMap, VecDeque};

use crate::wifi::AccessPoint;
use crate::{Band, Grid};

// ---------------------------------------------------------------- Klassen

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Class {
    Wlan,
    BleAdv,
    Zigbee,
    Bt,
    Microwave,
    Fpv,
    ItsG5,
    Radar,
    Carrier,
    Narrow,
    Wide,
}

impl Class {
    /// Reihenfolge der Anzeige
    pub const ALL: [Class; 11] = [
        Class::Wlan,
        Class::BleAdv,
        Class::Zigbee,
        Class::Bt,
        Class::Microwave,
        Class::Fpv,
        Class::ItsG5,
        Class::Radar,
        Class::Carrier,
        Class::Narrow,
        Class::Wide,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Class::Wlan => "WLAN",
            Class::BleAdv => "BLE Advertising",
            Class::Zigbee => "Zigbee / Thread",
            Class::Bt => "Bluetooth (Frequenzsprung)",
            Class::Microwave => "Mikrowellenherd",
            Class::Fpv => "FPV-Video (analog)",
            Class::ItsG5 => "ITS-G5 / Car2X",
            Class::Radar => "Radar-Pulse",
            Class::Carrier => "Dauerträger / Störlinie",
            Class::Narrow => "schmalbandig, unbekannt",
            Class::Wide => "breitbandig, unbekannt",
        }
    }

    pub fn color(self) -> [u8; 3] {
        match self {
            Class::Wlan => [140, 140, 170],
            Class::BleAdv => [0, 200, 255],
            Class::Zigbee => [120, 230, 90],
            Class::Bt => [80, 170, 255],
            Class::Microwave => [255, 140, 60],
            Class::Fpv => [230, 110, 255],
            Class::ItsG5 => [255, 200, 60],
            Class::Radar => [255, 90, 90],
            Class::Carrier => [220, 190, 0],
            Class::Narrow => [160, 160, 160],
            Class::Wide => [130, 130, 130],
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Class::Wlan => {
                "Flaches OFDM-Spektrum im Kanal eines bekannten APs bzw. auf dem WLAN-Raster \
                 (20/40/80/160 MHz). Sweep-SDRs erfassen kurze Frames oft nur teilweise \
                 (HackRF: 5-MHz-Streifen) – solche Teilstücke werden ebenfalls zugeordnet."
            }
            Class::BleAdv => "Schmale Bursts gehäuft auf 2402/2426/2480 MHz (BLE-Kanäle 37/38/39)",
            Class::Zigbee => {
                "Schmale Bursts gehäuft auf einem 802.15.4-Kanal (2405 + 5·n MHz), ohne \
                 Frequenzsprung"
            }
            Class::Bt => {
                "Viele schmale Bursts (1–2 MHz) auf wechselnden, jeweils selten belegten \
                 Frequenzen: Bluetooth Classic oder BLE-Verbindungen. Gezählt wird nur ausserhalb \
                 aktiver WLAN-Kanäle (dort wären schmale Stücke mehrdeutig)."
            }
            Class::Microwave => {
                "Breite, unregelmässig geformte Signale um 2440–2480 MHz, die nicht auf ein \
                 WLAN-Kanalraster passen und sich wiederholen"
            }
            Class::Fpv => "Andauerndes 8–30 MHz breites Signal auf einer 5,8-GHz-FPV-Frequenz",
            Class::ItsG5 => "≈ 10 MHz breite Bursts auf einem ITS-G5-Kanal (5860–5920 MHz)",
            Class::Radar => {
                "Sehr kurze, schmale Pulse, wiederholt auf derselben Frequenz im DFS-Bereich"
            }
            Class::Carrier => {
                "Schmale Linie, die ununterbrochen anliegt. Meist eine Störlinie des SDR selbst \
                 (HackRF: oft auf runden Frequenzen), seltener ein echter Dauersender \
                 (Funkkamera, defektes Netzteil). Test: bleibt die Linie ohne Antenne bestehen, \
                 stammt sie aus dem SDR."
            }
            Class::Narrow => {
                "Schmaler Burst ohne eindeutiges Muster, oder immer wieder auf derselben \
                 Frequenz (kein Frequenzsprung, kein bekanntes Raster)"
            }
            Class::Wide => "Breiter Burst, der auf kein bekanntes Raster passt",
        }
    }
}

// ---------------------------------------------------------------- Raster

const BT_LO: i64 = 2402;
const BT_HI: i64 = 2480;
/// MHz: bis hierher „schmal“ (BT/BLE/802.15.4); breiter + flach = OFDM
pub const NARROW: f64 = 3.5;
/// BLE-Advertising: (Frequenz, Kanal)
const ADV: [(f64, u32); 3] = [(2402.0, 37), (2426.0, 38), (2480.0, 39)];

fn zigbee_freq(ch: u32) -> f64 {
    2405.0 + 5.0 * (ch as f64 - 11.0)
}

/// 5,8-GHz-FPV-Frequenzen (Bänder A, B, E, F, R)
const FPV_BANDS: [(char, [f64; 8]); 5] = [
    (
        'A',
        [5865., 5845., 5825., 5805., 5785., 5765., 5745., 5725.],
    ),
    (
        'B',
        [5733., 5752., 5771., 5790., 5809., 5828., 5847., 5866.],
    ),
    (
        'E',
        [5705., 5685., 5665., 5645., 5885., 5905., 5925., 5945.],
    ),
    (
        'F',
        [5740., 5760., 5780., 5800., 5820., 5840., 5860., 5880.],
    ),
    (
        'R',
        [5658., 5695., 5732., 5769., 5806., 5843., 5880., 5917.],
    ),
];

pub fn fpv_channel(freq: f64) -> Option<String> {
    let mut best: Option<(f64, String)> = None;
    for (band, freqs) in FPV_BANDS {
        for (i, f) in freqs.iter().enumerate() {
            let d = (freq - f).abs();
            if d <= 4.0 && best.as_ref().is_none_or(|b| d < b.0) {
                best = Some((d, format!("{band}{}", i + 1)));
            }
        }
    }
    best.map(|b| b.1)
}

pub fn its_channel(freq: f64) -> Option<u32> {
    (0..7)
        .find(|&k| (freq - (5860.0 + 10.0 * k as f64)).abs() <= 2.0)
        .map(|k| 172 + 2 * k)
}

/// Mittenfrequenzen der Standardkanäle je Breite
fn wlan_centers(band: Band) -> Vec<(u32, Vec<f64>)> {
    match band {
        Band::B2g4 => vec![
            (
                20,
                (1..14)
                    .map(|c| 2407.0 + 5.0 * c as f64)
                    .chain([2484.0])
                    .collect(),
            ),
            (40, (3..12).map(|c| 2407.0 + 5.0 * c as f64).collect()),
        ],
        Band::B5g => {
            let f = |chs: &[u32]| chs.iter().map(|&c| 5000.0 + 5.0 * c as f64).collect();
            let c20: Vec<u32> = (36..65)
                .step_by(4)
                .chain((100..145).step_by(4))
                .chain((149..178).step_by(4))
                .collect();
            vec![
                (20, f(&c20)),
                (
                    40,
                    f(&[
                        38, 46, 54, 62, 102, 110, 118, 126, 134, 142, 151, 159, 167, 175,
                    ]),
                ),
                (80, f(&[42, 58, 106, 122, 138, 155, 171])),
                (160, f(&[50, 114, 163])),
            ]
        }
        Band::B6g => [20u32, 40, 80, 160]
            .iter()
            .map(|&w| {
                let first = 1 + 2 * (w / 20 - 1);
                let step = 4 * (w / 20);
                (
                    w,
                    (first..234)
                        .step_by(step as usize)
                        .map(|c| 5950.0 + 5.0 * c as f64)
                        .collect(),
                )
            })
            .collect(),
    }
}

/// Kanalbreite (20/40/80/160), wenn Mitte und Breite auf ein WLAN-Raster passen
pub fn wlan_match(band: Band, center: f64, width: f64) -> Option<u32> {
    for (w, centers) in wlan_centers(band) {
        let wf = w as f64;
        if !(0.6 * wf..=1.35 * wf).contains(&width) {
            continue;
        }
        let tol = (0.08 * wf).max(3.0);
        if centers.iter().any(|c| (center - c).abs() <= tol) {
            return Some(w);
        }
    }
    None
}

// ---------------------------------------------------------------- Datenstrukturen

#[derive(Clone, Debug)]
pub struct Burst {
    /// MHz
    pub center: f64,
    /// MHz (Kern: bis 10 dB unter der Spitze)
    pub width: f64,
    pub lo: f64,
    pub hi: f64,
    /// dB (Rohwert ohne Offset)
    pub peak: f32,
    pub t0: f64,
    pub t1: f64,
    pub rows: u32,
    /// s (Auflösung = Zeilenabstand)
    pub duration: f64,
    /// Anteil des Kerns ≤ 6 dB unter der Spitze
    pub flat: f32,
    /// neben einem WLAN-Stück im selben Kanal (SSID bzw. "")
    wlan_ctx: Option<String>,
    /// in `narrow` gezählt
    counted: bool,
    pub cls: Class,
    /// z.B. "38", "Z15", "R3", SSID
    pub detail: String,
}

impl Burst {
    pub fn label(&self) -> String {
        format!("{} {}", self.cls.name(), self.detail)
            .trim()
            .to_string()
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub cls: Class,
    pub count: usize,
    /// pro Sekunde
    pub rate: f64,
    /// Kanäle/Frequenzen
    pub place: String,
    /// dB (Rohwert ohne Offset)
    pub level: f32,
    pub last_seen: f64,
    /// andauerndes Signal gerade aktiv
    pub active: bool,
}

#[derive(Clone, Debug)]
struct Track {
    lo: f64,
    hi: f64,
    center: f64,
    width: f64,
    peak: f32,
    t0: f64,
    t1: f64,
    row_last: u64,
    rows: u32,
    centers: Vec<f64>,
    flat: f32,
    wlan_ctx: Option<String>,
}

/// Ein Stück einer Zeile über der Schwelle
#[derive(Clone, Debug)]
struct Seg {
    lo: f64,
    hi: f64,
    center: f64,
    width: f64,
    peak: f32,
    flat: f32,
    ctx: Option<String>,
}

// ---------------------------------------------------------------- Hilfsfunktionen

/// Gleitender Mittelwert über `k` (ungerade) Punkte, Rand mit dem Randwert aufgefüllt
fn moving_avg(x: &[f32], k: usize) -> Vec<f32> {
    let n = x.len();
    let h = k / 2;
    let at = |i: isize| x[i.clamp(0, n as isize - 1) as usize] as f64;
    let mut out = Vec::with_capacity(n);
    let mut sum: f64 = (-(h as isize)..=h as isize).map(at).sum();
    for i in 0..n as isize {
        out.push((sum / k as f64) as f32);
        sum += at(i + h as isize + 1) - at(i - h as isize);
    }
    out
}

/// Bereiche `[start, end)`, in denen `m` wahr ist
fn runs(m: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &v) in m.iter().enumerate() {
        match (v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, m.len()));
    }
    out
}

/// Bereiche verbinden, deren Lücke `join(lücke)` erfüllt
fn join_runs(r: Vec<(usize, usize)>, join: impl Fn(usize) -> bool) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(r.len());
    for (s, e) in r {
        match out.last_mut() {
            Some(last) if join(s - last.1) => last.1 = e,
            _ => out.push((s, e)),
        }
    }
    out
}

/// Median wie numpy (Mittel der beiden mittleren Werte); NaN werden ignoriert
fn nanmedian(v: &[f32]) -> f32 {
    let mut x: Vec<f32> = v.iter().copied().filter(|x| !x.is_nan()).collect();
    median_in_place(&mut x)
}

fn median_in_place(x: &mut [f32]) -> f32 {
    let n = x.len();
    if n == 0 {
        return f32::NAN;
    }
    let (_, m, _) = x.select_nth_unstable_by(n / 2, |a, b| a.total_cmp(b));
    let m = *m;
    if n % 2 == 1 {
        m
    } else {
        let lo = x[..n / 2].iter().copied().fold(f32::NEG_INFINITY, f32::max);
        (lo + m) / 2.0
    }
}

/// Leistungsschwerpunkt (lineare Leistung relativ zur Spitze)
fn centroid(grid: &Grid, rs: &[f32], a: usize, b: usize, pk: f32) -> f64 {
    let (mut sw, mut sf) = (0.0f64, 0.0f64);
    for (i, &v) in rs.iter().enumerate().take(b + 1).skip(a) {
        let w = 10f64.powf((v - pk) as f64 / 10.0);
        sw += w;
        sf += w * grid.freq(i);
    }
    if sw > 0.0 {
        sf / sw
    } else {
        (grid.freq(a) + grid.freq(b)) / 2.0
    }
}

/// Anteil der Werte höchstens 6 dB unter dem Maximum
fn flatness(k: &[f32]) -> f32 {
    if k.is_empty() {
        return 1.0;
    }
    let mx = k.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    k.iter().filter(|&&v| v >= mx - 6.0).count() as f32 / k.len() as f32
}

pub fn format_duration(s: f64) -> String {
    if !s.is_finite() {
        "?".into()
    } else if s < 1.0 {
        format!("{:.0} ms", s * 1000.0)
    } else {
        format!("{s:.1} s")
    }
}

// ---------------------------------------------------------------- Klassifikator

const HIST_ROWS: usize = 64;
const FLOOR_EVERY: u64 = 8;
const MAX_SEGMENTS: usize = 200;
/// MHz: schmaler ist Rauschen einzelner FFT-Bins
const MIN_WIDTH: f64 = 0.25;
const MAX_MARKS: usize = 600;
const FPV_MIN_DURATION: f64 = 1.5;

/// Erkennt und klassifiziert Bursts in aufeinanderfolgenden Spektrumszeilen.
pub struct Classifier {
    band: Band,
    /// dB über dem gleitenden Rauschboden
    pub threshold: f32,
    /// Zeitfenster der Statistik (s)
    pub window: f64,
    /// bekannte APs: (Mitte, Breite, SSID), APs auf demselben Kanal zusammengefasst
    aps: Vec<(f64, f64, String)>,
    /// alle bekannten APs (für den Bandwechsel)
    all_aps: Vec<AccessPoint>,
    grid: Option<Grid>,
    /// Ringpuffer HIST_ROWS × n
    hist: Vec<f32>,
    hist_n: usize,
    floor: Vec<f32>,
    spur: Vec<bool>,
    base: f32,
    /// Dauersignale (stecken im Rauschboden selbst)
    steady: Vec<Burst>,
    steady_since: Vec<(f64, f64)>,
    floor_ts: f64,
    row_index: u64,
    row_dt: f64,
    last_ts: Option<f64>,
    tracks: Vec<Track>,
    recent: VecDeque<Burst>,
    /// schmale Bursts ausserhalb von WLAN-Kanälen je MHz
    narrow: HashMap<i64, i32>,
    wlan_spans: Vec<(f64, f64)>,
    /// zuletzt abgeschlossene Bursts (für die Markierungen im Wasserfall)
    pub marks: VecDeque<Burst>,
}

impl Classifier {
    pub fn new(band: Band, threshold: f32) -> Self {
        Self {
            band,
            threshold,
            window: 5.0,
            aps: Vec::new(),
            all_aps: Vec::new(),
            grid: None,
            hist: Vec::new(),
            hist_n: 0,
            floor: Vec::new(),
            spur: Vec::new(),
            base: f32::NAN,
            steady: Vec::new(),
            steady_since: Vec::new(),
            floor_ts: 0.0,
            row_index: 0,
            row_dt: 0.0,
            last_ts: None,
            tracks: Vec::new(),
            recent: VecDeque::new(),
            narrow: HashMap::new(),
            wlan_spans: Vec::new(),
            marks: VecDeque::new(),
        }
    }

    pub fn band(&self) -> Band {
        self.band
    }

    /// Erkannte Signale und Markierungen verwerfen (APs bleiben)
    pub fn reset(&mut self) {
        let (band, thr, win) = (self.band, self.threshold, self.window);
        let aps = std::mem::take(&mut self.aps);
        let all = std::mem::take(&mut self.all_aps);
        *self = Self::new(band, thr);
        self.window = win;
        self.aps = aps;
        self.all_aps = all;
    }

    /// Bekannte APs; APs auf demselben Kanal werden zusammengefasst – ohne Dekodierung lässt sich
    /// ein Frame keinem einzelnen von ihnen zuordnen (stärkster zuerst).
    pub fn set_aps(&mut self, aps: &[AccessPoint]) {
        self.all_aps = aps.to_vec();
        self.group_aps();
    }

    fn group_aps(&mut self) {
        let band = self.band;
        let mut sorted: Vec<&AccessPoint> = self
            .all_aps
            .iter()
            .filter(|a| a.band() == Some(band))
            .collect();
        sorted.sort_by(|a, b| b.signal_dbm.total_cmp(&a.signal_dbm));
        let mut groups: Vec<((f64, f64), Vec<String>)> = Vec::new();
        for a in sorted {
            let key = (a.center, a.width as f64);
            let name = a.display_ssid().to_string();
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => {
                    if !g.1.contains(&name) {
                        g.1.push(name);
                    }
                }
                None => groups.push((key, vec![name])),
            }
        }
        self.aps = groups
            .into_iter()
            .map(|((c, w), n)| {
                let mut s = n[..n.len().min(3)].join("/");
                if n.len() > 3 {
                    s += &format!(" +{}", n.len() - 3);
                }
                (c, w, s)
            })
            .collect();
        self.update_wlan_spans();
    }

    /// Eine Spektrumszeile (Raster `grid`, Leistung `row` in dB, NaN = kein Wert, Zeit `ts` in s).
    /// Gibt die Zahl der abgeschlossenen Bursts zurück.
    pub fn feed(&mut self, band: Band, grid: Grid, row: &[f32], ts: f64) -> usize {
        if band != self.band {
            self.band = band;
            self.reset();
            self.group_aps();
        }
        if self.grid != Some(grid) {
            self.reset();
            self.grid = Some(grid);
            self.hist = vec![f32::NAN; HIST_ROWS * grid.n];
        }
        if let Some(last) = self.last_ts {
            let dt = (ts - last).max(1e-4);
            self.row_dt = if self.row_dt == 0.0 {
                dt
            } else {
                0.9 * self.row_dt + 0.1 * dt
            };
        }
        self.last_ts = Some(ts);
        let n = grid.n;
        let slot = (self.row_index as usize % HIST_ROWS) * n;
        self.hist[slot..slot + n].copy_from_slice(row);
        self.hist_n = (self.hist_n + 1).min(HIST_ROWS);
        if self.floor.is_empty() || self.row_index.is_multiple_of(FLOOR_EVERY) {
            self.update_floor(row, ts);
        }
        let idx = self.row_index;
        self.row_index += 1;
        if self.hist_n < 8 {
            return 0; // Rauschboden (und Störlinien) erst einschwingen lassen
        }
        let segs = self.segments(row);
        let closed = self.track(segs, ts, idx);
        self.expire(ts);
        if !closed.is_empty() {
            self.update_wlan_spans();
        }
        let n_closed = closed.len();
        for mut b in closed {
            let (c, d) = self.classify(&b);
            b.cls = c;
            b.detail = d;
            if b.width <= NARROW && b.cls != Class::Wlan {
                *self.narrow.entry(b.center.round() as i64).or_default() += 1;
                b.counted = true;
            }
            if self.marks.len() >= MAX_MARKS {
                self.marks.pop_front();
            }
            self.marks.push_back(b.clone());
            self.recent.push_back(b);
        }
        n_closed
    }

    fn update_floor(&mut self, row: &[f32], ts: f64) {
        let grid = self.grid.unwrap();
        let n = grid.n;
        let f: Vec<f32> = if self.hist_n >= 8 {
            // Median je Bin über die letzten Zeilen (NaN zählen als +∞ wie in der Python-Version;
            // nie gefüllte Bins bleiben NaN). Der Median ist robust gegen Bursts, folgt aber
            // Dauersignalen – die werten wir separat aus.
            let k = (self.hist_n - 1) / 2;
            let mut col = vec![0.0f32; self.hist_n];
            (0..n)
                .map(|i| {
                    let mut all_nan = true;
                    for (r, c) in col.iter_mut().enumerate() {
                        let v = self.hist[r * n + i];
                        if v.is_nan() {
                            *c = f32::INFINITY;
                        } else {
                            all_nan = false;
                            *c = v;
                        }
                    }
                    let (_, m, _) = col.select_nth_unstable_by(k, |a, b| a.total_cmp(b));
                    if all_nan || !m.is_finite() {
                        f32::NAN
                    } else {
                        *m
                    }
                })
                .collect()
        } else {
            vec![nanmedian(row); n]
        };
        let g = nanmedian(&f);
        self.base = g;
        // schwache, schmale Störlinien des SDR (z.B. HackRF alle 20 MHz): der Boden ragt dort
        // über seine Umgebung hinaus; Bursts genau dort flackern nur um die Schwelle
        if g.is_finite() {
            let df = grid.step();
            let ff: Vec<f32> = f.iter().map(|&v| if v.is_nan() { g } else { v }).collect();
            let k = (3usize).max((2.0 / df).round() as usize | 1);
            let local = moving_avg(&ff, k);
            let raw: Vec<bool> = ff.iter().zip(&local).map(|(a, b)| a - b > 4.0).collect();
            let r = ((0.3 / df).round() as usize).max(1);
            self.spur = (0..n)
                .map(|i| {
                    raw[i.saturating_sub(r)..(i + r + 1).min(n)]
                        .iter()
                        .any(|&x| x)
                })
                .collect();
        }
        self.floor = f;
        self.floor_ts = ts;
        if self.hist_n >= 8 && g.is_finite() {
            self.find_steady(ts);
        }
    }

    /// Grundrauschen der Umgebung (±30 MHz): gleicht die Welligkeit des SDR-Frequenzgangs aus,
    /// ohne breiten Dauersignalen zu folgen.
    fn local_base(&self, f: &[f32], df: f64) -> Vec<f32> {
        let n = f.len();
        let blk = ((1.0 / df).round() as usize).max(1);
        let nb = n / blk;
        if nb < 3 {
            return vec![self.base; n];
        }
        let coarse: Vec<f32> = (0..nb)
            .map(|j| {
                let mut b = f[j * blk..(j + 1) * blk].to_vec();
                median_in_place(&mut b)
            })
            .collect();
        let half = ((30.0 / (blk as f64 * df)).round() as usize).max(1);
        let k = (0.2 * (2 * half) as f64) as usize;
        let mut win = vec![0.0f32; 2 * half + 1];
        let low: Vec<f32> = (0..nb)
            .map(|j| {
                for (w, o) in win.iter_mut().enumerate() {
                    let idx = (j + w).saturating_sub(half).min(nb - 1);
                    *o = coarse[idx];
                }
                *win.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
            })
            .collect();
        // linear zwischen den Blockmitten interpolieren (Ränder konstant)
        (0..n)
            .map(|i| {
                let x = (i as f64 / blk as f64) - 0.5;
                if x <= 0.0 {
                    low[0]
                } else if x >= (nb - 1) as f64 {
                    low[nb - 1]
                } else {
                    let j = x.floor() as usize;
                    let t = (x - j as f64) as f32;
                    low[j] + t * (low[j + 1] - low[j])
                }
            })
            .collect()
    }

    /// Dauersignale: Bereiche, in denen schon der Median deutlich über dem Grundrauschen liegt
    fn find_steady(&mut self, ts: f64) {
        let grid = self.grid.unwrap();
        let df = grid.step();
        let f: Vec<f32> = self
            .floor
            .iter()
            .map(|&v| if v.is_nan() { self.base } else { v })
            .collect();
        let lb = self.local_base(&f, df);
        let m: Vec<bool> = f
            .iter()
            .zip(&lb)
            .map(|(a, b)| *a > b + self.threshold)
            .collect();
        // Stücke < 2 MHz auseinander gehören zusammen (z.B. Magnetron)
        let r = join_runs(runs(&m), |gap| (gap as f64) * df < 2.0);
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for (a, e) in r {
            let b = e - 1;
            let width = (b - a + 1) as f64 * df;
            if width < MIN_WIDTH && df < 0.3 && b - a < 1 {
                continue;
            }
            let seg = &f[a..e];
            let mx = seg.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let mut c = if width < 4.0 {
                centroid(&grid, &f, a, b, mx)
            } else {
                (grid.freq(a) + grid.freq(b)) / 2.0
            };
            let flat = if b - a >= 4 { flatness(seg) } else { 1.0 };
            // dasselbe Dauersignal wie bei der letzten Schätzung? (Startzeit, ruhige Frequenz)
            let prev = self
                .steady_since
                .iter()
                .find(|(k, _)| (k - c).abs() <= (width / 4.0).max(0.6));
            let t0 = match prev {
                Some(&(c0, t0)) => {
                    c = 0.8 * c0 + 0.2 * c;
                    t0
                }
                None => ts,
            };
            seen.push((c, t0));
            let mut bu = Burst {
                center: c,
                width,
                lo: grid.freq(a) - df / 2.0,
                hi: grid.freq(b) + df / 2.0,
                peak: mx,
                t0,
                t1: ts,
                rows: 0,
                duration: ts - t0,
                flat,
                wlan_ctx: None,
                counted: false,
                cls: Class::Wide,
                detail: String::new(),
            };
            let (cls, d) = self.classify_steady(&bu);
            bu.cls = cls;
            bu.detail = d;
            out.push(bu);
        }
        self.steady_since = seen;
        self.steady = out;
    }

    fn classify_steady(&self, b: &Burst) -> (Class, String) {
        let (c, w) = (b.center, b.width);
        if w >= 1.5 {
            // stark ausgelasteter AP (> 50 % Sendezeit) steckt ebenfalls im Rauschboden
            if let Some(span) = self.ap_span(c, w) {
                return (Class::Wlan, format!("{} (Dauerlast)", span.2));
            }
        }
        if w <= NARROW {
            let spur = (c - 10.0 * (c / 10.0).round()).abs() <= 0.25;
            let note = if spur {
                " (vermutl. SDR-Störlinie)"
            } else {
                ""
            };
            return (Class::Carrier, format!("{c:.0} MHz{note}"));
        }
        if self.band == Band::B5g
            && (6.0..=30.0).contains(&w)
            && let Some(ch) = fpv_channel(c)
        {
            return (Class::Fpv, format!("{ch} ({c:.0} MHz)"));
        }
        if b.flat >= 0.6 {
            if let Some(ap) = self.ap_containing(b) {
                return (Class::Wlan, format!("{ap} (Dauerlast)"));
            }
        } else if self.band == Band::B2g4
            && (2435.0..=2485.0).contains(&c)
            && w >= 8.0
            && b.flat < 0.5
        {
            // Magnetron: breit, buckelförmig, läuft während des Garens durch
            return (Class::Microwave, format!("{c:.0} MHz"));
        }
        (Class::Wide, format!("Dauersignal {c:.0} MHz"))
    }

    /// SSID des bekannten APs, in dessen Kanal der (Teil-)Burst vollständig liegt
    fn ap_containing(&self, b: &Burst) -> Option<String> {
        self.ap_span(b.center, b.width).map(|s| s.2)
    }

    /// (lo, hi, SSID) des bekannten APs, dessen Kanal das Stück enthält (schmalster, nächster)
    fn ap_span(&self, center: f64, width: f64) -> Option<(f64, f64, String)> {
        let mut best: Option<((f64, f64), usize)> = None;
        for (i, (ac, aw, _)) in self.aps.iter().enumerate() {
            let (lo, hi) = (ac - aw / 2.0, ac + aw / 2.0);
            let tol = (0.05 * aw).max(1.5);
            if lo - tol <= center - width / 2.0 && center + width / 2.0 <= hi + tol {
                let key = (*aw, (ac - center).abs());
                if best.as_ref().is_none_or(|b| key < b.0) {
                    best = Some((key, i));
                }
            }
        }
        best.map(|(_, i)| {
            let (ac, aw, s) = &self.aps[i];
            (ac - aw / 2.0, ac + aw / 2.0, s.clone())
        })
    }

    fn segments(&self, row: &[f32]) -> Vec<Seg> {
        let grid = self.grid.unwrap();
        let df = grid.step();
        let n = grid.n;
        let thr: Vec<f32> = self
            .floor
            .iter()
            .map(|&f| {
                if f.is_nan() {
                    f32::INFINITY
                } else {
                    f + self.threshold
                }
            })
            .collect();
        let rs: Vec<f32> = row
            .iter()
            .map(|&v| if v.is_nan() { -300.0 } else { v })
            .collect();
        // geglättet (~0,4 MHz, in dB) gegen die starke Streuung einzelner FFT-Bins
        let k = ((0.4 / df).round() as usize).max(1) | 1;
        let sm = moving_avg(&rs, k);
        // Hysterese: Segmente reichen bis 4 dB unter die Schwelle, zählen aber nur, wenn sie die
        // Schwelle irgendwo überschreiten (stabile Breite bei schwachen Signalen)
        let m_hi: Vec<bool> = (0..n).map(|i| !row[i].is_nan() && sm[i] > thr[i]).collect();
        let m: Vec<bool> = (0..n)
            .map(|i| !row[i].is_nan() && sm[i] > thr[i] - 4.0)
            .collect();
        let gap = ((0.4 / df).round() as usize).max(1);
        let mut r: Vec<(usize, usize)> = join_runs(runs(&m), |g| g <= gap)
            .into_iter()
            .filter(|&(s, e)| m_hi[s..e].iter().any(|&x| x))
            .collect();
        if r.len() > MAX_SEGMENTS {
            // Übersteuerung o.ä.: die stärksten behalten
            let pk = |&(s, e): &(usize, usize)| {
                row[s..e]
                    .iter()
                    .copied()
                    .filter(|v| !v.is_nan())
                    .fold(f32::NEG_INFINITY, f32::max)
            };
            let mut idx: Vec<usize> = (0..r.len()).collect();
            idx.sort_by(|&a, &b| pk(&r[a]).total_cmp(&pk(&r[b])));
            let mut keep: Vec<usize> = idx[idx.len() - MAX_SEGMENTS..].to_vec();
            keep.sort();
            r = keep.into_iter().map(|i| r[i]).collect();
        }
        let mut out = Vec::new();
        let mut stack = r;
        while let Some((s, e)) = stack.pop() {
            if out.len() >= MAX_SEGMENTS {
                break;
            }
            if e <= s || !(s..e).any(|i| sm[i] > thr[i]) {
                continue;
            }
            let seg = &sm[s..e];
            let ipk = seg
                .iter()
                .enumerate()
                .fold(0, |bi, (i, &v)| if v > seg[bi] { i } else { bi });
            let pk = rs[s..e].iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let tmin = thr[s..e].iter().copied().fold(f32::INFINITY, f32::min);
            let lvl = (seg[ipk] - 10.0).max(tmin - 4.0);
            // Kern: zusammenhängend um die Spitze, bis 10 dB darunter
            let left = (0..ipk).rev().find(|&i| seg[i] < lvl);
            let right = (ipk + 1..seg.len()).find(|&i| seg[i] < lvl);
            let a = s + left.map_or(0, |l| l + 1);
            let b = s + right.map_or(e - s - 1, |r| r - 1);
            // Flanken: so weit es abwärts geht; dahinter liegende Spitzen sind eigene Bursts
            let (mut lo_i, mut hi_i) = (a, b);
            while lo_i > s && sm[lo_i - 1] <= sm[lo_i] + 1.0 {
                lo_i -= 1;
            }
            while hi_i < e - 1 && sm[hi_i + 1] <= sm[hi_i] + 1.0 {
                hi_i += 1;
            }
            stack.push((s, lo_i));
            stack.push((hi_i + 1, e));
            let width = (b - a + 1) as f64 * df;
            if df < 0.3 && width < MIN_WIDTH {
                continue; // Rauschspitze einzelner FFT-Bins
            }
            if width <= NARROW && (lo_i == 0 || hi_i + 1 == n) {
                // schmales Stück am Rand des Sweep-Bereichs: abgeschnitten, Breite unbekannt
                // (meist die Flanke eines Signals jenseits des Rands, z.B. bei 2400 MHz)
                continue;
            }
            let ip = s + ipk;
            if width < 1.0
                && self.spur.get(ip).copied().unwrap_or(false)
                && pk < self.floor[ip] + self.threshold + 6.0
            {
                continue; // flackernde Störlinie
            }
            // Leistungsschwerpunkt (flache Kuppen: argmax läge am Rand)
            let center = if width < 4.0 {
                centroid(&grid, &rs, a, b, pk)
            } else {
                (grid.freq(a) + grid.freq(b)) / 2.0
            };
            // Flachheit: OFDM (WLAN) ist flach (≈ 0,8–1), Buckel wie Mikrowellen deutlich weniger
            let flat = if b - a >= 4 {
                flatness(&sm[a + 1..b])
            } else {
                1.0
            };
            out.push(Seg {
                lo: grid.freq(lo_i) - df / 2.0,
                hi: grid.freq(hi_i) + df / 2.0,
                center,
                width,
                peak: pk,
                flat,
                ctx: None,
            });
        }
        out.sort_by(|a, b| a.center.total_cmp(&b.center));
        self.row_context(&mut out);
        out
    }

    /// Schmale Stücke neben einem flachen WLAN-Stück im selben Kanal gehören zum Frame: ein
    /// Sweep-SDR erfasst einen kurzen WLAN-Frame oft nur in Teilen; die Ränder dieser Teile sehen
    /// aus wie schmale Bursts (Bluetooth, Zigbee …).
    fn row_context(&self, segs: &mut [Seg]) {
        let mut spans = Vec::new();
        for w in segs.iter().filter(|x| x.width > NARROW && x.flat >= 0.6) {
            if let Some(span) = self.ap_span(w.center, w.width) {
                spans.push(span);
            } else if self.aps.is_empty() {
                spans.push((w.center - 10.0, w.center + 10.0, String::new()));
            }
        }
        if spans.is_empty() {
            return;
        }
        for x in segs.iter_mut().filter(|x| x.width <= NARROW) {
            if let Some(s) = spans
                .iter()
                .find(|s| s.0 - 0.5 <= x.center && x.center <= s.1 + 0.5)
            {
                x.ctx = Some(s.2.clone());
            }
        }
    }

    /// Kanäle mit WLAN-Aktivität im Zeitfenster (dort sind schmale Bursts mehrdeutig)
    fn update_wlan_spans(&mut self) {
        // bekannte APs senden mindestens alle ~100 ms Beacons: ihre Kanäle gelten als aktiv
        let mut spans: Vec<(f64, f64)> = self
            .aps
            .iter()
            .map(|(c, w, _)| (c - w / 2.0, c + w / 2.0))
            .collect();
        for b in self.recent.iter().filter(|b| b.cls == Class::Wlan) {
            // Aktivität ohne bekannten AP (z.B. kein Scan)
            if b.width > NARROW && !spans.iter().any(|(lo, hi)| (*lo..=*hi).contains(&b.center)) {
                spans.push((b.center - 10.0, b.center + 10.0));
            }
        }
        self.wlan_spans = spans;
    }

    fn in_wlan(&self, c: f64, margin: f64) -> bool {
        self.wlan_spans
            .iter()
            .any(|(lo, hi)| lo - margin <= c && c <= hi + margin)
    }

    fn track(&mut self, segs: Vec<Seg>, ts: f64, idx: u64) -> Vec<Burst> {
        let mut used = vec![false; self.tracks.len()];
        for s in segs {
            let mut best: Option<(f64, usize)> = None;
            for (i, tr) in self.tracks.iter().enumerate() {
                if used.get(i).copied().unwrap_or(true) || s.lo > tr.hi || s.hi < tr.lo {
                    continue;
                }
                let d = (s.center - tr.center).abs();
                if d > (0.25 * s.width.max(tr.width)).max(0.6) {
                    continue;
                }
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, i));
                }
            }
            match best {
                None => {
                    self.tracks.push(Track {
                        lo: s.lo,
                        hi: s.hi,
                        center: s.center,
                        width: s.width,
                        peak: s.peak,
                        t0: ts,
                        t1: ts,
                        row_last: idx,
                        rows: 1,
                        centers: vec![s.center],
                        flat: s.flat,
                        wlan_ctx: s.ctx,
                    });
                    used.push(true);
                }
                Some((_, i)) => {
                    used[i] = true;
                    let tr = &mut self.tracks[i];
                    tr.lo = tr.lo.min(s.lo);
                    tr.hi = tr.hi.max(s.hi);
                    if s.width >= tr.width {
                        tr.width = s.width;
                        tr.flat = s.flat;
                    }
                    tr.peak = tr.peak.max(s.peak);
                    if s.ctx.is_some() && tr.wlan_ctx.is_none() {
                        tr.wlan_ctx = s.ctx;
                    }
                    tr.t1 = ts;
                    tr.row_last = idx;
                    tr.rows += 1;
                    if tr.centers.len() < 64 {
                        tr.centers.push(s.center);
                    }
                    let mut c = tr.centers.clone();
                    c.sort_by(|a, b| a.total_cmp(b));
                    let k = c.len();
                    tr.center = if k % 2 == 1 {
                        c[k / 2]
                    } else {
                        (c[k / 2 - 1] + c[k / 2]) / 2.0
                    };
                }
            }
        }
        let mut closed = Vec::new();
        let mut keep = Vec::new();
        for (i, tr) in std::mem::take(&mut self.tracks).into_iter().enumerate() {
            // länger bestehende Signale dürfen eine Zeile aussetzen (Schwankung um die Schwelle)
            let gap = if tr.rows >= 10 { 3 } else { 1 };
            if used[i] || (tr.rows >= 3 && idx - tr.row_last <= gap) {
                keep.push(tr);
            } else {
                closed.push(self.to_burst(&tr));
            }
        }
        self.tracks = keep;
        closed
    }

    fn to_burst(&self, tr: &Track) -> Burst {
        Burst {
            center: tr.center,
            width: tr.width,
            lo: tr.lo,
            hi: tr.hi,
            peak: tr.peak,
            t0: tr.t0,
            t1: tr.t1,
            rows: tr.rows,
            duration: (tr.t1 - tr.t0) + self.row_dt,
            flat: tr.flat,
            wlan_ctx: tr.wlan_ctx.clone(),
            counted: false,
            cls: Class::Wide,
            detail: String::new(),
        }
    }

    fn expire(&mut self, now: f64) {
        while self
            .recent
            .front()
            .is_some_and(|b| b.t1 < now - self.window)
        {
            let b = self.recent.pop_front().unwrap();
            if b.counted {
                let f = b.center.round() as i64;
                if let Some(c) = self.narrow.get_mut(&f) {
                    *c -= 1;
                    if *c <= 0 {
                        self.narrow.remove(&f);
                    }
                }
            }
        }
    }

    // -- Klassifikation -------------------------------------------------------

    pub fn classify(&self, b: &Burst) -> (Class, String) {
        let (band, c, w) = (self.band, b.center, b.width);
        if let Some(ctx) = &b.wlan_ctx {
            let d = if ctx.is_empty() { "Teilstück" } else { ctx };
            return (Class::Wlan, d.into());
        }
        // Spur endet, weil das Signal andauert und im Rauschboden (Median) aufgeht
        for st in &self.steady {
            if (st.center - c).abs() <= (w / 4.0).max(1.0) && st.lo <= c && c <= st.hi {
                return (st.cls, st.detail.clone());
            }
        }
        // WLAN: flaches OFDM-Spektrum. Sweep-SDRs erfassen einen kurzen Frame oft nur teilweise
        // (hackrf_sweep: 5-MHz-Streifen) – daher auch Teilstücke zuordnen.
        if w > NARROW && b.flat >= 0.6 {
            if let Some(ap) = self.ap_containing(b) {
                return (Class::Wlan, ap);
            }
            // analoges FPV-Video sendet ununterbrochen – WLAN nie
            if band == Band::B5g {
                if let Some(f) = self.fpv(b) {
                    return (Class::Fpv, f);
                }
                if (5850.0..=5930.0).contains(&c)
                    && (6.0..=13.0).contains(&w)
                    && let Some(ch) = its_channel(c)
                {
                    return (Class::ItsG5, ch.to_string());
                }
            }
            if w >= 12.0
                && let Some(ww) = wlan_match(band, c, w)
            {
                return (Class::Wlan, format!("{ww} MHz"));
            }
            if b.flat >= 0.7 {
                return (Class::Wlan, "Teilstück".into());
            }
        }
        match band {
            Band::B2g4 => self.classify_24(b),
            Band::B5g => self.classify_5(b),
            Band::B6g if w <= NARROW => (Class::Narrow, String::new()),
            Band::B6g => (Class::Wide, String::new()),
        }
    }

    fn classify_24(&self, b: &Burst) -> (Class, String) {
        let (c, w) = (b.center, b.width);
        if w > NARROW {
            // breit, nicht auf WLAN-Raster
            if (2425.0..=2495.0).contains(&c) {
                let n = 1 + self
                    .recent
                    .iter()
                    .filter(|x| {
                        x.width > NARROW
                            && (2425.0..=2495.0).contains(&x.center)
                            && matches!(x.cls, Class::Microwave | Class::Wide)
                    })
                    .count();
                if n >= 3 {
                    return (Class::Microwave, String::new());
                }
            }
            return (Class::Wide, String::new());
        }
        let fi = c.round() as i64;
        // aktuellen Burst mitzählen
        let cnt = |f: i64| self.narrow.get(&f).copied().unwrap_or(0) + i32::from(f == fi);
        // Kanäle ausserhalb aktiver WLAN-Kanäle: dort sind schmale Bursts eindeutig
        let free: Vec<i64> = (BT_LO..=BT_HI)
            .filter(|&f| !self.in_wlan(f as f64, 0.5))
            .collect();
        // typische Belegung eines Kanals durch zufälliges Springen (Median ist robust gegen die
        // gehäuften Kanäle selbst)
        let typ = if free.is_empty() {
            0.0
        } else {
            let v: Vec<f32> = free.iter().map(|&f| cnt(f) as f32).collect();
            nanmedian(&v) as f64
        };
        let busy = (2.5 * typ + 3.0).max(3.0);
        let busy_at = |f: i64| cnt(f) as f64 >= busy;
        if let Some(&(af, ch)) = ADV.iter().find(|(f, _)| (c - f).abs() <= 1.0) {
            let n = cnt(af as i64);
            let hits = ADV.iter().filter(|(f, _)| cnt(*f as i64) >= 2).count();
            if n as f64 >= busy || hits >= 2 {
                return (Class::BleAdv, ch.to_string());
            }
        }
        if self.in_wlan(c, 0.5) {
            // In einem aktiven WLAN-Kanal sind schmale Bursts meist Bruchstücke von WLAN-Frames,
            // die der Sweep nur teilweise erfasst hat
            let d = self.ap_span(c, w).map_or("Teilstück".to_string(), |s| s.2);
            return (Class::Wlan, d);
        }
        // 802.15.4 (O-QPSK, 2 Mchip/s) belegt ~2 MHz und liegt genau im 5-MHz-Raster
        if let Some(zb) = (11..=26).find(|&ch| (c - zigbee_freq(ch)).abs() <= 0.4)
            && w >= 1.2
            && busy_at(zigbee_freq(zb) as i64)
        {
            return (Class::Zigbee, format!("Z{zb}"));
        }
        if busy_at(fi) {
            // immer wieder dieselbe, einzeln stehende Frequenz: kein Frequenzsprung. Sind auch
            // die Nachbarn dicht belegt, ist es eher ein breiter Bereich (z.B. Rand eines nicht
            // gescannten WLANs).
            if (!busy_at(fi - 1) || !busy_at(fi + 1)) && !busy_at(fi - 2) && !busy_at(fi + 2) {
                return (Class::Narrow, format!("wiederholt {fi} MHz"));
            }
            return (Class::Narrow, String::new());
        }
        // Frequenzsprung: viele verschiedene, jeweils selten belegte Frequenzen ausserhalb der
        // WLAN-Kanäle (Advertising- und fest belegte Kanäle zählen nicht)
        let hop = free
            .iter()
            .filter(|&&f| {
                let k = cnt(f);
                k > 0 && (k as f64) < busy && ADV.iter().all(|(a, _)| (f as f64 - a).abs() > 1.0)
            })
            .count();
        let need = (free.len() / 6).clamp(4, 8);
        if hop >= need && (BT_LO - 1) as f64 <= c && c <= (BT_HI + 1) as f64 {
            return (Class::Bt, String::new());
        }
        (Class::Narrow, String::new())
    }

    fn classify_5(&self, b: &Burst) -> (Class, String) {
        let (c, w) = (b.center, b.width);
        if (5850.0..=5930.0).contains(&c)
            && (6.0..=13.0).contains(&w)
            && let Some(ch) = its_channel(c)
        {
            return (Class::ItsG5, ch.to_string());
        }
        if let Some(f) = self.fpv(b) {
            return (Class::Fpv, f);
        }
        if w <= NARROW {
            // Radar: kurze, schmale Pulse immer wieder auf derselben Frequenz – mit Abstand zu
            // aktiven WLAN-Kanälen (deren Bruchstücke an den Kanalrändern sähen ähnlich aus)
            if (5250.0..=5725.0).contains(&c) && b.rows <= 2 && !self.in_wlan(c, 10.0) {
                let n = 1 + self
                    .recent
                    .iter()
                    .filter(|x| x.width <= NARROW && (x.center - c).abs() <= 1.0 && x.rows <= 2)
                    .count();
                if n >= 3 {
                    let d = if (5600.0..=5650.0).contains(&c) {
                        "Wetterradar?"
                    } else {
                        ""
                    };
                    return (Class::Radar, d.into());
                }
            }
            return (Class::Narrow, String::new());
        }
        (Class::Wide, String::new())
    }

    /// FPV-Kanal, wenn der Burst andauert oder Teil eines bereits erkannten Senders ist
    fn fpv(&self, b: &Burst) -> Option<String> {
        if !(6.0..=30.0).contains(&b.width) {
            return None;
        }
        let ch = fpv_channel(b.center)?;
        let c = b.center;
        let ok = (b.duration >= FPV_MIN_DURATION && b.rows >= 5)
            || self
                .recent
                .iter()
                .any(|x| x.cls == Class::Fpv && (x.center - c).abs() <= 6.0)
            || self
                .tracks
                .iter()
                .any(|t| t.t1 - t.t0 >= FPV_MIN_DURATION && (t.center - c).abs() <= 6.0);
        ok.then(|| format!("{ch} ({c:.0} MHz)"))
    }

    // -- Auswertung ----------------------------------------------------------

    /// Gerade andauernde Signale (≥ 1 s), vorläufig klassifiziert
    pub fn active_tracks(&self, now: f64) -> Vec<Burst> {
        let stale = 2.0 + 3.0 * self.row_dt;
        self.tracks
            .iter()
            .filter(|t| t.t1 - t.t0 >= 1.0 && t.t1 >= now - stale)
            .map(|t| {
                let mut b = self.to_burst(t);
                let (c, d) = self.classify(&b);
                b.cls = c;
                b.detail = d;
                b
            })
            .collect()
    }

    pub fn findings(&mut self, now: f64) -> Vec<Finding> {
        self.expire(now);
        let mut by: HashMap<Class, Vec<(&Burst, bool)>> = HashMap::new();
        for b in &self.recent {
            by.entry(b.cls).or_default().push((b, false));
        }
        let mut active = self.active_tracks(now);
        if now - self.floor_ts <= 3.0 {
            active.extend(self.steady.iter().cloned());
        }
        for b in &active {
            by.entry(b.cls).or_default().push((b, true));
        }
        let span = match self.recent.front() {
            Some(f) => self.window.min((now - f.t0).max(1.0)),
            None => self.window,
        };
        let mut out = Vec::new();
        for cls in Class::ALL {
            let Some(bs) = by.get(&cls) else { continue };
            let list: Vec<&Burst> = bs.iter().map(|x| x.0).collect();
            out.push(Finding {
                cls,
                count: bs.len(),
                rate: bs.len() as f64 / span,
                place: place(cls, &list),
                level: list
                    .iter()
                    .map(|b| b.peak)
                    .fold(f32::NEG_INFINITY, f32::max),
                last_seen: list.iter().map(|b| b.t1).fold(f64::NEG_INFINITY, f64::max),
                active: bs.iter().any(|x| x.1),
            });
        }
        out
    }
}

/// Wo: Kanäle/Frequenzen einer Klasse für die Ergebnisliste
fn place(cls: Class, bs: &[&Burst]) -> String {
    let lo = bs.iter().map(|b| b.center).fold(f64::INFINITY, f64::min);
    let hi = bs
        .iter()
        .map(|b| b.center)
        .fold(f64::NEG_INFINITY, f64::max);
    match cls {
        Class::Bt => {
            let mut fs: Vec<i64> = bs.iter().map(|b| b.center.round() as i64).collect();
            fs.sort();
            fs.dedup();
            format!("{} Frequenzen {lo:.0}–{hi:.0} MHz", fs.len())
        }
        Class::Carrier => {
            let mut fs: Vec<i64> = bs.iter().map(|b| b.center.round() as i64).collect();
            fs.sort();
            fs.dedup();
            let more = if fs.len() > 5 {
                format!(" +{}", fs.len() - 5)
            } else {
                String::new()
            };
            let pre = if fs.len() > 1 {
                format!("{} Linien: ", fs.len())
            } else {
                String::new()
            };
            let list: Vec<String> = fs.iter().take(5).map(|f| f.to_string()).collect();
            format!("{pre}{}{more} MHz", list.join(", "))
        }
        Class::BleAdv | Class::Zigbee | Class::ItsG5 | Class::Fpv | Class::Wlan | Class::Radar => {
            // häufigste zuerst (bei Gleichstand in der Reihenfolge des Auftretens)
            let mut cnt: Vec<(String, usize)> = Vec::new();
            for b in bs {
                let key = if cls == Class::Wlan && b.detail.ends_with("MHz") {
                    format!("{:.0} MHz ({})", b.center, b.detail)
                } else if b.detail.is_empty() {
                    format!("{:.0} MHz", b.center)
                } else {
                    b.detail.clone()
                };
                match cnt.iter_mut().find(|x| x.0 == key) {
                    Some(x) => x.1 += 1,
                    None => cnt.push((key, 1)),
                }
            }
            let total = cnt.len();
            cnt.sort_by_key(|a| std::cmp::Reverse(a.1));
            let mut items: Vec<String> = cnt.into_iter().take(4).map(|x| x.0).collect();
            if cls != Class::Wlan {
                items.sort();
            }
            let pre = if matches!(cls, Class::BleAdv | Class::ItsG5) {
                "Kanal "
            } else {
                ""
            };
            let more = if total > 4 {
                format!(" +{}", total - 4)
            } else {
                String::new()
            };
            format!("{pre}{}{more}", items.join(", "))
        }
        _ => {
            let mut rep: Vec<&str> = bs
                .iter()
                .filter_map(|b| b.detail.strip_prefix("wiederholt "))
                .collect();
            rep.sort();
            rep.dedup();
            if !rep.is_empty() {
                let fs: Vec<&str> = rep
                    .iter()
                    .take(4)
                    .map(|d| d.trim_end_matches(" MHz"))
                    .collect();
                let more = if rep.len() > 4 {
                    format!(" +{}", rep.len() - 4)
                } else {
                    String::new()
                };
                return format!("wiederholt auf {} MHz{more}", fs.join(", "));
            }
            if hi - lo < 1.0 {
                format!("{lo:.0} MHz")
            } else {
                format!("{lo:.0}–{hi:.0} MHz")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::DemoSdr;

    /// Demo-SDR durch den Klassifikator schicken (25 Zeilen/s, Maximum je Zeile wie die GUI)
    fn run(band: Band, lo: f64, hi: f64, seconds: f64, aps: bool) -> (Classifier, Vec<Finding>) {
        let grid = Grid::new(lo, hi, 1500);
        let mut src = DemoSdr::new(7);
        let mut clf = Classifier::new(band, 10.0);
        if aps {
            clf.set_aps(&crate::wifi::demo::DemoWifi::default().scan());
        }
        let mut row = vec![f32::NAN; grid.n];
        let mut tmp = vec![f32::NAN; grid.n];
        let mut t = 0.0;
        while t < seconds {
            row.fill(f32::NAN);
            // ein Sweep je Zeile (wie die Demo in der GUI)
            for k in 0..1 {
                let s = src.sweep(lo, hi, t + k as f64 * 0.013);
                grid.resample_max(&s, &mut tmp);
                for (r, v) in row.iter_mut().zip(&tmp) {
                    if r.is_nan() || *v > *r {
                        *r = *v;
                    }
                }
            }
            clf.feed(band, grid, &row, t);
            t += 0.04;
        }
        let f = clf.findings(t);
        (clf, f)
    }

    fn classes(f: &[Finding]) -> Vec<Class> {
        f.iter().map(|x| x.cls).collect()
    }

    #[test]
    fn demo_24_finds_typical_signals() {
        // ohne Scan: Bluetooth-Sprünge sind im ganzen Band eindeutig
        let (_, f) = run(Band::B2g4, 2400.0, 2485.0, 20.0, false);
        let c = classes(&f);
        for want in [Class::Wlan, Class::BleAdv, Class::Bt] {
            assert!(c.contains(&want), "{want:?} fehlt in {c:?}");
        }
        // mit Scan: WLAN mit SSID
        let (_, f) = run(Band::B2g4, 2400.0, 2485.0, 10.0, true);
        let w = f.iter().find(|x| x.cls == Class::Wlan).expect("WLAN");
        assert!(w.place.contains("FRITZ!Box"), "{}", w.place);
    }

    #[test]
    fn demo_5_finds_fpv() {
        let (_, f) = run(Band::B5g, 5600.0, 5700.0, 10.0, true);
        let c = classes(&f);
        assert!(c.contains(&Class::Fpv), "FPV fehlt in {c:?}");
    }

    #[test]
    fn grid_change_resets() {
        let (mut clf, _) = run(Band::B2g4, 2400.0, 2485.0, 2.0, false);
        assert!(clf.row_index > 0);
        let g = Grid::new(2400.0, 2440.0, 1500);
        clf.feed(Band::B2g4, g, &vec![-95.0; 1500], 3.0);
        assert_eq!(clf.row_index, 1);
    }

    #[test]
    #[ignore]
    fn print_demo() {
        for (band, lo, hi) in [(Band::B2g4, 2400.0, 2485.0), (Band::B5g, 5150.0, 5895.0)] {
            let (_, f) = run(band, lo, hi, 40.0, true);
            for x in f {
                println!(
                    "{:?}: {} Bursts, {:.1}/s, {}, {:.0} dB, aktiv {}",
                    x.cls, x.count, x.rate, x.place, x.level, x.active
                );
            }
            println!("--");
        }
    }

    #[test]
    fn matchers() {
        assert_eq!(wlan_match(Band::B5g, 5210.0, 80.0), Some(80));
        assert_eq!(wlan_match(Band::B2g4, 2437.0, 20.0), Some(20));
        assert_eq!(wlan_match(Band::B2g4, 2450.0, 6.0), None);
        assert_eq!(fpv_channel(5658.0).as_deref(), Some("R1"));
        assert_eq!(its_channel(5880.0), Some(176));
        assert_eq!(nanmedian(&[1.0, f32::NAN, 3.0, 2.0, 4.0]), 2.5);
        let ma = moving_avg(&[0.0, 0.0, 3.0, 0.0, 0.0], 3);
        assert_eq!(ma, vec![0.0, 1.0, 1.0, 1.0, 0.0]);
        assert_eq!(
            runs(&[false, true, true, false, true]),
            vec![(1, 3), (4, 5)]
        );
    }
}
