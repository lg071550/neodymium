use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::Tick;

pub const BUCKETS: usize = 10;
const SLOTS: usize = BUCKETS + 1;

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct BucketWindow {
    pub bucket_ticks: u64,
    pub head: u64,
    pub qty: [u64; SLOTS],
    pub count: [u32; SLOTS],
    pub notional: [u64; SLOTS],
    pub delta: [i64; SLOTS],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowTotals {
    pub qty: u64,
    pub count: u32,
    pub notional: u64,
    pub delta: i64,
}

impl BucketWindow {
    pub fn new(window_ticks: u64) -> Self {
        let bucket_ticks = window_ticks.div_ceil(BUCKETS as u64).max(1);
        Self {
            bucket_ticks,
            head: 0,
            qty: [0; SLOTS],
            count: [0; SLOTS],
            notional: [0; SLOTS],
            delta: [0; SLOTS],
        }
    }

    fn slot(idx: u64) -> usize {
        (idx % SLOTS as u64) as usize
    }

    pub fn totals(&self, now: Tick) -> (u64, u32) {
        let current = now / self.bucket_ticks;
        let mut q = 0u64;
        let mut c = 0u32;
        for age in 0..SLOTS as u64 {
            let Some(idx) = self.head.checked_sub(age) else { break };
            if current.saturating_sub(idx) < SLOTS as u64 {
                q = q.saturating_add(self.qty[Self::slot(idx)]);
                c = c.saturating_add(self.count[Self::slot(idx)]);
            }
        }
        (q, c)
    }

    pub fn add(&mut self, now: Tick, qty: u64) {
        self.add_fill(now, qty, 0, 0);
    }

    pub fn add_fill(&mut self, now: Tick, qty: u64, notional: u64, delta: i64) {
        let current = now / self.bucket_ticks;
        if current > self.head {
            let stale = (current - self.head).min(SLOTS as u64);
            for k in 0..stale {
                let s = Self::slot(current - k);
                self.qty[s] = 0;
                self.count[s] = 0;
                self.notional[s] = 0;
                self.delta[s] = 0;
            }
            self.head = current;
        }
        let s = Self::slot(current);
        self.qty[s] = self.qty[s].saturating_add(qty);
        self.count[s] = self.count[s].saturating_add(1);
        self.notional[s] = self.notional[s].saturating_add(notional);
        self.delta[s] = self.delta[s].saturating_add(delta);
    }

    pub fn totals_all(&self, now: Tick) -> WindowTotals {
        let current = now / self.bucket_ticks;
        let mut t = WindowTotals::default();
        for age in 0..SLOTS as u64 {
            let Some(idx) = self.head.checked_sub(age) else { break };
            if current.saturating_sub(idx) < SLOTS as u64 {
                let s = Self::slot(idx);
                t.qty = t.qty.saturating_add(self.qty[s]);
                t.count = t.count.saturating_add(self.count[s]);
                t.notional = t.notional.saturating_add(self.notional[s]);
                t.delta = t.delta.saturating_add(self.delta[s]);
            }
        }
        t
    }

    pub fn clear(&mut self) {
        self.qty = [0; SLOTS];
        self.count = [0; SLOTS];
        self.notional = [0; SLOTS];
        self.delta = [0; SLOTS];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_inside_window_and_forgets_after() {
        let mut w = BucketWindow::new(1_000);
        w.add(50, 5);
        w.add(950, 7);
        assert_eq!(w.totals(990), (12, 2));
        assert_eq!(
            w.totals(1_050),
            (12, 2),
            "overlapping bucket still counts: early, never late"
        );
        assert_eq!(w.totals(1_100), (7, 1));
        assert_eq!(w.totals(2_000), (0, 0));
        w.add(5_000, 1);
        assert_eq!(w.totals(5_000), (1, 1), "old buckets were cleared on wrap");
    }
}
