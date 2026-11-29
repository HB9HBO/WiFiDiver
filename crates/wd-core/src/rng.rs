//! Kleiner, schneller Zufallsgenerator (xoshiro128+) für Demo-Daten – ohne Abhängigkeiten,
//! damit er auch in WebAssembly ohne Zufallsquelle des Systems läuft.

pub struct Rng {
    s: [u32; 4],
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        // splitmix64 zum Füllen des Zustands
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        let a = next();
        let b = next();
        Self {
            s: [a as u32, (a >> 32) as u32, b as u32, (b >> 32) as u32 | 1],
        }
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let r = self.s[0].wrapping_add(self.s[3]);
        let t = self.s[1] << 9;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(11);
        r
    }

    /// Gleichverteilt in [0, 1)
    #[inline]
    pub fn f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / (1u32 << 24) as f32)
    }

    #[inline]
    pub fn chance(&mut self, p: f32) -> bool {
        self.f32() < p
    }

    #[inline]
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }

    /// Ganzzahl in [0, n)
    #[inline]
    pub fn below(&mut self, n: u32) -> u32 {
        ((self.next_u32() as u64 * n as u64) >> 32) as u32
    }

    /// Näherungsweise normalverteilt (Summe von 4 Gleichverteilten, Varianz angepasst) –
    /// reicht für Rauschen und ist deutlich billiger als Box-Muller.
    #[inline]
    pub fn gauss(&mut self, sigma: f32) -> f32 {
        let s = self.f32() + self.f32() + self.f32() + self.f32() - 2.0;
        s * sigma * 1.732_050_8 // sqrt(3): Varianz von 4 U(0,1) ist 1/3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauss_stats() {
        let mut r = Rng::new(1);
        let n = 200_000;
        let v: Vec<f32> = (0..n).map(|_| r.gauss(2.0)).collect();
        let mean = v.iter().sum::<f32>() / n as f32;
        let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / n as f32;
        assert!(mean.abs() < 0.02, "{mean}");
        assert!((var.sqrt() - 2.0).abs() < 0.03, "{}", var.sqrt());
    }

    #[test]
    fn below_in_range() {
        let mut r = Rng::new(7);
        assert!((0..10_000).all(|_| r.below(79) < 79));
    }
}
