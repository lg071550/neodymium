use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

use nd_types::*;
use serde_json::{Value, json};

use crate::core::{Request, unix_ms};
use crate::market_data::{KEEP_HOURS, KEEP_MINUTES};
use crate::setup::MARKETS;

pub const CACHE: &str = "candle_backfill.json";

const PAGE: usize = 1_500;

const PAUSE: Duration = Duration::from_millis(300);
const RETRY: Duration = Duration::from_secs(60);
const SOURCE: &str =
    "binance usd-m futures klines, prices in ticks: [open time ms, open, high, low, close, volume in lots]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    pub t: Tick,
    pub o: Price,
    pub h: Price,
    pub l: Price,
    pub c: Price,
    pub v: Qty,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Series {
    pub minutes: Vec<Bar>,
    pub hours: Vec<Bar>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Backfill {
    pub markets: BTreeMap<MarketId, Series>,
}

fn merge(old: &mut Vec<Bar>, new: Vec<Bar>, keep: usize) {
    let mut all: BTreeMap<Tick, Bar> = old.drain(..).chain(new).map(|b| (b.t, b)).collect();
    while all.len() > keep {
        all.pop_first();
    }
    *old = all.into_values().collect();
}

impl Backfill {
    fn merge(&mut self, market: MarketId, s: Series) {
        let have = self.markets.entry(market).or_default();
        merge(&mut have.minutes, s.minutes, KEEP_MINUTES as usize);
        merge(&mut have.hours, s.hours, KEEP_HOURS as usize);
    }

    fn bars(&self) -> (usize, usize) {
        self.markets
            .values()
            .fold((0, 0), |(m, h), s| (m + s.minutes.len(), h + s.hours.len()))
    }
}

fn parse_klines(v: &Value, tick_usd: f64, lot: f64) -> Result<Vec<Bar>, String> {
    let rows = v.as_array().ok_or_else(|| {
        format!(
            "not a list of klines: {}",
            v.to_string().chars().take(120).collect::<String>()
        )
    })?;
    let ticks = |x: &Value| {
        crate::feeds::num(x)
            .filter(|p| p.is_finite() && *p > 0.0)
            .map(|p| ((p / tick_usd).round() as Price).max(1))
    };
    let lots = |x: &Value| {
        crate::feeds::num(x)
            .filter(|q| q.is_finite() && *q >= 0.0 && lot > 0.0)
            .map(|q| (q / lot).round() as Qty)
            .unwrap_or(0)
    };
    let mut bars: Vec<Bar> = rows
        .iter()
        .filter_map(|r| {
            let (o, h, l, c) = (ticks(&r[1])?, ticks(&r[2])?, ticks(&r[3])?, ticks(&r[4])?);
            let vol = r.get(5).map(lots).unwrap_or(0);
            Some(Bar {
                t: r[0].as_u64()?,
                o,
                h: h.max(o).max(c),
                l: l.min(o).min(c),
                c,
                v: vol,
            })
        })
        .collect();
    bars.sort_by_key(|b| b.t);
    bars.dedup_by_key(|b| b.t);
    Ok(bars)
}

fn klines(
    agent: &ureq::Agent,
    market: MarketId,
    tick_usd: f64,
    lot: f64,
    interval: &str,
    limit: usize,
    end: Option<Tick>,
) -> Result<Vec<Bar>, String> {
    let symbol = crate::setup::listing(market)
        .and_then(|l| l.binance)
        .ok_or("not listed on Binance")?;
    let mut url = format!("https://fapi.binance.com/fapi/v1/klines?symbol={symbol}&interval={interval}&limit={limit}");
    if let Some(end) = end {
        url.push_str(&format!("&endTime={end}"));
    }
    let v: Value = agent
        .get(&url)
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    parse_klines(&v, tick_usd, lot)
}

fn paged(
    agent: &ureq::Agent,
    market: MarketId,
    tick_usd: f64,
    lot: f64,
    interval: &str,
    keep: usize,
) -> Result<Vec<Bar>, String> {
    let mut bars: Vec<Bar> = Vec::new();
    for _ in 0..keep.div_ceil(PAGE) {
        let end = bars.first().map(|b| b.t - 1);
        let page = klines(agent, market, tick_usd, lot, interval, PAGE, end)?;
        std::thread::sleep(PAUSE);
        let short = page.len() < PAGE;
        merge(&mut bars, page, keep);
        if short {
            break;
        }
    }
    Ok(bars)
}

fn fetch(agent: &ureq::Agent, market: MarketId, tick_usd: f64, lot: f64) -> Result<Series, String> {
    let hours = paged(agent, market, tick_usd, lot, "1h", KEEP_HOURS as usize)?;
    let minutes = paged(agent, market, tick_usd, lot, "1m", KEEP_MINUTES as usize)?;
    if hours.is_empty() || minutes.is_empty() {
        return Err("no klines returned".into());
    }
    Ok(Series { minutes, hours })
}

impl<'de> serde::Deserialize<'de> for Bar {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Row;
        impl<'de> serde::de::Visitor<'de> for Row {
            type Value = Bar;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("[open time ms, open, high, low, close, volume]")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Bar, A::Error> {
                let mut n = [0u64; 6];
                for (i, x) in n.iter_mut().enumerate() {
                    match seq.next_element::<u64>()? {
                        Some(v) => *x = v,
                        None if i == 5 => break,
                        None => return Err(serde::de::Error::invalid_length(i, &self)),
                    }
                }
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(Bar {
                    t: n[0],
                    o: n[1],
                    h: n[2],
                    l: n[3],
                    c: n[4],
                    v: n[5],
                })
            }
        }
        d.deserialize_seq(Row)
    }
}

