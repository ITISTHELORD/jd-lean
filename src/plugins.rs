//! Network boundary for the public share resolvers. No cookie store, no account
//! headers and no automatic redirect for a provider POST. A GET must stay within
//! the calling plugin's explicit address policy at every hop.
use crate::{library::Res, transfer::Progress, transport as http};
use serde_json::Value;
use std::{sync::atomic::Ordering::Relaxed, time::Duration};
use url::Url;
pub(crate) const MAX_FILES: usize = 5000;
pub(crate) fn safe(u: &Url) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && !http::local(u)
}
pub(crate) fn at(h: &str, domain: &str) -> bool {
    h == domain || h.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
}
pub(crate) fn slug(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
pub(crate) fn clean_part(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 512
        && !s.contains(['/', '\\'])
        && !s.contains(char::is_control)
}
pub(crate) fn status(name: &str, code: u16) -> String {
    let action = match code {
        401 | 403 => {
            "Access denied. Check the provider's page for permissions, verification or limits."
        }
        404 | 410 => "File or share missing.",
        429 | 509 => "Transfer or request limit. Retry later.",
        500..=599 => "Service unavailable. Retry later.",
        _ => "Could not read the public share.",
    };
    format!("{name} · HTTP {code} · {action}")
}
pub(crate) fn check(p: &Progress) -> Res<()> {
    if p.pause.load(Relaxed) {
        return Err("Paused".into());
    }
    Ok(())
}
pub(crate) async fn public_client(name: &str, here: &Url) -> Res<reqwest::Client> {
    if !safe(here) {
        return Err("Expected a public HTTPS server.".into());
    }
    let host = here.host_str().ok_or("Missing host.")?;
    let ips: Vec<_> = tokio::net::lookup_host((host, 443))
        .await
        .map_err(|_| format!("{name} · cannot find server."))?
        .collect();
    if ips.is_empty() || ips.iter().any(|a| !crate::names::remote_ip(a.ip())) {
        return Err("Skipped a non-public server.".into());
    }
    reqwest::Client::builder()
        .no_proxy()
        .resolve_to_addrs(host, &ips)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("JDLean/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| "Cannot initialise HTTPS.".into())
}
pub(crate) fn body(
    name: &str,
    u: &Url,
    p: &Progress,
    allowed: impl Fn(&Url) -> bool,
    post: Option<&Value>,
) -> Res<(Url, String)> {
    receive(name, u, p, allowed, post, false)
}
pub(crate) fn html(
    name: &str,
    u: &Url,
    p: &Progress,
    allowed: impl Fn(&Url) -> bool,
) -> Res<(Url, String)> {
    receive(name, u, p, allowed, None, true)
}
fn receive(
    name: &str,
    u: &Url,
    p: &Progress,
    allowed: impl Fn(&Url) -> bool,
    post: Option<&Value>,
    html_only: bool,
) -> Res<(Url, String)> {
    check(p)?;
    if !safe(u) || !allowed(u) {
        return Err("Unexpected provider destination.".into());
    }
    #[cfg(test)]
    if let Some((text, kind)) = crate::provider_fixture::take(u, post, false) {
        if html_only && kind != "text/html" {
            return Err("Expected HTML".into());
        }
        return Ok((u.clone(), text));
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Cannot start plugin resolver.")?;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(14), async {
            let mut here = u.clone();
            for _ in 0..5 {
                check(p)?;
                if !safe(&here) || !allowed(&here) {
                    return Err(format!(
                        "{name} redirected outside its allowed public address."
                    ));
                }
                let client = public_client(name, &here).await?;
                let req = match post {
                    Some(doc) => client
                        .post(here.clone())
                        .header("Content-Type", "application/json")
                        .body(doc.to_string()),
                    None => client.get(here.clone()),
                };
                let mut resp = req
                    .header("Accept-Encoding", "identity")
                    .send()
                    .await
                    .map_err(|_| format!("{name} · cannot connect to provider."))?;
                let code = resp.status().as_u16();
                if post.is_none() && matches!(code, 301 | 302 | 303 | 307 | 308) {
                    let next = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| here.join(s).ok())
                        .ok_or("Provider omitted a redirect address.")?;
                    here = http::parse(next.as_str())?;
                    continue;
                }
                if code != 200 {
                    return Err(status(name, code));
                }
                if html_only {
                    let header = |key| {
                        resp.headers()
                            .get(key)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .split(';')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .to_ascii_lowercase()
                    };
                    if !matches!(
                        header(reqwest::header::CONTENT_TYPE).as_str(),
                        "text/html" | "application/xhtml+xml"
                    ) || header(reqwest::header::CONTENT_DISPOSITION) == "attachment"
                    {
                        return Err(
                            "The link points to a file or a non-HTML response. No files imported."
                                .into(),
                        );
                    }
                }
                const MAX: usize = 4 * 1024 * 1024;
                if resp.content_length().is_some_and(|n| n > MAX as u64) {
                    return Err("Provider page exceeds 4 MiB.".into());
                }
                let mut bytes = Vec::new();
                while let Some(c) = resp
                    .chunk()
                    .await
                    .map_err(|_| format!("{name} · incomplete provider response."))?
                {
                    check(p)?;
                    if c.len() > MAX - bytes.len() {
                        return Err("Provider page exceeds 4 MiB.".into());
                    }
                    bytes.extend_from_slice(&c);
                }
                return Ok((
                    here,
                    String::from_utf8(bytes)
                        .map_err(|_| format!("{name} · unsupported text encoding."))?,
                ));
            }
            Err(format!("{name} · too many redirects."))
        })
        .await
        .map_err(|_| format!("{name} · request timed out."))?
    })
}
pub(crate) fn json(
    name: &str,
    u: &Url,
    p: &Progress,
    allowed: fn(&Url) -> bool,
    post: Option<&Value>,
) -> Res<Value> {
    let (_, s) = body(name, u, p, allowed, post)?;
    serde_json::from_str(&s).map_err(|_| {
        format!("{name} · expected an API response. Check the public page for verification.")
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_non_public_or_unexpected_requests() {
        let p = Progress::default();
        for bad in [
            "http://example.org/",
            "https://127.0.0.1/",
            "https://example.org:9000/",
            "https://a@example.org/",
            "https://[::1]/",
        ] {
            let u = Url::parse(bad).unwrap();
            assert!(body("Test", &u, &p, |_| true, None).is_err());
        }
        let u = Url::parse("https://example.org/").unwrap();
        assert!(body("Test", &u, &p, |_| false, None).is_err());
        p.pause.store(true, Relaxed);
        assert_eq!(
            body("Test", &u, &p, |_| true, None).err().unwrap(),
            "Paused"
        );
        assert!(!at("falseexample.org", "example.org"));
        assert!(!clean_part(".."));
        assert!(!clean_part("a/b"));
    }
}
