use nd_types::*;

use crate::{F, poseidon};

pub const ACTION_FIELDS: usize = 8;

pub const FRONTEND_TAG: u64 = 0x5052_4f4f_4642_4645;
pub const ORACLE_TAG: u64 = 0x4e44_4f52_4143_4c45;

fn f(x: u64) -> F {
    F::from(x)
}

fn side(s: Side) -> u64 {
    match s {
        Side::Bid => 0,
        Side::Ask => 1,
    }
}

fn tif(t: TimeInForce) -> u64 {
    match t {
        TimeInForce::Gtc => 0,
        TimeInForce::Ioc => 1,
        TimeInForce::Fok => 2,
        TimeInForce::PostOnly => 3,
    }
}

fn kind_stp(o: &NewOrder) -> u64 {
    let (k, s) = (o.kind, o.stp);
    let k = match k {
        OrderKind::Limit => 0,
        OrderKind::Rpi => 1,
        OrderKind::Market => 2,
    };
    let s = match s {
        StpMode::CancelMaker => 0,
        StpMode::CancelTaker => 1,
        StpMode::CancelBoth => 2,
    };
    k * 4 + s + if o.reduce_only { 16 } else { 0 }
}

pub fn action_fields(a: &Action) -> [F; ACTION_FIELDS] {
    let z = 0u64;
    let v: [u64; ACTION_FIELDS] = match a {
        Action::Place(o) => [
            1,
            o.market as u64,
            side(o.side),
            o.price,
            o.qty,
            tif(o.tif),
            kind_stp(o),
            o.client_id,
        ],
        Action::Cancel { market, order_id } => [2, *market as u64, *order_id, z, z, z, z, z],
        Action::CancelByClientId { market, client_id } => [3, *market as u64, *client_id, z, z, z, z, z],
        Action::CancelAll { market } => [4, market.map_or(0, |m| m as u64 + 1), z, z, z, z, z, z],
        Action::Amend {
            market,
            order_id,
            price,
            qty,
        } => [5, *market as u64, *order_id, *price, *qty, z, z, z],
        Action::SetMmp { market, config } => match config {
            Some(c) => [
                6,
                *market as u64,
                1,
                c.window_ms as u64,
                c.qty_limit,
                c.fill_limit as u64 | (c.freeze_ms as u64) << 32,
                c.notional_limit,
                c.delta_limit,
            ],
            None => [6, *market as u64, 0, z, z, z, z, z],
        },
        Action::ResetMmp { market } => [7, *market as u64, z, z, z, z, z, z],
        Action::DeadMan { timeout_ms } => [8, timeout_ms.map_or(0, |t| t as u64 + 1), z, z, z, z, z, z],
        Action::SetLadder(l) => [
            9 | (l.market as u64) << 8 | (l.levels as u64) << 24 | (l.slot as u64) << 32,
            l.bid_top,
            l.ask_top,
            l.step,
            l.size,
            l.rpi_bid,
            l.rpi_ask,
            l.rpi_size,
        ],
        Action::ClearLadder { market } => [10, *market as u64, z, z, z, z, z, z],
        Action::PlaceTrigger {
            order: o,
            trigger_price,
            above,
        } => [
            11 | (o.market as u64) << 8 | side(o.side) << 24 | (*above as u64) << 25 | tif(o.tif) << 26,
            o.price,
            o.qty,
            kind_stp(o),
            o.client_id,
            *trigger_price,
            z,
            z,
        ],
        Action::CancelTrigger { market, order_id } => [12, *market as u64, *order_id, z, z, z, z, z],
        Action::SetLeverage {
            market,
            leverage,
            isolated,
        } => [13, *market as u64, *leverage as u64, *isolated as u64, z, z, z, z],
        Action::PoolDeposit { amount } => [14, *amount, z, z, z, z, z, z],
        Action::PoolRedeem { shares } => [15, *shares, z, z, z, z, z, z],
        Action::VaultCreate { params } => {
            let name_lo = u128::from_be_bytes(params.name[16..32].try_into().expect("16"));
            let name_hi = u128::from_be_bytes(params.name[0..16].try_into().expect("16"));
            let markets_h = match &params.allowed_markets {
                MarketSet::All => F::from(0u64),
                MarketSet::Only(ms) => {
                    let mut h = F::from(1u64);
                    for &m in ms {
                        h = poseidon::hash(&[h, f(m as u64)]);
                    }
                    h
                }
            };
            let packed = (params.perf_fee_bps as u64)
                | ((params.min_operator_share_bps as u64) << 16)
                | ((params.max_leverage as u64) << 32)
                | ((params.drawdown_brake_bps as u64) << 40);
            return [
                f(16),
                F::from(name_hi),
                F::from(name_lo),
                f(params.lockup_ms),
                f(packed),
                f(params.max_tvl),
                markets_h,
                f(z),
            ];
        }
        Action::VaultDeposit { vault, amount } => [17, *vault as u64, *amount, z, z, z, z, z],
        Action::VaultRequestRedeem { vault, shares } => [18, *vault as u64, *shares, z, z, z, z, z],
        Action::VaultCancelRedeem { vault, request } => [19, *vault as u64, *request, z, z, z, z, z],
        Action::VaultSetParams {
            vault,
            max_tvl,
            drawdown_brake_bps,
        } => [
            20,
            *vault as u64,
            max_tvl.is_some() as u64,
            max_tvl.unwrap_or(0),
            drawdown_brake_bps.is_some() as u64,
            drawdown_brake_bps.unwrap_or(0) as u64,
            z,
            z,
        ],
        Action::VaultRebalance {
            vault,
            from,
            to,
            amount,
        } => [21, *vault as u64, *from as u64, *to as u64, *amount, z, z, z],
    };
    v.map(f)
}

