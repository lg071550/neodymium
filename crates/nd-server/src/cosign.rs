use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use nd_engine::records::RETAIL_WINDOWS_MS;
use nd_engine::window::BucketWindow;
use nd_types::*;

use crate::setup::Signer;

pub const MAX_LOTS: Qty = 1_000_000;

pub const MAX_NOTIONAL_USD: u64 = 250_000;

pub const RETAIL_LIMITS: [u32; 4] = [5, 60, 600, 3_000];

const MAX_IPS: usize = 16_384;

#[derive(Clone, Debug)]
pub struct Limits {
    pub per_account: [u32; 4],
    pub per_ip: [u32; 4],
    pub max_lots: Qty,
    pub max_notional_usd: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_account: RETAIL_LIMITS,
            per_ip: RETAIL_LIMITS,
            max_lots: MAX_LOTS,
            max_notional_usd: MAX_NOTIONAL_USD,
        }
    }
}

pub fn parse_limits(s: &str) -> Result<[u32; 4], String> {
    let v: Vec<u32> = s
        .split(',')
        .map(|x| x.trim().parse::<u32>())
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{s}: {e}"))?;
    v.try_into()
        .map_err(|_| format!("{s}: give four limits (per second, minute, hour, day)"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Invalid(String),

    Limited(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Invalid(s) | Refusal::Limited(s) => f.write_str(s),
        }
    }
}

struct Windows {
    w: [BucketWindow; 4],
    last: Tick,
}

impl Windows {
    fn new() -> Self {
        Self {
            w: RETAIL_WINDOWS_MS.map(BucketWindow::new),
            last: 0,
        }
    }

    fn over(&self, now: Tick, orders: u64, limits: &[u32; 4]) -> Option<usize> {
        (0..4).find(|&i| self.w[i].totals(now).0.saturating_add(orders) > limits[i] as u64)
    }

    fn add(&mut self, now: Tick, orders: u64) {
        for w in &mut self.w {
            w.add(now, orders);
        }
        self.last = self.last.max(now);
    }
}

#[derive(Default)]
struct State {
    accounts: HashMap<AccountId, Windows>,
    ips: HashMap<IpAddr, Windows>,
    calls: u64,
}

impl State {
    fn prune(&mut self, now: Tick) {
        let day = RETAIL_WINDOWS_MS[3];
        self.accounts.retain(|_, w| now.saturating_sub(w.last) <= day);
        self.ips.retain(|_, w| now.saturating_sub(w.last) <= day);
        if self.ips.len() > MAX_IPS {
            let mut by_age: Vec<(Tick, IpAddr)> = self.ips.iter().map(|(ip, w)| (w.last, *ip)).collect();
            by_age.sort_unstable();
            for (_, ip) in by_age.iter().take(self.ips.len() - MAX_IPS * 3 / 4) {
                self.ips.remove(ip);
            }
        }
    }
}

const WINDOW_NAMES: [&str; 4] = ["second", "minute", "hour", "day"];

pub fn client_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
        v4 => v4,
    }
}

fn decode(body: &[u8]) -> Result<SignedTx, Refusal> {
    let tx: SignedTx = borsh::from_slice(body).map_err(|e| Refusal::Invalid(format!("not a transaction: {e}")))?;
    if borsh::to_vec(&tx).ok().as_deref() != Some(body) {
        return Err(Refusal::Invalid("non-canonical encoding".into()));
    }
    Ok(tx)
}

pub type Marks = Arc<dyn Fn(MarketId) -> Option<Price> + Send + Sync>;

