//! HackRF One über `hackrf_sweep -B`: Einstellungen, Befehlszeile und Zerlegen der Binärausgabe.
//!
//! Datensatz: u32 Länge (ohne dieses Feld), u64 hz_low, u64 hz_high, dann f32 dB × n.
//! Die Datensätze eines Sweeps kommen verschränkt (2400, 2410, 2405, 2415, … MHz); ein neuer
//! Sweep beginnt, sobald wieder die niedrigste Startfrequenz erscheint. Ein Sweep wird
//! ausgegeben, wenn der nächste beginnt.

use crate::Sweep;

pub const F_MIN_MHZ: f64 = 1.0;
pub const F_MAX_MHZ: f64 = 7250.0;

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct HackrfSettings {
    /// Seriennummer (leer = erstes Gerät)
    pub serial: String,
    /// FFT-Bin-Breite in Hz (2445 … 5 000 000)
    pub bin_width_hz: u32,
    /// LNA-Gain (IF) 0–40 dB in 8-dB-Schritten
    pub lna_db: u32,
    /// VGA-Gain (Basisband) 0–62 dB in 2-dB-Schritten
    pub vga_db: u32,
    /// RF-Verstärker (+14 dB)
    pub amp: bool,
    /// Speisung der Antenne über den Antennenanschluss
    pub antenna_power: bool,
}

impl Default for HackrfSettings {
    fn default() -> Self {
        Self {
            serial: String::new(),
            bin_width_hz: 100_000,
            lna_db: 32,
            vga_db: 20,
            amp: false,
            antenna_power: false,
        }
    }
}