pub fn tx_hash(body: &TxBody) -> F {
    let mut h = poseidon::hash(&[
        f(body.account as u64),
        f(body.key_slot as u64),
        f(body.nonce),
        f(body.actions.len() as u64),
    ]);
    for a in &body.actions {
        let af = action_fields(a);
        let input = [h, af[0], af[1], af[2], af[3], af[4], af[5], af[6], af[7]];
        h = poseidon::hash(&input);
    }
    h
}

pub fn price_batch_hash(b: &nd_types::PriceBatch) -> F {
    let mut h = poseidon::hash(&[f(ORACLE_TAG), F::from(b.timestamp_ms), F::from(b.prices.len() as u64)]);
    for p in &b.prices {
        h = poseidon::hash(&[h, F::from(p.market as u64), F::from(p.price)]);
    }
    h
}

pub fn frontend_message(tx_hash: F) -> F {
    poseidon::hash(&[f(FRONTEND_TAG), tx_hash])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(nonce: u64, price: u64) -> TxBody {
        let o = NewOrder {
            market: 1,
            side: Side::Bid,
            price,
            qty: 5,
            tif: TimeInForce::PostOnly,
            kind: OrderKind::Limit,
            stp: StpMode::CancelMaker,
            client_id: 0,
            reduce_only: false,
        };
        TxBody {
            account: 3,
            key_slot: 0,
            nonce,
            actions: vec![Action::Place(o), Action::DeadMan { timeout_ms: Some(10) }],
        }
    }

    #[test]
    fn every_field_changes_the_hash() {
        let h = tx_hash(&body(1, 100));
        assert_ne!(h, tx_hash(&body(2, 100)));
        assert_ne!(h, tx_hash(&body(1, 101)));
        let mut b = body(1, 100);
        b.actions.pop();
        assert_ne!(h, tx_hash(&b));
        assert_ne!(
            action_fields(&Action::DeadMan { timeout_ms: None }),
            action_fields(&Action::DeadMan { timeout_ms: Some(0) })
        );
        assert_ne!(frontend_message(h), h);
    }
}
