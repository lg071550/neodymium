use nd_mm::pool::{Form, LAYERS, Quote, Shape, Tuning, ladders, mmp_config, profile, shape_at};
use nd_types::*;

const MARKETS: &[(MarketId, &str, &str, u64)] = &[
    (1, "BTC", "crypto", 600_000),
    (2, "ETH", "crypto", 170_000),
    (3, "SOL", "crypto", 71_700),
    (5, "XRP", "crypto", 95_265),
    (6, "DOGE", "crypto", 56_575),
    (10, "HYPE", "crypto", 64_200),
    (12, "NVDA", "equity", 16_320),
    (21, "XAU", "commodity", 363_360),
];
const BANDS_BPS: [f64; 6] = [2.0, 5.0, 10.0, 25.0, 50.0, 100.0];

fn usd_per_lot(price: u64) -> f64 {
    price as f64 * 1e-4
}

fn quote(s: &Shape, t: &Tuning, mark: u64, sigma_bps: f64) -> Quote {
    let bps = |b: f64| b / 1e4 * mark as f64 / s.unit as f64;
    let floor = bps(t.min_half_bps).ceil().max(2.0);
    let h = (t.half_sigma_k * sigma_bps * t.horizon_s.sqrt()).max(t.min_half_bps);
    let half = bps(h).ceil().clamp(floor, bps(50.0).max(floor)) as u64;
    Quote::symmetric(mark as i64, half)
}

fn side(specs: &[LadderSpec], bid: bool) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for s in specs {
        let top = if bid { s.bid_top } else { s.ask_top };
        if top == 0 {
            continue;
        }
        for l in 0..s.levels as u64 {
            out.push((if bid { top - l * s.step } else { top + l * s.step }, s.size));
        }
    }
    out
}

fn within(levels: &[(u64, u64)], mark: u64, bps: f64) -> u64 {
    let d = mark as f64 * bps / 1e4;
    levels
        .iter()
        .filter(|(p, _)| (*p as f64 - mark as f64).abs() <= d)
        .map(|x| x.1)
        .sum()
}

fn total(levels: &[(u64, u64)]) -> u64 {
    levels.iter().map(|x| x.1).sum()
}

fn k(usd: f64) -> String {
    if usd >= 1e6 {
        format!("{:.2}M", usd / 1e6)
    } else {
        format!("{:.0}k", usd / 1e3)
    }
}

fn main() {
    let args: Vec<f64> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let equity = args.first().copied().unwrap_or(3_000_000.0);
    let risk = args.get(1).copied().unwrap_or(1.0);
    let sigma = args.get(2).copied().unwrap_or(1.5);
    let t = Tuning::default();
    let forms = LAYERS.map(|l| Form {
        jitter: 1.0,
        bid_offset: (l.offset.0 + l.offset.1) / 2,
        ask_offset: (l.offset.0 + l.offset.1) / 2,
    });
    println!(
        "pool equity ${equity:.0}, risk x{risk}, sigma {sigma} bps/s^0.5. One side of a flat book in USD \
         (the other mirrors it);\n'tradable' is what fills before MMP; 'grow @60%/@100%' is the side that adds \
         to inventory once the pool holds 60% / all of its limit;\n'reduce @100%' is the side that unwinds \
         it at the limit.\n"
    );
    print!("{:<5} {:>7} {:>8} {:>8}", "mkt", "spread", "max inv", "MMP");
    for b in BANDS_BPS {
        print!(" {:>7}", format!("<{b}bp"));
    }
    println!(
        " {:>8} {:>8} {:>9} {:>9} {:>12}",
        "visible", "tradable", "grow @60%", "@100%", "reduce @100%"
    );
    for &(m, name, class, price) in MARKETS {
        let p = profile(m, class);
        let s = shape_at(m, price, p, p.weight * risk * equity);
        let upl = usd_per_lot(price);
        let q = quote(&s, &t, price, sigma);
        let flat = ladders(s, 0, forms, price, q);
        let (asks, bids) = (side(&flat, false), side(&flat, true));
        let best_ask = asks.iter().map(|x| x.0).min().unwrap_or(0);
        let best_bid = bids.iter().map(|x| x.0).max().unwrap_or(0);
        let trip = mmp_config(&s).delta_limit;
        print!(
            "{:<5} {:>6.2}b {:>8} {:>8}",
            name,
            (best_ask - best_bid) as f64 / price as f64 * 1e4,
            k(s.max_inventory as f64 * upl),
            k(trip as f64 * upl)
        );
        for b in BANDS_BPS {
            print!(" {:>7}", k(within(&asks, price, b) as f64 * upl));
        }
        let visible = total(&asks);
        let half = total(&side(&ladders(s, s.max_inventory * 3 / 5, forms, price, q), true));
        let at_limit = ladders(s, s.max_inventory, forms, price, q);
        let (full, unwind) = (total(&side(&at_limit, true)), total(&side(&at_limit, false)));
        println!(
            " {:>8} {:>8} {:>9} {:>9} {:>12}",
            k(visible as f64 * upl),
            k(visible.min(trip) as f64 * upl),
            k(half as f64 * upl),
            k(full as f64 * upl),
            k(unwind as f64 * upl)
        );
    }
}