impl HackrfSettings {
    /// Argumente für `hackrf_sweep` (ohne Programmname). `hackrf_sweep` arbeitet in ganzen MHz
    /// und braucht mindestens 20 MHz.
    pub fn args(&self, lo_mhz: f64, hi_mhz: f64) -> Vec<String> {
        let lo = lo_mhz.floor().max(F_MIN_MHZ) as u32;
        let mut hi = hi_mhz.ceil().min(F_MAX_MHZ) as u32;
        if hi < lo + 20 {
            hi = lo + 20;
        }
        let mut v: Vec<String> = vec![
            "-n".into(),
            "-B".into(),
            "-f".into(),
            format!("{lo}:{hi}"),
            "-w".into(),
            self.bin_width_hz.clamp(2445, 5_000_000).to_string(),
            "-l".into(),
            (self.lna_db.min(40) / 8 * 8).to_string(),
            "-g".into(),
            (self.vga_db.min(62) / 2 * 2).to_string(),
            "-a".into(),
            u8::from(self.amp).to_string(),
            "-p".into(),
            u8::from(self.antenna_power).to_string(),
        ];
        let serial = self.serial.trim();
        if !serial.is_empty() {
            v.push("-d".into());
            v.push(serial.into());
        }
        v
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct FormatError(pub String);

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FormatError {}

#[derive(Clone, Copy)]
struct Rec {
    lo: u64,
    hi: u64,
    /// Index des ersten Werts in `SweepParser::vals`
    off: usize,
}

/// Zerlegt die Binärausgabe in Sweeps auf gleichmäßigem Raster (Lücken = `NaN`).
#[derive(Default)]
pub struct SweepParser {
    buf: Vec<u8>,
    rec_len: usize,
    start_lo: Option<u64>,
    recs: Vec<Rec>,
    vals: Vec<f32>,
}

impl SweepParser {
    /// `range` = angeforderter Bereich (für `Sweep::f_lo/f_hi`), `now` = Zeitstempel
    pub fn feed(
        &mut self,
        chunk: &[u8],
        range: (f64, f64),
        now: f64,
    ) -> Result<Vec<Sweep>, FormatError> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        if self.rec_len == 0 {
            if self.buf.len() < 4 {
                return Ok(out);
            }
            let len = u32::from_le_bytes(self.buf[..4].try_into().unwrap()) as usize;
            if len <= 16 || !(len - 16).is_multiple_of(4) || len > 1 << 20 {
                return Err(FormatError(format!(
                    "unerwartetes Binärformat von hackrf_sweep (Länge {len})"
                )));
            }
            self.rec_len = len;
        }
        let size = 4 + self.rec_len;
        let mut off = 0;
        let buf = std::mem::take(&mut self.buf);
        while buf.len() - off >= size {
            let r = &buf[off..off + size];
            if u32::from_le_bytes(r[..4].try_into().unwrap()) as usize != self.rec_len {
                return Err(FormatError(
                    "Binärdaten von hackrf_sweep nicht synchron".into(),
                ));
            }
            let lo = u64::from_le_bytes(r[4..12].try_into().unwrap());
            let hi = u64::from_le_bytes(r[12..20].try_into().unwrap());
            let start = *self.start_lo.get_or_insert(lo);
            if lo < start {
                self.start_lo = Some(lo);
            }
            if lo <= start
                && !self.recs.is_empty()
                && let Some(s) = self.assemble(range, now)
            {
                out.push(s);
            }
            let voff = self.vals.len();
            self.vals.extend(
                r[20..]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b)),
            );
            self.recs.push(Rec { lo, hi, off: voff });
            off += size;
        }
        self.buf = buf;
        self.buf.drain(..off);
        Ok(out)
    }

    /// Gesammelte Datensätze zu einem Sweep auf gleichmäßigem Raster zusammensetzen.
    fn assemble(&mut self, range: (f64, f64), now: f64) -> Option<Sweep> {
        let recs = std::mem::take(&mut self.recs);
        let vals = std::mem::take(&mut self.vals);
        let nb = (self.rec_len - 16) / 4;
        let first = recs.first()?;
        let df = (first.hi - first.lo) as f64 / nb as f64;
        if df <= 0.0 {
            return None;
        }
        let f0 = recs.iter().map(|r| r.lo).min()? as f64;
        let f1 = recs.iter().map(|r| r.hi).max()? as f64;
        let n = ((f1 - f0) / df).round() as usize;
        let mut p = vec![f32::NAN; n];
        for r in &recs {
            let k0 = ((r.lo as f64 - f0) / df).round() as usize;
            for (j, &v) in vals[r.off..r.off + nb].iter().enumerate() {
                if let Some(x) = p.get_mut(k0 + j) {
                    *x = v;
                }
            }
        }
        // Puffer wiederverwenden
        self.recs = recs;
        self.recs.clear();
        self.vals = vals;
        self.vals.clear();
        Some(Sweep {
            f0_mhz: (f0 + df / 2.0) / 1e6,
            df_mhz: df / 1e6,
            power_db: p,
            f_lo: range.0,
            f_hi: range.1,
            timestamp: now,
            duration: 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(lo_mhz: u64, hi_mhz: u64, vals: &[f32]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&((16 + 4 * vals.len()) as u32).to_le_bytes());
        v.extend_from_slice(&(lo_mhz * 1_000_000).to_le_bytes());
        v.extend_from_slice(&(hi_mhz * 1_000_000).to_le_bytes());
        for x in vals {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v
    }

    /// Zwei Sweeps 2400–2420 MHz, verschränkt wie hackrf_sweep (2400, 2410, 2405, 2415)
    fn stream() -> Vec<u8> {
        let mut d = Vec::new();
        for s in 0..2 {
            let b = -80.0 + s as f32;
            d.extend(rec(2400, 2405, &[b, b + 1.0]));
            d.extend(rec(2410, 2415, &[b + 4.0, b + 5.0]));
            d.extend(rec(2405, 2410, &[b + 2.0, b + 3.0]));
            d.extend(rec(2415, 2420, &[b + 6.0, b + 7.0]));
        }
        d.extend(rec(2400, 2405, &[0.0, 0.0])); // Beginn des dritten → zweiter wird fertig
        d
    }

    #[test]
    fn interleaved_records_form_sweeps() {
        let mut p = SweepParser::default();
        let mut out = Vec::new();
        for c in stream().chunks(13) {
            out.extend(p.feed(c, (2400.0, 2420.0), 1.0).unwrap());
        }
        assert_eq!(out.len(), 2);
        let s = &out[0];
        assert_eq!(s.len(), 8);
        assert!((s.df_mhz - 2.5).abs() < 1e-9);
        assert!((s.f0_mhz - 2401.25).abs() < 1e-9);
        assert_eq!(
            s.power_db,
            vec![-80.0, -79.0, -78.0, -77.0, -76.0, -75.0, -74.0, -73.0]
        );
        assert_eq!(out[1].power_db[0], -79.0);
    }

    #[test]
    fn gap_becomes_nan() {
        let mut d = rec(2400, 2405, &[1.0]);
        d.extend(rec(2410, 2415, &[3.0]));
        d.extend(rec(2400, 2405, &[1.0]));
        let mut p = SweepParser::default();
        let out = p.feed(&d, (2400.0, 2415.0), 0.0).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 3);
        assert!(out[0].power_db[1].is_nan());
    }

    #[test]
    fn bad_length_rejected() {
        let mut p = SweepParser::default();
        assert!(p.feed(&[3, 0, 0, 0, 1, 2], (0.0, 1.0), 0.0).is_err());
    }

    #[test]
    fn args() {
        let s = HackrfSettings {
            lna_db: 30,
            vga_db: 21,
            serial: " abc ".into(),
            ..Default::default()
        };
        let a = s.args(2400.0, 2410.5);
        let j = a.join(" ");
        assert!(j.contains("-f 2400:2420"), "{j}"); // mindestens 20 MHz
        assert!(
            j.contains("-l 24") && j.contains("-g 20") && j.ends_with("-d abc"),
            "{j}"
        );
        assert!(j.starts_with("-n -B"));
    }
}