pub fn check_tx(tx: &SignedTx, limits: &Limits, mark: &dyn Fn(MarketId) -> Option<Price>) -> Result<(), Refusal> {
    if classify(&tx.body.actions) != Ok(TxClass::Taker) {
        return Err(Refusal::Invalid("only taker orders are Retail".into()));
    }
    if tx.body.account >= RESERVED_ACCOUNT_START {
        return Err(Refusal::Invalid("system accounts are not Retail".into()));
    }
    let mut micro_usd: u128 = 0;
    for a in &tx.body.actions {
        let Action::Place(o) = a else { continue };
        if o.qty > limits.max_lots {
            return Err(Refusal::Invalid("order too large for the Retail class".into()));
        }
        let listing =
            crate::setup::listing(o.market).ok_or_else(|| Refusal::Invalid(format!("unknown market {}", o.market)))?;
        let qptl = crate::setup::market_config(listing).quote_per_tick_lot as u128;
        let mark = mark(o.market)
            .filter(|&p| p > 0)
            .ok_or_else(|| Refusal::Invalid(format!("no live price for market {}", o.market)))?
            as u128;
        let price = match o.kind {
            OrderKind::Market => mark * (10_000 + o.price as u128) / 10_000,
            OrderKind::Limit | OrderKind::Rpi => (o.price as u128).max(mark),
        };
        micro_usd = micro_usd.saturating_add(price * o.qty as u128 * qptl);
    }
    if micro_usd > limits.max_notional_usd as u128 * 1_000_000 {
        return Err(Refusal::Invalid(format!(
            "notional above the Retail cap of ${}",
            limits.max_notional_usd
        )));
    }
    Ok(())
}

pub struct Cosigner {
    key: Arc<dyn Signer>,
    pub limits: Limits,
    marks: Marks,
    state: Mutex<State>,
}

impl Cosigner {
    pub fn new(key: Arc<dyn Signer>, limits: Limits, marks: Marks) -> Self {
        Self {
            key,
            limits,
            marks,
            state: Mutex::new(State::default()),
        }
    }

    pub fn pubkey(&self) -> PubKey {
        self.key.pubkey()
    }