#[derive(serde::Deserialize)]
struct CachedSeries {
    #[serde(default)]
    minutes: Vec<Bar>,
    #[serde(default)]
    hours: Vec<Bar>,
}

#[derive(serde::Deserialize)]
struct Cached {
    #[serde(default)]
    markets: BTreeMap<String, CachedSeries>,
}

fn tidy(mut bars: Vec<Bar>) -> Vec<Bar> {
    bars.retain(|b| b.o > 0 && b.l > 0);
    bars.sort_by_key(|b| b.t);
    bars.dedup_by_key(|b| b.t);
    bars
}

fn parse(bytes: &[u8]) -> Backfill {
    let mut out = Backfill::default();
    let Ok(file) = serde_json::from_slice::<Cached>(bytes) else {
        return out;
    };
    for (k, s) in file.markets {
        let Ok(market) = k.parse::<MarketId>() else { continue };
        if MARKETS.iter().any(|m| m.id == market) {
            out.markets.insert(
                market,
                Series {
                    minutes: tidy(s.minutes),
                    hours: tidy(s.hours),
                },
            );
        }
    }
    out
}

fn write<W: std::io::Write>(w: &mut W, b: &Backfill) -> std::io::Result<()> {
    fn rows<W: std::io::Write>(w: &mut W, bars: &[Bar]) -> std::io::Result<()> {
        w.write_all(b"[")?;
        for (i, b) in bars.iter().enumerate() {
            if i > 0 {
                w.write_all(b",")?;
            }
            write!(w, "[{},{},{},{},{},{}]", b.t, b.o, b.h, b.l, b.c, b.v)?;
        }
        w.write_all(b"]")
    }
    write!(
        w,
        "{{\"source\":{},\"saved_at\":{},\"markets\":{{",
        json!(SOURCE),
        unix_ms()
    )?;
    for (i, (m, s)) in b.markets.iter().enumerate() {
        if i > 0 {
            w.write_all(b",")?;
        }
        write!(w, "\"{m}\":{{\"minutes\":")?;
        rows(w, &s.minutes)?;
        w.write_all(b",\"hours\":")?;
        rows(w, &s.hours)?;
        w.write_all(b"}")?;
    }
    w.write_all(b"}}")
}

pub fn load(path: &Path) -> Backfill {
    std::fs::read(path).map(|b| parse(&b)).unwrap_or_default()
}

fn save(path: &Path, b: &Backfill) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    write(&mut w, b)?;
    std::io::Write::flush(&mut w)?;
    drop(w);
    std::fs::rename(&tmp, path)
}

