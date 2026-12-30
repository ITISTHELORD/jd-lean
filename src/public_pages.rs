//! Public downloads exposed as a single original link. A URL match is not a
//! guarantee that the host offers anonymous downloads. No intermediate forms,
//! countdowns, CAPTCHAs or account flows are submitted by this module.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    plugins::{self, slug},
    transfer::{Job, Progress},
    transport as http,
};
use scraper::{Html, Selector};
use std::collections::BTreeMap;
use url::Url;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Page {
    pub(crate) service: &'static str,
    domains: &'static [&'static str],
    pub(crate) folder: bool,
}
pub(crate) fn route(u: &Url) -> Option<Page> {
    if !plugins::safe(u) {
        return None;
    }
    let host = u.host_str()?;
    let domain = host.strip_prefix("www.").unwrap_or(host);
    let p = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let pick = |service, domains: &'static [&'static str], folder| {
        Some(Page {
            service,
            domains,
            folder,
        })
    };
    let key = |s: &str| slug(s.trim_end_matches(".html")) && s.len() >= 4;
    match (domain, p.as_slice()) {
        ("fileboom.me" | "fboom.me", ["file" | "folder", id, ..]) if key(id) => {
            pick("FileBoom", &["fileboom.me", "fboom.me"], p[0] == "folder")
        }
        ("k2s.cc" | "keep2share.cc" | "keep2share.com", ["file" | "folder", id, ..]) if key(id) => {
            pick(
                "Keep2Share",
                &["k2s.cc", "keep2share.cc", "keep2share.com"],
                p[0] == "folder",
            )
        }
        ("tezfiles.com", ["file" | "folder", id, ..]) if key(id) => {
            pick("TezFiles", &["tezfiles.com"], p[0] == "folder")
        }
        ("rapidgator.net" | "rg.to", ["file" | "folder", id, ..]) if key(id) => {
            pick("Rapidgator", &["rapidgator.net", "rg.to"], p[0] == "folder")
        }
        ("1fichier.com", [""]) if u.query().is_some_and(key) => {
            pick("1fichier", &["1fichier.com"], false)
        }
        ("1fichier.com", ["dir", id]) if key(id) => pick("1fichier", &["1fichier.com"], true),
        ("hitfile.net", [id] | [id, _]) if key(id) && !reserved(id) => {
            pick("HitFile", &["hitfile.net"], false)
        }
        ("turbobit.net" | "turbo.to", [id] | [id, _]) if key(id) && !reserved(id) => {
            pick("Turbobit", &["turbobit.net", "turbo.to"], false)
        }
        (
            "saint.to" | "saint2.su" | "saint2.cr" | "saint2.pk" | "saint2.me" | "turbo.cr"
            | "turbovid.cr",
            [prefix, tail @ ..],
        ) if (matches!(*prefix, "embed" | "watch" | "v" | "download")
            && tail.len() == 1
            && key(tail[0]))
            || (*prefix == "d" && scoped_id(tail) && tail[0].len() >= 4) =>
        {
            pick(
                "Saint",
                &[
                    "saint.to",
                    "saint2.su",
                    "saint2.cr",
                    "saint2.pk",
                    "saint2.me",
                    "turbo.cr",
                    "turbovid.cr",
                ],
                false,
            )
        }
        _ => None,
    }
}
fn scoped_id(parts: &[&str]) -> bool {
    (1..=8).contains(&parts.len())
        && parts.iter().map(|s| s.len()).sum::<usize>() <= 1024
        && parts.iter().all(|s| {
            if s.is_empty() || s.len() > 512 {
                return false;
            }
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .is_ok_and(|value| {
                    value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-+=/".contains(&b))
                        && value.bytes().any(|b| b.is_ascii_alphanumeric())
                })
        })
}
fn reserved(v: &str) -> bool {
    matches!(
        v,
        "login"
            | "premium"
            | "help"
            | "registration"
            | "download"
            | "membership"
            | "faq"
            | "user"
            | "account"
            | "pay"
            | "password"
            | "contact"
            | "news"
            | "support"
    )
}
fn allowed_target(page: Page, u: &Url) -> bool {
    if !plugins::safe(u)
        || !page
            .domains
            .iter()
            .any(|d| plugins::at(u.host_str().unwrap_or_default(), d))
    {
        return false;
    }
    let path = u.path().to_ascii_lowercase();
    if path == "/"
        || [
            "/thumb",
            "/trailer",
            "/sample",
            "/teaser",
            "/preview",
            "/login",
            "/register",
            "/check",
            "/captcha",
            "/account",
            "/premium",
            "/ads/",
            "/static/",
            "/wait",
        ]
        .iter()
        .any(|s| path.contains(s))
    {
        return false;
    }
    if page.service == "Saint" {
        return matches!(crate::types::ext(&path), "mp4" | "webm");
    }
    let known = crate::types::category(&path) != 9
        && !matches!(crate::types::ext(&path), "htm" | "html" | "json" | "m3u8");
    (known && route(u).is_none())
        || ["/dl/", "/download/", "/get/", "/downloadfile/"]
            .iter()
            .any(|s| path.starts_with(s))
}
pub(crate) fn accessible(doc: &Html) -> bool {
    if doc.select(&Selector::parse("input[type=password],.g-recaptcha,.h-captcha,.captcha,.cf-turnstile,iframe[src*='captcha'],#captcha,#challenge-form,#countdown,[data-countdown],.countdown,.wait-timer,.gated-content,form[action*='premium']").unwrap()).next().is_some(){
        return false;
    }
    let text = doc
        .select(&Selector::parse("title,h1,h2,.error,.alert,.warning").unwrap())
        .flat_map(|node| node.text())
        .flat_map(|s| s.chars())
        .take(8192)
        .collect::<String>()
        .to_ascii_lowercase();
    ![
        "login required",
        "just a moment",
        "wait for",
        "please wait",
        "not available",
        "not found",
        "file removed",
        "premium only",
        "only for premium",
        "need a premium",
        "premium required",
        "access denied",
        "captcha",
        "limit reached",
        "sign in to download",
        "password required",
    ]
    .iter()
    .any(|k| text.contains(k))
}
fn parse(page: Page, base: &Url, body: &str) -> Res<Vec<Seed>> {
    if route(base) != Some(page) {
        return Err("Provider page changed.".into());
    }
    let doc = Html::parse_document(body);
    let problem = || {
        format!(
            "{} · no public file button. The host may require your browser or account.",
            page.service
        )
    };
    if !accessible(&doc) {
        return Err(problem());
    }
    let mut items = BTreeMap::new();
    if page.folder {
        if doc
            .select(&Selector::parse("a[rel~=next], .pagination a, a[data-page],a.next").unwrap())
            .next()
            .is_some()
        {
            return Err("Folder has additional pages. Original link kept.".into());
        }
        for e in doc.select(
            &Selector::parse(
                "table a[href],.file-list a[href],.folder-content a[href],a.file-name[href]",
            )
            .unwrap(),
        ) {
            let Some(u) = e.attr("href").and_then(|s| base.join(s).ok()) else {
                continue;
            };
            if route(&u)
                != Some(Page {
                    folder: false,
                    ..page
                })
            {
                continue;
            }
            let Some(address) = crate::clipboard::address(u.as_str()) else {
                return Err(problem());
            };
            let text = e.text().collect::<String>();
            let name = if plugins::clean_part(text.trim()) && text.contains('.') {
                http::clean(&text)
            } else {
                crate::names::meaningful(&u).unwrap_or_default()
            };
            items
                .entry(address.clone())
                .or_insert_with(|| Seed::new(&address, &name, page.service));
            if items.len() > plugins::MAX_FILES {
                return Err("Folder exceeds 5,000 files.".into());
            }
        }
    } else {
        let selector = if page.service == "Saint" {
            "video source[src],video[src],a[href]"
        } else {
            "a[download][href],a#downloadButton[href],a#download-link[href],a#direct-download[href],a.download-file[href],a.direct-download[href],a#download[href]"
        };
        let mut detail = BTreeMap::new();
        for node in doc.select(&Selector::parse(selector).unwrap()) {
            if page.service == "Saint"
                && node.attr("href").is_some()
                && node.attr("download").is_none()
            {
                let caption = node.text().collect::<String>().trim().to_ascii_lowercase();
                if !matches!(
                    caption.as_str(),
                    "download"
                        | "download video"
                        | "download file"
                        | "original"
                        | "download original"
                ) {
                    continue;
                }
            }
            let Some(u) = node
                .attr("href")
                .or_else(|| node.attr("src"))
                .and_then(|x| base.join(x).ok())
            else {
                continue;
            };
            if u == *base {
                continue;
            }
            if page.service == "Saint"
                && node.attr("href").is_some()
                && u.path().starts_with("/d/")
                && route(&u) == Some(page)
                && u.query().is_none()
                && u.fragment().is_none()
                && crate::clipboard::address(u.as_str()).is_some()
            {
                detail
                    .entry(u.to_string())
                    .or_insert_with(|| Seed::new(u.as_str(), "", page.service));
                continue;
            }
            if !allowed_target(page, &u) {
                continue;
            }
            let name = node
                .attr("download")
                .filter(|s| plugins::clean_part(s) && s.contains('.'))
                .map(http::clean)
                .unwrap_or_default();
            items
                .entry(u.to_string())
                .or_insert_with(|| Seed::new(u.as_str(), &name, page.service));
        }
        if items.is_empty() && detail.len() == 1 && !base.path().starts_with("/d/") {
            items = detail;
        }
        if items.len() != 1 {
            return Err(problem());
        }
    }
    if items.is_empty() {
        return Err(problem());
    }
    Ok(items.into_values().collect())
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let page = route(u)?;
    Some((|| {
        let (base, body) = plugins::body(page.service, u, p, |v| route(v) == Some(page), None)?;
        let mut files = parse(page, &base, &body)?;
        if page.folder {
            return Ok(Plan::Many(files));
        }
        let mut single = files.pop().ok_or("Missing file.")?;
        if page.service == "Saint" {
            let address = http::parse(&single.url)?;
            if route(&address) == Some(page) {
                let (next, html) = plugins::html(page.service, &address, p, |v| {
                    route(v) == Some(page) && v.path() == address.path()
                })?;
                single = parse(page, &next, &html)?.pop().ok_or("Missing file.")?;
            }
            let media = http::parse(&single.url)?;
            if !allowed_target(page, &media) {
                return Err("No public original file was listed.".into());
            }
        }
        hosts::only(j, &single.url, &single.name)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_and_unique_only() {
        for value in [
            "fileboom.me/file/ABC123/book.pdf",
            "k2s.cc/file/ABC123",
            "tezfiles.com/file/ABC123",
            "rapidgator.net/file/ABC123/book.zip.html",
            "hitfile.net/ABC123/a.html",
            "turbobit.net/ABC123.html",
            "1fichier.com/?ABC123",
            "saint.to/embed/ABC123",
            "saint2.su/d/ABCD123%2B%3D%3D",
            "turbovid.cr/d/abcd/ABCD123",
        ] {
            let u = http::parse(&format!("https://{value}")).unwrap();
            let page = route(&u).unwrap();
            let button = if page.service == "Saint" {
                "<video><source src='/media/test.mp4'></video>"
            } else {
                "<a download='file.zip' href='/dl/test.bin'>Download</a>"
            };
            let good = parse(page, &u, button).unwrap();
            assert_eq!(good.len(), 1);
            for problem in [
                "<div class='countdown'>7</div>",
                "<input type='password'>",
                "<h2>Premium required</h2>",
                "<div class='h-captcha'></div>",
                "<a download href='/dl/second.mp4'>other</a>",
            ] {
                assert!(parse(page, &u, &format!("{button}{problem}")).is_err());
            }
            assert!(parse(
                page,
                &u,
                &button.replace("='/", "='https://unrelated.invalid/")
            )
            .is_err());
        }
    }
    #[test]
    fn folder_links_stay_on_the_provider() {
        for value in ["fileboom.me", "k2s.cc", "tezfiles.com", "rapidgator.net"] {
            let u = http::parse(&format!("https://{value}/folder/ABCD123")).unwrap();
            let page = route(&u).unwrap();
            let body="<div class='file-list'><a href='/file/Test123'>Book.pdf</a><a href='https://unrelated.invalid/file/Test123'>ad</a></div>";
            let files = parse(page, &u, body).unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].name, "Book.pdf");
            assert!(parse(page, &u, &format!("{body}<a rel=next></a>")).is_err());
        }
    }
}
