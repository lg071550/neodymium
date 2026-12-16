use nd_settle::prove::{Keys, Prover};
use std::path::Path;

pub fn arg(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    args.find(|a| a == name)?;
    Some(
        args.next()
            .filter(|v| !v.starts_with("--"))
            .unwrap_or_else(|| panic!("{name} requires a value")),
    )
}

pub fn prover(k: usize, dev: bool, create: bool) -> Result<Prover, String> {
    let dir = arg("--keys-dir");
    match (arg("--ceremony-full"), arg("--ceremony-quote")) {
        (None, None) => {
            let path = Path::new(dir.as_deref().unwrap_or("target/settle-keys"));
            Prover::local(path, k, dev, create).map_err(|e| format!("loading local keys: {e}"))
        }
        (Some(full), Some(quote)) if !dev && dir.is_none() => {
            let load = |file: &str| Keys::load(Path::new(file), false).map_err(|e| format!("{file}: {e}"));
            Ok(Prover {
                k,
                dev,
                full: load(&full)?,
                quote: load(&quote)?,
            })
        }
        _ => Err("provide both --ceremony-full and --ceremony-quote without --keys-dir or --dev".into()),
    }
}

pub fn stream(create: bool) -> Result<nd_settle::stream::Authorizer, String> {
    if arg("--ceremony-full").is_some() || arg("--ceremony-quote").is_some() || !std::env::args().any(|a| a == "--dev")
    {
        return Err("stream settlement requires a local dev exchange".into());
    }
    let dir = arg("--keys-dir");
    let path = Path::new(dir.as_deref().unwrap_or("target/settle-keys"));
    nd_settle::stream::Authorizer::local(path, nd_settle::stream::LOCAL, create)
}