    pub fn cosign(&self, body: &[u8], ip: IpAddr, now: Tick) -> Result<FrontendSig, Refusal> {
        let tx = decode(body)?;
        check_tx(&tx, &self.limits, &*self.marks)?;
        let orders = tx.body.actions.len() as u64;
        let ip = client_key(ip);
        {
            let mut st = self.state.lock().map_err(|_| Refusal::Limited("busy".into()))?;
            st.calls += 1;
            if st.calls.is_multiple_of(1_024) || st.ips.len() > MAX_IPS {
                st.prune(now);
            }
            let limited = |who: &str, i: usize, limit: u32| {
                Refusal::Limited(format!(
                    "Retail limit reached for this {who}: {limit} orders per {}",
                    WINDOW_NAMES[i]
                ))
            };
            let fresh = Windows::new();
            let by_ip = st.ips.get(&ip).unwrap_or(&fresh);
            if let Some(i) = by_ip.over(now, orders, &self.limits.per_ip) {
                return Err(limited("client", i, self.limits.per_ip[i]));
            }
            let by_account = st.accounts.get(&tx.body.account).unwrap_or(&fresh);
            if let Some(i) = by_account.over(now, orders, &self.limits.per_account) {
                return Err(limited("account", i, self.limits.per_account[i]));
            }
            st.ips.entry(ip).or_insert_with(Windows::new).add(now, orders);
            st.accounts
                .entry(tx.body.account)
                .or_insert_with(Windows::new)
                .add(now, orders);
        }
        let msg = nd_zk::txhash::frontend_message(nd_zk::txhash::tx_hash(&tx.body));
        Ok(FrontendSig {
            key: self.key.pubkey(),
            sig: self.key.sign(msg),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nd_zk::eddsa::SecretKey;

    fn order(market: MarketId, side: Side, price: Price, qty: Qty) -> Action {
        Action::Place(NewOrder {
            market,
            side,
            price,
            qty,
            tif: TimeInForce::Ioc,
            kind: OrderKind::Limit,
            stp: StpMode::CancelTaker,
            client_id: 0,
            reduce_only: false,
        })
    }

    fn tx(account: AccountId, nonce: u64, actions: Vec<Action>) -> Vec<u8> {
        let body = TxBody {
            account,
            key_slot: 0,
            nonce,
            actions,
        };
        let sig = SecretKey::from_seed(b"user")
            .sign(nd_zk::txhash::tx_hash(&body))
            .to_bytes();
        borsh::to_vec(&SignedTx {
            body,
            sig,
            frontend: None,
        })
        .unwrap()
    }

    fn start_marks() -> Marks {
        Arc::new(|m| crate::setup::listing(m).map(|l| l.start))
    }

    fn cosigner() -> Cosigner {
        Cosigner::new(
            Arc::new(SecretKey::from_seed(b"frontend")),
            Limits::default(),
            start_marks(),
        )
    }

    const BTC: MarketId = crate::setup::BTC;
    const ETH_PRICE: Price = 170_000;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn a_signature_verifies_as_the_engine_checks_it() {
        let c = cosigner();
        let body = tx(5, 1, vec![order(2, Side::Bid, ETH_PRICE, 10)]);
        let fe = c.cosign(&body, ip("1.2.3.4"), 1_000_000).unwrap();
        let t: SignedTx = borsh::from_slice(&body).unwrap();
        assert_eq!(fe.key, SecretKey::from_seed(b"frontend").pubkey());
        let msg = nd_zk::txhash::frontend_message(nd_zk::txhash::tx_hash(&t.body));
        assert!(nd_zk::eddsa::verify_bytes(&fe.key, msg, &fe.sig));
    }

    #[test]
    fn makers_oversized_and_over_notional_orders_are_refused() {
        let c = cosigner();
        let now = 1_000_000;
        let mut post = order(2, Side::Bid, ETH_PRICE, 10);
        if let Action::Place(o) = &mut post {
            o.tif = TimeInForce::PostOnly;
        }
        assert!(matches!(
            c.cosign(&tx(5, 1, vec![post]), ip("1.2.3.4"), now),
            Err(Refusal::Invalid(_))
        ));
        let big = tx(5, 2, vec![order(2, Side::Bid, ETH_PRICE, MAX_LOTS + 1)]);
        assert!(matches!(c.cosign(&big, ip("1.2.3.4"), now), Err(Refusal::Invalid(_))));

        assert!(
            c.cosign(
                &tx(5, 3, vec![order(2, Side::Bid, ETH_PRICE, 14_000)]),
                ip("1.2.3.4"),
                now
            )
            .is_ok()
        );
        let over = tx(6, 1, vec![order(2, Side::Bid, ETH_PRICE, 15_000)]);
        assert!(matches!(c.cosign(&over, ip("1.2.3.5"), now), Err(Refusal::Invalid(e)) if e.contains("notional")));

        let dump = tx(7, 1, vec![order(2, Side::Ask, 1, 15_000)]);
        assert!(matches!(c.cosign(&dump, ip("1.2.3.6"), now), Err(Refusal::Invalid(_))));

        let split = tx(
            8,
            1,
            vec![
                order(2, Side::Bid, ETH_PRICE, 8_000),
                order(2, Side::Bid, ETH_PRICE, 8_000),
            ],
        );
        assert!(matches!(c.cosign(&split, ip("1.2.3.7"), now), Err(Refusal::Invalid(_))));
        assert!(matches!(
            c.cosign(&tx(9, 1, vec![order(99, Side::Bid, 1, 1)]), ip("1.2.3.8"), now),
            Err(Refusal::Invalid(_))
        ));
        assert!(matches!(
            c.cosign(b"junk", ip("1.2.3.9"), now),
            Err(Refusal::Invalid(_))
        ));
    }

    fn buy(account: AccountId, nonce: u64) -> Vec<u8> {
        tx(account, nonce, vec![order(BTC, Side::Bid, 600_000, 1)])
    }

    #[test]
    fn per_account_limits_follow_the_engine_windows() {
        let c = Cosigner::new(
            Arc::new(SecretKey::from_seed(b"frontend")),
            Limits {
                per_ip: [u32::MAX; 4],
                ..Limits::default()
            },
            start_marks(),
        );
        let t0 = 10_000_000;
        let send = |account, nonce, t| c.cosign(&buy(account, nonce), ip("10.0.0.1"), t);

        for n in 0..5 {
            assert!(send(5, n + 1, t0).is_ok());
        }
        let r = send(5, 6, t0);
        assert!(
            matches!(&r, Err(Refusal::Limited(e)) if e.contains("account") && e.contains("second")),
            "{r:?}"
        );
        assert!(send(6, 1, t0).is_ok(), "another account is unaffected");

        let mut nonce = 10;
        for s in 1..12 {
            for _ in 0..5 {
                nonce += 1;
                assert!(send(5, nonce, t0 + s * 1_200).is_ok(), "second {s}");
            }
        }
        let r = send(5, 999, t0 + 13 * 1_200);
        assert!(matches!(&r, Err(Refusal::Limited(e)) if e.contains("minute")), "{r:?}");
        assert!(
            send(5, 1_000, t0 + 90_000).is_ok(),
            "room again once the minute has passed"
        );
    }

    #[test]
    fn per_ip_limits_cover_many_accounts_from_one_client() {
        let c = cosigner();
        let t0 = 20_000_000;
        for a in 0..5 {
            assert!(c.cosign(&buy(100 + a, 1), ip("192.0.2.1"), t0).is_ok());
        }
        let r = c.cosign(&buy(200, 1), ip("192.0.2.1"), t0);
        assert!(matches!(&r, Err(Refusal::Limited(e)) if e.contains("client")), "{r:?}");

        for a in 0..5 {
            assert!(
                c.cosign(&buy(300 + a, 1), ip(&format!("2001:db8:1:2::{a}")), t0)
                    .is_ok()
            );
        }
        assert!(matches!(
            c.cosign(&buy(400, 1), ip("2001:db8:1:2::ff"), t0),
            Err(Refusal::Limited(_))
        ));
        assert!(c.cosign(&buy(401, 1), ip("2001:db8:1:3::1"), t0).is_ok());

        let six: Vec<Action> = (0..6).map(|_| order(BTC, Side::Bid, 600_000, 1)).collect();
        assert!(matches!(
            c.cosign(&tx(500, 1, six), ip("198.51.100.1"), t0),
            Err(Refusal::Limited(_))
        ));
        for n in 0..5 {
            assert!(c.cosign(&buy(500, 2 + n), ip("198.51.100.1"), t0).is_ok());
        }
    }

    #[test]
    fn the_notional_cap_uses_the_live_mark_and_market_slippage() {
        let limits = Limits::default();
        let at = |p: Price| move |_: MarketId| Some(p);
        let parse = |b: Vec<u8>| borsh::from_slice::<SignedTx>(&b).unwrap();

        let buy = parse(tx(5, 1, vec![order(2, Side::Bid, ETH_PRICE, 14_000)]));
        assert!(check_tx(&buy, &limits, &at(ETH_PRICE)).is_ok());
        assert!(check_tx(&buy, &limits, &at(190_000)).is_err());
        assert!(
            check_tx(&buy, &limits, &|_| None).is_err(),
            "no live price, no signature"
        );

        let mut market = order(2, Side::Bid, 100, 14_000);
        if let Action::Place(o) = &mut market {
            o.kind = OrderKind::Market;
        }
        assert!(check_tx(&parse(tx(5, 2, vec![market.clone()])), &limits, &at(ETH_PRICE)).is_ok());
        if let Action::Place(o) = &mut market {
            o.price = 1_000;
        }
        assert!(check_tx(&parse(tx(5, 3, vec![market])), &limits, &at(ETH_PRICE)).is_err());
    }

    #[test]
    fn limit_lists_parse() {
        assert_eq!(parse_limits("5, 60,600,3000"), Ok([5, 60, 600, 3_000]));
        assert!(parse_limits("5,60").is_err());
        assert!(parse_limits("a,b,c,d").is_err());
    }
}
