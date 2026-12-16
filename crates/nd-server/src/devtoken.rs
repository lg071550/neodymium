use std::net::SocketAddr;
use std::path::Path;

use axum::http::HeaderMap;

pub const FILE: &str = "dev-token";
pub const HEADER: &str = "x-nd-dev-token";

pub fn create(data: &Path) -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(format!("os rng: {e}")))?;
    let token = hex::encode(bytes);
    let path = data.join(FILE);
    remove(data);
    crate::setup::write_private(&path, token.as_bytes())?;
    Ok(token)
}

pub fn remove(data: &Path) {
    let _ = std::fs::remove_file(data.join(FILE));
}

pub fn read(data: &Path) -> Option<String> {
    let t = std::fs::read_to_string(data.join(FILE)).ok()?;
    let t = t.trim();
    (t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).then(|| t.to_string())
}

pub fn loopback_host(headers: &HeaderMap) -> bool {
    let Some(host) = headers.get(axum::http::header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map_or(host, |(n, port)| {
            if port.bytes().all(|b| b.is_ascii_digit()) {
                n
            } else {
                host
            }
        })
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn check(expected: &str, peer: Option<SocketAddr>, headers: &HeaderMap) -> Result<(), &'static str> {
    if !peer.is_some_and(|p| p.ip().is_loopback()) {
        return Err("only accepted from localhost");
    }
    if !loopback_host(headers) {
        return Err("dev routes answer only to a loopback Host");
    }
    let given = headers.get(HEADER).map(|v| v.as_bytes()).unwrap_or_default();
    if !same(given, expected.as_bytes()) {
        return Err("missing or wrong x-nd-dev-token (the node writes it to <data>/dev-token at each start)");
    }
    Ok(())
}

pub fn inject_script(token: &str, node_origins: &[String]) -> String {
    let origins = serde_json::to_string(node_origins).unwrap_or_else(|_| "[]".into());
    format!(
        "<script>\
         (()=>{{const t=\"{token}\",f=window.fetch.bind(window),ok=new Set([location.origin].concat({origins}));\
         window.fetch=(u,o)=>{{let x=null;try{{x=new URL(typeof u===\"string\"?u:(u&&u.url)||String(u),location.href);}}catch(e){{}}\
         if(x&&ok.has(x.origin)&&x.pathname.startsWith(\"/v1/dev/\")){{o=Object.assign({{}},o);const h=new Headers(o.headers||{{}});\
         h.set(\"{HEADER}\",t);o.headers=h;}}return f(u,o);}};}})();</script>"
    )
}

pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    let host = match (scheme.as_str(), host.rsplit_once(':')) {
        ("http", Some((h, "80"))) | ("https", Some((h, "443"))) => h.to_string(),
        _ => host,
    };
    Some(format!("{scheme}://{host}"))
}

pub fn inject_into_html(html: &[u8], script: &str) -> Vec<u8> {
    let lower: Vec<u8> = html.iter().map(u8::to_ascii_lowercase).collect();
    let at = lower
        .windows(5)
        .position(|w| w == b"<head")
        .and_then(|i| lower[i..].iter().position(|&b| b == b'>').map(|j| i + j + 1))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(html.len() + script.len());
    out.extend_from_slice(&html[..at]);
    out.extend_from_slice(script.as_bytes());
    out.extend_from_slice(&html[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(host: &str, token: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_str(host).unwrap());
        if let Some(t) = token {
            h.insert(HEADER, HeaderValue::from_str(t).unwrap());
        }
        h
    }

    #[test]
    fn dev_requests_need_a_loopback_peer_a_loopback_host_and_the_token() {
        let t = "ab".repeat(32);
        let local: SocketAddr = "127.0.0.1:50000".parse().unwrap();
        let remote: SocketAddr = "10.1.2.3:50000".parse().unwrap();
        assert_eq!(check(&t, Some(local), &headers("127.0.0.1:8080", Some(&t))), Ok(()));
        assert_eq!(check(&t, Some(local), &headers("localhost:8080", Some(&t))), Ok(()));
        assert_eq!(
            check(&t, Some("[::1]:5".parse().unwrap()), &headers("[::1]:8080", Some(&t))),
            Ok(())
        );
        assert!(
            check(&t, Some(local), &headers("127.0.0.1:8080", None)).is_err(),
            "no token"
        );
        assert!(check(&t, Some(local), &headers("127.0.0.1:8080", Some(&"cd".repeat(32)))).is_err());
        assert!(check(&t, Some(local), &headers("127.0.0.1:8080", Some("ab"))).is_err());
        assert!(
            check(&t, Some(remote), &headers("127.0.0.1:8080", Some(&t))).is_err(),
            "remote peer"
        );
        assert!(check(&t, None, &headers("127.0.0.1:8080", Some(&t))).is_err());
        assert!(
            check(&t, Some(local), &headers("evil.example:8080", Some(&t))).is_err(),
            "rebound host"
        );
        assert!(check(&t, Some(local), &headers("localhost.evil.example", Some(&t))).is_err());
    }

    #[test]
    fn the_token_file_is_fresh_each_run_and_only_hex_is_read_back() {
        let dir = std::env::temp_dir().join(format!("nd-devtoken-{}", hex::encode(rand8())));
        std::fs::create_dir_all(&dir).unwrap();
        let a = create(&dir).unwrap();
        assert_eq!(read(&dir).as_deref(), Some(a.as_str()));
        let b = create(&dir).unwrap();
        assert_ne!(a, b);
        assert_eq!(read(&dir).as_deref(), Some(b.as_str()));
        remove(&dir);
        assert_eq!(read(&dir), None);
        std::fs::write(dir.join(FILE), "<script>").unwrap();
        assert_eq!(read(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rand8() -> [u8; 8] {
        let mut r = [0u8; 8];
        getrandom::fill(&mut r).unwrap();
        r
    }

    #[test]
    fn origins_are_written_as_a_browser_writes_them() {
        assert_eq!(
            origin_of("http://127.0.0.1:8080/").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            origin_of("HTTP://LocalHost:80/x?y").as_deref(),
            Some("http://localhost")
        );
        assert_eq!(origin_of("https://a.example:443").as_deref(), Some("https://a.example"));
        assert_eq!(origin_of("no-scheme"), None);
    }

    #[test]
    fn the_script_goes_right_after_head() {
        let s = inject_script("00", &["http://127.0.0.1:8080".to_string()]);
        assert!(s.contains(r#"concat(["http://127.0.0.1:8080"])"#), "{s}");
        let out = inject_into_html(b"<!doctype html>\n<HTML><Head lang=x><title>t</title>", &s);
        let out = String::from_utf8(out).unwrap();
        assert!(out.starts_with("<!doctype html>\n<HTML><Head lang=x><script>"), "{out}");
        assert!(out.ends_with("</script><title>t</title>"));
        assert!(
            String::from_utf8(inject_into_html(b"<p>x", &s))
                .unwrap()
                .starts_with("<script>")
        );
    }
}
