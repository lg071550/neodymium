pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Self((z ^ (z >> 31)) | 1)
    }

    pub fn from_clock() -> Self {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        Self::new(t ^ ((std::process::id() as u64) << 32))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    pub fn int(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next_u64() % (hi.max(lo) - lo + 1)
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    pub fn normal(&mut self) -> f64 {
        let u = (1.0 - self.unit()).max(f64::MIN_POSITIVE);
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }

    pub fn lognormal(&mut self, median: f64, sigma: f64) -> f64 {
        median * (sigma * self.normal()).exp()
    }

    pub fn exponential(&mut self, mean: f64) -> f64 {
        -mean * (1.0 - self.unit()).max(f64::MIN_POSITIVE).ln()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distributions_have_the_right_shape() {
        let mut r = Rng::new(7);
        let n = 20_000;
        let mut logs: Vec<f64> = (0..n).map(|_| r.lognormal(20.0, 1.25)).collect();
        logs.sort_by(f64::total_cmp);
        let median = logs[n / 2];
        assert!((17.0..23.0).contains(&median), "median {median}");
        let big = logs.iter().filter(|x| **x >= 300.0).count() as f64 / n as f64;
        assert!((0.005..0.03).contains(&big), "tail {big}");
        let mean: f64 = (0..n).map(|_| r.exponential(1.5)).sum::<f64>() / n as f64;
        assert!((1.4..1.6).contains(&mean), "mean {mean}");
        assert!((0..n).all(|_| (3..=5).contains(&r.int(3, 5)) && (0.0..1.0).contains(&r.unit())));
        let heads = (0..n).filter(|_| r.chance(0.7)).count() as f64 / n as f64;
        assert!((0.68..0.72).contains(&heads));
    }
}
