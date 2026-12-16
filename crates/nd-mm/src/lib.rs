use nd_types::*;

pub mod pool;
pub mod rng;
pub mod ws;

#[derive(Default)]
pub struct ProofWindow {
    through: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    last: Seq,
}

impl ProofWindow {
    pub fn follow(base: &str, paced: bool) -> Self {
        if !paced {
            return Self::default();
        }
        let node = nd_sdk::Node::new(base).with_timeout(std::time::Duration::from_millis(800));
        let through = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let cursor = std::sync::Arc::downgrade(&through);
        std::thread::spawn(move || {
            while let Some(seq) = cursor.upgrade() {
                if let Ok(v) = node.proofs()
                    && let Some(n) = v["proven_seq"].as_u64()
                {
                    seq.store(n, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
        });
        Self {
            through: Some(through),
            last: 0,
        }
    }

    pub fn ready(&self) -> bool {
        self.through
            .as_ref()
            .is_none_or(|s| s.load(std::sync::atomic::Ordering::Relaxed) >= self.last)
    }

    pub fn sent(&mut self, seq: Seq) {
        self.last = self.last.max(seq);
    }
}

#[test]
fn paced_producers_wait_for_their_own_commitment() {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    let mut window = ProofWindow::default();
    window.sent(17);
    assert!(window.ready());
    let cursor = Arc::new(AtomicU64::new(16));
    window.through = Some(cursor.clone());
    window.sent(13);
    assert!(!window.ready());
    cursor.store(17, Ordering::Relaxed);
    assert!(window.ready());
}

#[derive(Clone, Debug)]
pub struct MmConfig {
    pub market: MarketId,
    pub levels: u32,
    pub level_step: u64,
    pub size: Qty,
    pub base_half_spread: f64,
    pub vol_widen: f64,
    pub skew_per_lot: f64,
    pub max_position: i64,
    pub rpi_size: Qty,
    pub requote_ticks: f64,
    pub heartbeat_ms: u64,
    pub dead_man_ms: u32,
    pub mmp: MmpConfig,
    pub ladder: bool,
}

impl MmConfig {
    pub fn default_for(market: MarketId) -> Self {
        Self {
            market,
            levels: 5,
            level_step: 2,
            size: 10,
            base_half_spread: 3.0,
            vol_widen: 0.15,
            skew_per_lot: 0.02,
            max_position: 400,
            rpi_size: 5,
            requote_ticks: 1.0,
            heartbeat_ms: 100,
            dead_man_ms: 300,
            mmp: MmpConfig {
                window_ms: 100,
                qty_limit: 150,
                fill_limit: 0,
                freeze_ms: 50,
                notional_limit: 0,
                delta_limit: 0,
            },
            ladder: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct View {
    pub now: Tick,
    pub fair: f64,
    pub position: i64,
    pub volatility: f64,
}

pub struct MarketMaker {
    pub cfg: MmConfig,
    last_centre: Option<f64>,
    last_quote: Tick,
}

impl MarketMaker {
    pub fn new(cfg: MmConfig) -> Self {
        Self {
            cfg,
            last_centre: None,
            last_quote: 0,
        }
    }

    pub fn setup(&self) -> Vec<Action> {
        vec![Action::SetMmp {
            market: self.cfg.market,
            config: Some(self.cfg.mmp),
        }]
    }

    pub fn on_tick(&mut self, v: &View) -> Option<Vec<Action>> {
        let c = &self.cfg;
        let centre = v.fair - c.skew_per_lot * v.position as f64;
        let moved = self
            .last_centre
            .is_none_or(|last| (centre - last).abs() >= c.requote_ticks);
        let heartbeat = v.now >= self.last_quote + c.heartbeat_ms;
        if !moved && !heartbeat {
            return None;
        }
        self.last_centre = Some(centre);
        self.last_quote = v.now;
        Some(self.quote(centre, v))
    }

    fn quote(&self, centre: f64, v: &View) -> Vec<Action> {
        let c = &self.cfg;
        let hs = (c.base_half_spread + c.vol_widen * v.volatility).max(1.0);
        let best_bid = (centre - hs).floor().max(1.0) as u64;
        let best_ask = ((centre + hs).ceil() as u64).max(best_bid + 2);
        let quote_bids = v.position < c.max_position;
        let quote_asks = v.position > -c.max_position;
        let with_rpi = c.rpi_size > 0 && best_ask - best_bid >= 4;
        if c.ladder {
            let spec = LadderSpec {
                market: c.market,
                bid_top: if quote_bids { best_bid } else { 0 },
                ask_top: if quote_asks { best_ask } else { 0 },
                step: c.level_step,
                levels: c.levels as u16,
                size: c.size,
                rpi_bid: if with_rpi && quote_bids { best_bid + 1 } else { 0 },
                rpi_ask: if with_rpi && quote_asks { best_ask - 1 } else { 0 },
                rpi_size: if with_rpi { c.rpi_size } else { 0 },
                slot: 0,
            };
            if spec.bid_top > 0 && spec.bid_top <= (c.levels as u64 - 1) * c.level_step {
                return vec![Action::DeadMan {
                    timeout_ms: Some(c.dead_man_ms),
                }];
            }
            return vec![
                Action::SetLadder(spec),
                Action::DeadMan {
                    timeout_ms: Some(c.dead_man_ms),
                },
            ];
        }
        let place = |side, price, qty, kind| {
            Action::Place(NewOrder {
                market: c.market,
                side,
                price,
                qty,
                tif: TimeInForce::PostOnly,
                kind,
                stp: StpMode::CancelMaker,
                client_id: 0,
                reduce_only: false,
            })
        };
        let mut a = vec![
            Action::CancelAll { market: Some(c.market) },
            Action::DeadMan {
                timeout_ms: Some(c.dead_man_ms),
            },
        ];
        for l in 0..c.levels as u64 {
            if quote_bids && best_bid > l * c.level_step {
                a.push(place(Side::Bid, best_bid - l * c.level_step, c.size, OrderKind::Limit));
            }
            if quote_asks {
                a.push(place(Side::Ask, best_ask + l * c.level_step, c.size, OrderKind::Limit));
            }
        }
        if with_rpi {
            if quote_bids {
                a.push(place(Side::Bid, best_bid + 1, c.rpi_size, OrderKind::Rpi));
            }
            if quote_asks {
                a.push(place(Side::Ask, best_ask - 1, c.rpi_size, OrderKind::Rpi));
            }
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(fair: f64, position: i64) -> View {
        View {
            now: 1_000,
            fair,
            position,
            volatility: 0.0,
        }
    }

    #[test]
    fn quotes_one_ladder_order_by_default() {
        let mut mm = MarketMaker::new(MmConfig::default_for(1));
        let a = mm.on_tick(&view(1_000.0, 0)).unwrap();
        match &a[0] {
            Action::SetLadder(l) => {
                assert_eq!((l.bid_top, l.ask_top, l.step, l.levels, l.size), (997, 1003, 2, 5, 10));
                assert_eq!((l.rpi_bid, l.rpi_ask, l.rpi_size), (998, 1002, 5));
            }
            other => panic!("expected a ladder, got {other:?}"),
        }
        assert_eq!(a.len(), 2, "ladder plus heartbeat");
    }

    #[test]
    fn quotes_a_symmetric_ladder_with_rpi_inside() {
        let mut mm = MarketMaker::new(MmConfig {
            ladder: false,
            ..MmConfig::default_for(1)
        });
        let a = mm.on_tick(&view(1_000.0, 0)).unwrap();
        let prices = |side, kind| -> Vec<u64> {
            a.iter()
                .filter_map(|x| match x {
                    Action::Place(o) if o.side == side && o.kind == kind => Some(o.price),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(prices(Side::Bid, OrderKind::Limit), vec![997, 995, 993, 991, 989]);
        assert_eq!(prices(Side::Ask, OrderKind::Limit), vec![1003, 1005, 1007, 1009, 1011]);
        assert_eq!(prices(Side::Bid, OrderKind::Rpi), vec![998]);
        assert_eq!(prices(Side::Ask, OrderKind::Rpi), vec![1002]);
        assert_eq!(classify(&a), Ok(TxClass::Maker));
        assert!(a.len() <= MAX_ACTIONS_PER_TX);
    }

    #[test]
    fn skews_against_inventory_and_stops_adding_at_the_limit() {
        let mut mm = MarketMaker::new(MmConfig {
            ladder: false,
            ..MmConfig::default_for(1)
        });
        let long = mm.on_tick(&view(1_000.0, 200)).unwrap();
        let best_ask = long
            .iter()
            .filter_map(|x| match x {
                Action::Place(o) if o.side == Side::Ask && o.kind == OrderKind::Limit => Some(o.price),
                _ => None,
            })
            .min()
            .unwrap();
        assert!(best_ask < 1003, "long inventory lowers the offer to sell it down");
        let mut mm = MarketMaker::new(MmConfig {
            ladder: false,
            ..MmConfig::default_for(1)
        });
        let at_limit = mm.on_tick(&view(1_000.0, 400)).unwrap();
        assert!(
            !at_limit
                .iter()
                .any(|x| matches!(x, Action::Place(o) if o.side == Side::Bid)),
            "no more buying"
        );
    }

    #[test]
    fn requotes_on_movement_or_heartbeat_only() {
        let mut mm = MarketMaker::new(MmConfig::default_for(1));
        assert!(mm.on_tick(&view(1_000.0, 0)).is_some());
        assert!(
            mm.on_tick(&View {
                now: 1_010,
                ..view(1_000.4, 0)
            })
            .is_none()
        );
        assert!(
            mm.on_tick(&View {
                now: 1_020,
                ..view(1_001.2, 0)
            })
            .is_some()
        );
        assert!(
            mm.on_tick(&View {
                now: 1_120,
                ..view(1_001.2, 0)
            })
            .is_some(),
            "heartbeat"
        );
    }
}
