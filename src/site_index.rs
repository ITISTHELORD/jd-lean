//! Public domain names only. This table is a search aid and never an
//! authorization to request a URL, start a transfer or attach an account.
use crate::{families, plugins, types};
use std::sync::OnceLock;
use url::Url;

fn index() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES
        .get_or_init(|| include_str!("reference_sites.txt").lines().collect())
        .as_slice()
}

pub(crate) fn label(input: &str) -> Option<&'static str> {
    let name = input.strip_prefix("www.").unwrap_or(input);
    let list = index();
    let i = list.binary_search(&name).ok()?;
    Some(list[i])
}

pub(crate) fn size() -> usize {
    index().len()
}

pub(crate) fn family(site: &str) -> Option<&'static str> {
    let names = families::table();
    let i = names.binary_search_by_key(&site, |(name, _)| *name).ok()?;
    Some(match names[i].1 {
        families::Family::Xfs => "XFileSharing",
        families::Family::Yeti => "YetiShare",
        families::Family::Kvs => "KVS video",
    })
}

// Limit optional link inspection to a single public page. Never permit
// password, session, verification and state-changing pages as candidates.
pub(crate) fn eligible(u: &Url) -> bool {
    if !plugins::safe(u) || u.query().is_some() || u.fragment().is_some() || u.path() == "/" {
        return false;
    }
    let path = u.path().to_ascii_lowercase();
    if path.len() > 1024 || path.contains('%') || path.contains("//") {
        return false;
    }
    !path.split('/').any(|p| {
        let stem = p.split('.').next().unwrap_or("");
        matches!(
            stem,
            "login"
                | "signup"
                | "account"
                | "accounts"
                | "logout"
                | "auth"
                | "authorize"
                | "authorization"
                | "oauth"
                | "register"
                | "sign-in"
                | "signin"
                | "signout"
                | "password"
                | "reset"
                | "admin"
                | "api"
                | "confirm"
                | "verify"
                | "verification"
                | "subscribe"
                | "unsubscribe"
                | "delete"
                | "billing"
                | "checkout"
                | "callback"
                | "redeem"
                | "settings"
                | "pay"
                | "remove"
                | "token"
                | "session"
                | "captcha"
        )
    })
}

pub(crate) fn page(u: &Url) -> bool {
    if label(u.host_str().unwrap_or_default()).is_none() || !eligible(u) {
        return false;
    }
    let path = u.path().trim_end_matches('/');
    let leaf = path.rsplit('/').next().unwrap_or("");
    !leaf.is_empty()
        && (plugins::slug(leaf)
            || matches!(
                types::ext(path).to_ascii_lowercase().as_str(),
                "html" | "htm" | "xhtml"
            ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_lookups_and_public_paths_only() {
        let sites = index();
        assert!(sites.len() > 100 && sites.windows(2).all(|pair| pair[0] < pair[1]));
        for domain in sites {
            assert_eq!(label(domain), Some(*domain));
            assert_eq!(label(&format!("www.{domain}")), Some(*domain));
            assert_eq!(label(&format!("{domain}.invalid")), None);
        }
        let root = format!("https://{}", sites[0]);
        for suffix in [
            "/",
            "/me?code=0",
            "/data#private",
            "/sign-in",
            "/login.html",
            "/account/profile",
            "/d/confirm/abc",
            "/anything/my.iso",
            "/api/item/23",
            "/do%77nload",
            "/logout/",
        ] {
            assert!(
                !page(&Url::parse(&format!("{root}{suffix}")).unwrap()),
                "{suffix}"
            );
        }
        assert!(page(&Url::parse(&format!("{root}/id/Example20")).unwrap()));
        assert!(label("myhost.invalid").is_none());
    }
}
