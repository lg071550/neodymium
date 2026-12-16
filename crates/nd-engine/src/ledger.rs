use nd_types::*;

use crate::records::{Ledger, Position};
use crate::store::Store;

pub fn credit(l: &mut Ledger, x: i64) {
    l.collateral = l.collateral.saturating_add(x);
}

pub fn deposit(l: &mut Ledger, d: i64) {
    l.collateral = l.collateral.saturating_add(d);
}

pub fn apply_fill(l: &mut Ledger, market: MarketId, delta: i64, price: Price, qptl: u64, funding_index: i128) -> i64 {
    let unit = price as i128 * qptl as i128;
    let i = match l.positions.binary_search_by_key(&market, |p| p.market) {
        Ok(i) => i,
        Err(i) => {
            l.positions.insert(i, Position::new(market, funding_index));
            i
        }
    };
    let p = &mut l.positions[i];
    let (size, delta) = (p.size as i128, delta as i128);
    let mut realized = 0i128;
    let mut open = delta;
    if size != 0 && (size > 0) != (delta > 0) {
        let closed = size.abs().min(delta.abs());
        let removed = (p.entry_notional as i128 * closed).div_euclid(size.abs());
        realized = size.signum() * closed * unit - removed;
        p.entry_notional = clamp(p.entry_notional as i128 - removed);
        p.size = clamp(size - size.signum() * closed);
        open = delta + size.signum() * closed;
    }
    if open != 0 {
        p.entry_notional = clamp(p.entry_notional as i128 + open * unit);
        p.size = clamp(p.size as i128 + open);
    }
    if p.size == 0 {
        debug_assert_eq!(p.entry_notional, 0, "a flat position has no cost");
        l.positions.remove(i);
    }
    clamp(realized)
}

fn clamp(x: i128) -> i64 {
    x.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

impl Ledger {
    pub fn cash(&self) -> i128 {
        self.collateral as i128 - self.positions.iter().map(|p| p.entry_notional as i128).sum::<i128>()
    }

    pub fn equity(&self, mark: impl Fn(MarketId) -> Option<(Price, u64)>) -> i128 {
        let mut e = self.collateral as i128;
        for p in &self.positions {
            if let Some((px, qptl)) = mark(p.market) {
                e += p.size as i128 * px as i128 * qptl as i128 - p.entry_notional as i128;
            }
        }
        e
    }
}

pub fn all_account_ids(next_account: AccountId) -> Vec<AccountId> {
    let mut ids: Vec<AccountId> = (0..next_account).collect();
    for reserved in [
        NLPV_CRYPTO_ACCOUNT,
        NLPV_TRADFI_ACCOUNT,
        NLPV_LIQUIDATOR_ACCOUNT,
        INSURANCE_ACCOUNT,
    ] {
        if reserved >= next_account {
            ids.push(reserved);
        }
    }
    ids
}

pub fn check_invariants<S: Store>(store: &mut S) -> Result<(), String> {
    let (n, next_vault, vault_total, markets) = {
        let g = store.globals();
        (g.next_account, g.next_vault, g.vault_total, g.markets.clone())
    };
    let mut marks: std::collections::BTreeMap<MarketId, (Price, u64)> = Default::default();
    let mut pots: i128 = 0;
    for &m in &markets {
        if let Some(mk) = store.market(m) {
            pots += mk.funding_pot as i128;
            let px = if mk.mark > 0 { mk.mark } else { 1 };
            marks.insert(m, (px, mk.config.quote_per_tick_lot));
        }
    }
    let account_ids = all_account_ids(n);
    let (mut cash, mut equity_sum) = (0i128, 0i128);
    let mut net: std::collections::BTreeMap<MarketId, i128> = Default::default();
    for &a in &account_ids {
        let Some(l) = store.ledger(a) else { continue };
        if a == INSURANCE_ACCOUNT && !l.positions.is_empty() {
            return Err("INSURANCE_ACCOUNT must never hold open positions".into());
        }
        cash += l.cash();
        equity_sum += l.equity(|m| marks.get(&m).copied());
        for p in &l.positions {
            *net.entry(p.market).or_default() += p.size as i128;
        }
    }
    if cash + pots != vault_total as i128 {
        return Err(format!("cash {cash} + funding pots {pots} != vault {vault_total}"));
    }
    if equity_sum != vault_total as i128 - pots {
        return Err(format!(
            "equity sum {equity_sum} != vault {vault_total} - funding pots {pots}"
        ));
    }
    if let Some((m, s)) = net.iter().find(|(_, s)| **s != 0) {
        return Err(format!("market {m}: positions net to {s}"));
    }
    for v in 0..next_vault {
        let Some(vr) = store.vault(v).cloned() else { continue };
        let mut holder_shares: u128 = vr.protocol_shares as u128;
        let mut holder_queued: u128 = 0;
        for &a in &account_ids {
            if let Some(h) = store.holder(v, a) {
                holder_shares += h.total_shares() as u128;
                holder_queued += h.queued_shares as u128;
            }
        }
        let queue_sum: u128 = vr.queue.iter().map(|r| r.shares as u128).sum();
        if holder_shares != vr.total_shares as u128 {
            return Err(format!(
                "vault {v}: shares {holder_shares} (protocol {} included) != total {}",
                vr.protocol_shares, vr.total_shares
            ));
        }
        if holder_queued != vr.pending_redeem_shares as u128 || queue_sum != vr.pending_redeem_shares as u128 {
            return Err(format!(
                "vault {v}: queued mismatch holder={holder_queued} queue={queue_sum} pending={}",
                vr.pending_redeem_shares
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(l: &mut Ledger, delta: i64, px: Price) -> i64 {
        let r = apply_fill(l, 1, delta, px, 1, 0);
        credit(l, r);
        r
    }

    #[test]
    fn realized_pnl_and_flips() {
        let mut l = Ledger::new([0; 20]);
        deposit(&mut l, 1_000);
        assert_eq!(fill(&mut l, 3, 100), 0);
        assert_eq!(fill(&mut l, 2, 110), 0);
        assert_eq!(l.positions[0].entry_notional, 520);
        assert_eq!(fill(&mut l, -4, 120), 64);
        assert_eq!((l.positions[0].size, l.positions[0].entry_notional), (1, 104));
        assert_eq!(fill(&mut l, -3, 90), -14);
        assert_eq!((l.positions[0].size, l.positions[0].entry_notional), (-2, -180));
        assert_eq!(fill(&mut l, 2, 100), -20);
        assert!(l.positions.is_empty());
        assert_eq!(l.collateral, 1_000 + 64 - 14 - 20);
        assert_eq!(l.cash(), l.collateral as i128);
    }
}