pub fn run(dir: PathBuf, tx: Sender<Request>) {
    let path = dir.join(CACHE);
    let mut have = load(&path);
    if !have.markets.is_empty() {
        let (m, h) = have.bars();
        println!(
            "Candle backfill: {m} one-minute and {h} one-hour bars from {}",
            path.display()
        );
        if tx.send(Request::Backfill(Box::new(have.clone()))).is_err() {
            return;
        }
    }
    let agent = crate::feeds::http_agent(Duration::from_secs(10));
    let mut pending: Vec<(MarketId, f64, f64)> = MARKETS
        .iter()
        .filter(|l| l.binance.is_some())
        .map(|l| (l.id, l.tick_usd, l.lot))
        .collect();
    let mut logged = false;
    loop {
        let mut failed = Vec::new();
        let mut errors = Vec::new();
        for &(market, tick_usd, lot) in &pending {
            match fetch(&agent, market, tick_usd, lot) {
                Ok(s) => have.merge(market, s),
                Err(e) => {
                    failed.push((market, tick_usd, lot));
                    errors.push(format!(
                        "{}: {e}",
                        crate::setup::listing(market).map_or("?", |l| l.symbol)
                    ));
                }
            }
        }
        if failed.len() < pending.len() {
            if let Err(e) = save(&path, &have) {
                eprintln!("candle backfill: could not write {}: {e}", path.display());
            }
            if tx.send(Request::Backfill(Box::new(have.clone()))).is_err() {
                return;
            }
        }
        pending = failed;
        if pending.is_empty() {
            let (m, h) = have.bars();
            println!(
                "Candle backfill: index history fetched from Binance futures ({m} one-minute and {h} one-hour bars over {} markets)",
                have.markets.len()
            );
            return;
        }
        if !logged {
            logged = true;
            eprintln!(
                "candle backfill: fetch failed ({}); retrying every {} s",
                errors.join("; "),
                RETRY.as_secs()
            );
        }
        std::thread::sleep(RETRY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn klines_become_bars_in_ticks() {
        let v: Value = serde_json::from_str(
            r#"[[1795320420000,"59482.90","59500.00","59462.20","59470.30","67.807",1795320479999,"4033518.9","2112"],
                [1795320360000,"59470.10","59500.00","59462.30","59483.00","76.888",1795320419999,"4573527.6","2578"],
                [1795320480000,"0","0","0","0","0",1795320539999,"0","0"]]"#,
        )
        .unwrap();
        let bars = parse_klines(&v, 0.1, 0.001).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(
            bars[0],
            Bar {
                t: 1795320360000,
                o: 594_701,
                h: 595_000,
                l: 594_623,
                c: 594_830,
                v: 76_888
            }
        );
        assert_eq!(bars[1].t, 1795320420000);
        assert_eq!(bars[1].v, 67_807);
        assert!(parse_klines(&json!({ "code": -1003, "msg": "banned" }), 0.1, 0.001).is_err());
    }

    #[test]
    fn merging_prefers_new_bars_and_keeps_the_newest() {
        let bar = |t, c| Bar {
            t,
            o: c,
            h: c,
            l: c,
            c,
            v: 0,
        };
        let mut old = vec![bar(1, 10), bar(2, 20), bar(3, 30)];
        merge(&mut old, vec![bar(3, 31), bar(4, 40)], 3);
        assert_eq!(old, vec![bar(2, 20), bar(3, 31), bar(4, 40)]);
    }

    #[test]
    fn cache_round_trips() {
        let bar = |t, c| Bar {
            t,
            o: c,
            h: c + 5,
            l: c - 5,
            c: c + 1,
            v: 42,
        };
        let mut b = Backfill::default();
        b.merge(
            1,
            Series {
                minutes: vec![bar(60_000, 600_000), bar(120_000, 600_010)],
                hours: vec![bar(0, 599_000)],
            },
        );
        b.merge(
            3,
            Series {
                minutes: vec![bar(60_000, 70_000)],
                hours: vec![],
            },
        );
        let mut file = Vec::new();
        write(&mut file, &b).unwrap();
        assert_eq!(parse(&file), b);
        assert!(serde_json::from_slice::<Value>(&file).is_ok(), "the cache is JSON");
        assert_eq!(load(Path::new("no/such/dir/candle_backfill.json")), Backfill::default());
        assert_eq!(parse(b"{ not a cache"), Backfill::default());

        let old = br#"{"source":"x","markets":{"1":{"minutes":[[120000,20,22,19,21],[60000,10,12,9,11],[180000,0,0,0,0]],"hours":[]},"9999":{"minutes":[[60000,1,1,1,1]]}}}"#;
        let got = parse(old);
        assert_eq!(got.markets.len(), 1, "a market the exchange does not list is dropped");
        assert_eq!(
            got.markets[&1].minutes,
            vec![
                Bar {
                    t: 60_000,
                    o: 10,
                    h: 12,
                    l: 9,
                    c: 11,
                    v: 0
                },
                Bar {
                    t: 120_000,
                    o: 20,
                    h: 22,
                    l: 19,
                    c: 21,
                    v: 0
                }
            ]
        );
    }
}
