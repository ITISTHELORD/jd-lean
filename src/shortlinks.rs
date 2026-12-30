//! Public short addresses resolve only when the user requests expansion.
//! A single HEAD request reads Location. Never follow it here, and accept
//! only a recognised share belonging to the expected provider.
use crate::{
    clipboard,
    hosts::{Plan, Seed},
    library::Res,
    plugins,
    transfer::Progress,
    transport as http,
};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Short {
    Pcloud,
    Dropbox,
    OneDrive,
    Twitter,
}
use Short::*;
const MORE: &str = "No supported public share was returned. Copy the full provider link.";
pub(crate) fn route(u: &Url) -> Option<Short> {
    let kind = match u.host_str()? {
        "pc.cd" => Pcloud,
        "db.tt" => Dropbox,
        "1drv.ms" => OneDrive,
        "t.co" => Twitter,
        _ => return None,
    };
    if !plugins::safe(u)
        || u.fragment().is_some()
        || u.as_str().len() > 1024
        || clipboard::address(u.as_str()).is_none()
    {
        return None;
    }
    let id = |s: &str| plugins::slug(s) && s.len() >= 4;
    let path = u.path().trim_matches('/');
    let valid = if kind == OneDrive {
        let parts: Vec<_> = path.split('/').collect();
        matches!(parts.as_slice(),["u"|"i"|"v"|"b"|"a"|"w"|"x"|"p"|"t","s",item] if id(item))
            || matches!(parts.as_slice(),["u"|"i"|"v"|"b"|"a"|"w"|"x"|"p"|"t","s"|"c",owner,item] if id(owner)&&id(item))
            || id(path)
    } else {
        id(path)
    };
    valid.then_some(kind)
}
fn target(kind: Short, u: &Url) -> bool {
    if !plugins::safe(u) || u.fragment().is_some() || clipboard::address(u.as_str()).is_none() {
        return false;
    }
    match kind {
        Pcloud => crate::pcloud::share(u).is_some(),
        OneDrive => crate::shares::simple(u).is_some_and(|(key, _)| key == "OneDrive"),
        Dropbox => {
            matches!(u.host_str(), Some("www.dropbox.com" | "dropbox.com"))
                && u.path()
                    .split('/')
                    .skip(1)
                    .all(|s| !matches!(s, "." | ".."))
                && (crate::shares::folder_zip(u)
                    || matches!(u.path().trim_matches('/').split('/').collect::<Vec<_>>().as_slice(),
                   ["s",id,file]|["scl","fi",id,file] if plugins::slug(id)&&!file.is_empty()))
                && u.query_pairs()
                    .all(|(k, _)| matches!(k.as_ref(), "rlkey" | "dl" | "st" | "raw"))
        }
        Twitter => crate::clips::route(u).is_some_and(|p| p.name == "X / Twitter"),
    }
}
fn extract(kind: Short, code: u16, location: &str) -> Res<Url> {
    if !matches!(code, 301 | 302 | 303 | 307 | 308)
        || location.len() > 8192
        || location.contains(['\\', '#'])
        || location
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(MORE.into());
    }
    let addr = http::parse(location).map_err(|_| MORE)?;
    if !target(kind, &addr) {
        return Err(MORE.into());
    }
    Ok(addr)
}
fn head(u: &Url, p: &Progress, kind: Short) -> Res<Url> {
    plugins::check(p)?;
    #[cfg(test)]
    if let Some((text, kind_text)) = crate::provider_fixture::take(u, None, false) {
        assert_eq!(kind_text, "text/plain");
        return extract(kind, 302, &text);
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Cannot start short-link resolver.")?;
    rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(12), async {
            let client = plugins::public_client("Short link", u).await?;
            plugins::check(p)?;
            let reply = client
                .head(u.clone())
                .send()
                .await
                .map_err(|_| "Unable to check short link.")?;
            plugins::check(p)?;
            if reply
                .headers()
                .get_all(reqwest::header::LOCATION)
                .iter()
                .count()
                != 1
            {
                return Err(MORE.into());
            }
            let location = reply
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or(MORE)?;
            extract(kind, reply.status().as_u16(), location)
        })
        .await
        .map_err(|_| "Short link lookup timed out.")?
    })
}
pub(crate) fn resolve(u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let kind = route(u)?;
    Some((|| {
        let location = head(u, p, kind)?;
        let name = crate::names::initial(&location);
        let group = match kind {
            Pcloud => "pCloud",
            Dropbox => "Dropbox",
            OneDrive => "OneDrive",
            Twitter => "X / Twitter",
        };
        Ok(Plan::Many(vec![Seed::new(location.as_str(), &name, group)]))
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_links_do_not_follow_other_services() {
        for (page, full) in [
            (
                "https://pc.cd/ExAmPle",
                "https://e.pcloud.link/publink/show?code=Abcdef",
            ),
            (
                "https://db.tt/ExAmPle",
                "https://www.dropbox.com/scl/fi/Example01/report.pdf?dl=0&rlkey=abc",
            ),
            (
                "https://1drv.ms/v/s/ExAmPle?e=eg",
                "https://onedrive.live.com/?resid=ABCD%21110",
            ),
            ("https://t.co/ExAmPle", "https://x.com/demo/status/123"),
        ] {
            let key = route(&http::parse(page).unwrap()).unwrap();
            assert!(extract(key, 301, full).is_ok());
            assert!(extract(key, 200, full).is_err());
            for bad in [
                "https://pc.cd/other",
                "http://127.0.0.1/",
                "https://example.net/hi",
                "https://t.co/fake",
                "https://www.dropbox.com/account/login",
                "https://login.live.com/",
                "https://e.pcloud.link/publink/show?code=Abcdef&access_token=no",
                "https://x.com/demo/status/123#secret=key",
                "https://x.com/demo/status/123?token=x",
            ] {
                assert!(extract(key, 302, bad).is_err(), "{bad}");
            }
        }
        for bad in [
            "https://pc.cd.other.example/abcde",
            "https://1drv.ms/login/start",
            "https://db.tt/file/password",
            "https://pc.cd/abcde?code=abc",
            "https://t.co/x",
        ] {
            assert!(route(&http::parse(bad).unwrap()).is_none());
        }
    }
}
