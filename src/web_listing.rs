//! Manual, read-only discovery for unsupported public web pages and folders.
//! Collect only declared downloads. Never load a candidate file, evaluate code,
//! read browser state or crawl another page. The source remains in LinkGrabber.
use crate::{
    clipboard,
    expand::Found,
    hosts::Seed,
    library::Res,
    plugins::{self, slug},
    transfer::Progress,
    transport as http, types,
};
use scraper::{Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

pub(crate) fn folder(u: &Url) -> Option<&'static str> {
    if !matches!(
        u.host_str()?,
        "drive.google.com"
            | "mediafire.com"
            | "www.mediafire.com"
            | "sourceforge.net"
            | "imdb.com"
            | "www.imdb.com"
            | "m.imdb.com"
    ) || !plugins::safe(u)
        || clipboard::address(u.as_str()).is_none()
    {
        return None;
    }
    let v = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    match (u.host_str()?, v.as_slice()) {
        ("www.imdb.com" | "imdb.com" | "m.imdb.com", ["list", key])
            if key
                .strip_prefix("ls")
                .is_some_and(|s| s.len() == 9 && s.bytes().all(|n| n.is_ascii_digit())) =>
        {
            Some("IMDb video lists")
        }
        ("www.imdb.com" | "imdb.com" | "m.imdb.com", ["title", key, "videogallery" | "videos"])
            if key.strip_prefix("tt").is_some_and(|s| {
                (4..=16).contains(&s.len()) && s.bytes().all(|n| n.is_ascii_digit())
            }) =>
        {
            Some("IMDb video lists")
        }
        ("drive.google.com", ["drive", "folders", id] | ["drive", "u", "0", "folders", id])
            if slug(id) =>
        {
            Some("Google Drive folders")
        }
        ("mediafire.com" | "www.mediafire.com", ["folder", id, ..]) if slug(id) => {
            Some("MediaFire folders")
        }
        ("sourceforge.net", ["projects", project, "files", ..])
            if u.path().ends_with('/') && slug(project) =>
        {
            Some("SourceForge folders")
        }
        _ => None,
    }
}
pub(crate) fn candidate(u: &Url) -> bool {
    if !plugins::safe(u)
        || u.fragment().is_some()
        || u.query().is_some()
        || u.path() == "/"
        || u.path().ends_with('/')
    {
        return false;
    }
    if crate::site_index::page(u) && crate::support::route(u, "").service == "Reference sites" {
        return clipboard::address(u.as_str()).is_some();
    }
    let path = u.path().to_ascii_lowercase();
    let page = matches!(types::ext(&path), "html" | "htm" | "xhtml")
        || [
            "album",
            "folder",
            "gallery",
            "releases",
            "playlist",
            "downloads",
            "files",
            "post",
            "video",
            "share",
            "collection",
            "podcast",
            "episode",
        ]
        .iter()
        .any(|k| path.split('/').any(|p| p == *k))
            && types::category(&path) == 9;
    page && clipboard::address(u.as_str()).is_some()
        && matches!(
            crate::support::route(u, "").service,
            "Other web links" | "Reference sites"
        )
        && (crate::site_index::label(u.host_str().unwrap_or_default()).is_none()
            || crate::site_index::eligible(u))
}
fn child_page(service: &str, parent: &Url, child: &Url) -> bool {
    match service {
        "Google Drive folders" => {
            (child.host_str() == Some("drive.google.com")
                && (crate::public::recognised(child) || folder(child) == Some(service)))
                || crate::shares::simple(child).is_some_and(|(k, _)| k == "Google Docs")
        }
        "MediaFire folders" => {
            folder(child) == Some(service)
                || matches!(
                    crate::filehosts::route(child),
                    Some(crate::filehosts::Page::MediaFire)
                )
        }
        "SourceForge folders" => {
            let Some(tail) = child.path().strip_prefix(parent.path()) else {
                return false;
            };
            let file = tail
                .strip_suffix("/download")
                .unwrap_or(tail)
                .trim_end_matches('/');
            !file.is_empty()
                && !file.contains('/')
                && child.origin() == parent.origin()
                && (folder(child) == Some(service)
                    || crate::shares::simple(child).is_some_and(|(k, _)| k == "SourceForge"))
        }
        _ => false,
    }
}
fn checked(raw: &str, base: &Url) -> Option<Url> {
    if raw.len() > 8192
        || raw.trim().is_empty()
        || raw.contains(char::is_control)
        || raw.contains('\\')
        || raw.starts_with('#')
    {
        return None;
    }
    let u = base.join(raw.trim()).ok()?;
    if !plugins::safe(&u)
        || u == *base
        || u.host_str().is_some_and(|h| h.ends_with(".invalid"))
        || (u.host_str() == base.host_str() && u.path() == base.path())
    {
        return None;
    }
    let lower = u.path().to_ascii_lowercase();
    if [
        "/teaser",
        "/trailer",
        "/thumb",
        "/preview",
        "/placeholder",
        "/ads/",
        "/login",
        "/register",
        "/sign-in",
        "/logout",
        "/billing",
        "/captcha",
    ]
    .iter()
    .any(|p| lower.contains(p))
    {
        return None;
    }
    http::parse(&clipboard::address(u.as_str())?).ok()
}
fn structured(v: &Value, depth: usize, base: &Url, files: &mut Vec<Url>) -> Res<()> {
    if depth > 16 || files.len() > plugins::MAX_FILES {
        return Err("Page data exceeds the inspection limit.".into());
    }
    match v {
        Value::Array(values) => {
            for x in values {
                structured(x, depth + 1, base, files)?;
            }
        }
        Value::Object(map) => {
            if matches!(
                map.get("@type").and_then(Value::as_str),
                Some(
                    "MediaObject"
                        | "AudioObject"
                        | "VideoObject"
                        | "ImageObject"
                        | "DataDownload"
                        | "DigitalDocument"
                )
            ) {
                if let Some(u) = map
                    .get("contentUrl")
                    .and_then(Value::as_str)
                    .and_then(|s| checked(s, base))
                {
                    if matches!(types::category(u.path()), 1..=5)
                        && !matches!(
                            types::ext(u.path()).to_ascii_lowercase().as_str(),
                            "html" | "htm" | "svg"
                        )
                    {
                        files.push(u);
                    }
                }
            }
            for k in [
                "@graph",
                "mainEntity",
                "associatedMedia",
                "distribution",
                "encoding",
                "video",
                "audio",
                "itemListElement",
                "item",
                "contentLocation",
            ] {
                if let Some(x) = map.get(k) {
                    structured(x, depth + 1, base, files)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}
pub(crate) fn parse(base: &Url, body: &str) -> Res<Vec<Seed>> {
    if body.len() > 4 * 1024 * 1024 || !plugins::safe(base) {
        return Err("Use a public HTTPS page under 4 MiB.".into());
    }
    let service = folder(base);
    let doc = Html::parse_document(body);
    if doc.select(&Selector::parse("input[type=password],.g-recaptcha,.h-captcha,.cf-turnstile,#challenge-form,#captcha,.captcha,iframe[src*='captcha'],[data-countdown],.countdown,.paywall").unwrap()).next().is_some(){
        return Err("The website requires an interactive check. The original link was kept.".into())
    }
    if doc
        .select(&Selector::parse("title,h1,.error").unwrap())
        .take(10)
        .any(|e| {
            let s = e.text().collect::<String>().to_ascii_lowercase();
            [
                "just a moment",
                "login required",
                "access denied",
                "please sign in",
                "permission denied",
                "file not found",
                "premium only",
            ]
            .iter()
            .any(|q| s.contains(q))
        })
    {
        return Err("This page is unavailable or needs an account.".into());
    }
    if doc
        .select(&Selector::parse("base[href]").unwrap())
        .any(|n| n.attr("href").and_then(|s| base.join(s).ok()).as_ref() != Some(base))
    {
        return Err("This page changes the base address. Inspect links in the browser.".into());
    }
    let package = doc
        .select(&Selector::parse("title").unwrap())
        .next()
        .map(|n| n.text().collect::<String>())
        .filter(|s| plugins::clean_part(s.trim()))
        .map(|s| http::clean(s.trim()))
        .unwrap_or_else(|| base.host_str().unwrap_or("Web files").into());
    let mut seeds = vec![];
    let mut seen = HashSet::new();
    let mut add = |u: Url, display: &str| -> Res<()> {
        if !seen.insert(u.clone()) {
            return Ok(());
        }
        if seeds.len() >= plugins::MAX_FILES {
            return Err("Page contains more than 5,000 downloads.".into());
        }
        let mut name = crate::names::meaningful(&u).unwrap_or_default();
        let display = display.trim();
        if name.is_empty()
            && plugins::clean_part(display)
            && display.contains('.')
            && types::category(display) != 9
        {
            name = http::clean(display);
        }
        seeds.push(Seed::new(u.as_str(), &name, &package));
        Ok(())
    };
    let selector = if service.is_some() {
        "a[href]"
    } else {
        "a[href],meta[itemprop='contentUrl'][content],link[rel~=enclosure][href],video[src],audio[src],video source[src],audio source[src],object[type='application/pdf'][data]"
    };
    for node in doc.select(&Selector::parse(selector).unwrap()) {
        let Some(u) = node
            .attr("href")
            .or_else(|| node.attr("src"))
            .or_else(|| node.attr("data"))
            .or_else(|| node.attr("content"))
            .and_then(|s| checked(s, base))
        else {
            continue;
        };
        if let Some(kind) = service {
            if kind == "IMDb video lists" {
                if let Some(video) = crate::clips::imdb_clip(base, &u) {
                    add(video, &node.text().collect::<String>())?;
                }
                continue;
            }
            if child_page(kind, base, &u) {
                add(u, &node.text().collect::<String>())?;
            }
            continue;
        }
        let same = u.origin() == base.origin();
        let ext = types::ext(u.path()).to_ascii_lowercase();
        let media =
            matches!(types::category(u.path()), 2..=4) && !matches!(ext.as_str(), "svg" | "ico");
        let file = matches!(types::category(u.path()), 1..=5)
            && !matches!(
                ext.as_str(),
                "html" | "htm" | "svg" | "xml" | "json" | "ico"
            );
        let wanted = match node.value().name() {
            "a" => {
                node.attr("download").is_some() && (same || file)
                    || same && file && types::category(u.path()) != 4
                    || !same
                        && (crate::public::recognised(&u)
                            || crate::hosts::bunkr_page(&u)
                            || crate::filester::route(&u).is_some()
                            || crate::gofile::share(&u).is_some()
                            || crate::pixeldrain::route(&u).is_some()
                            || crate::filehosts::route(&u).is_some()
                            || crate::hosts::playlist_id(&u).is_some()
                            || crate::hosts::video(&u).is_some()
                            || folder(&u).is_some())
            }
            "link" | "meta" => file,
            "object" => ext == "pdf",
            _ => media,
        };
        if wanted {
            add(u, node.attr("download").unwrap_or_default())?;
        }
    }
    if service.is_none() {
        let mut files = vec![];
        for item in doc
            .select(&Selector::parse("script[type='application/ld+json']").unwrap())
            .take(32)
        {
            let text = item.text().collect::<String>();
            if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
                structured(&v, 0, base, &mut files)?;
            }
        }
        for u in files {
            add(u, "")?;
        }
    }
    if seeds.is_empty() {
        return Err("No public file links were exposed. The source is still paused.".into());
    }
    Ok(seeds)
}
pub(crate) fn inspect(u: &Url, p: &Progress) -> Res<Found> {
    if folder(u).is_none() && !candidate(u) && !crate::directory::candidate(u) {
        return Err("Choose a supported public link.".into());
    }
    let (here, body) = plugins::html("Public listing", u, p, |v| {
        v.origin() == u.origin() && v.path() == u.path() && v.query() == u.query()
    })?;
    plugins::check(p)?;
    if crate::directory::candidate(&here) {
        let document = Html::parse_document(&body);
        if document
            .select(&Selector::parse("title,h1").unwrap())
            .any(|e| {
                let title = e.text().collect::<String>().trim().to_ascii_lowercase();
                title.starts_with("index of /")
                    || title.starts_with("directory listing for /")
                    || title.starts_with("directory index of /")
            })
        {
            return crate::directory::parse(&here, &body).map(Found::Many);
        }
    }
    parse(&here, &body).map(Found::Extras)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn static_sources_only_and_no_nested_fetch() {
        let u = http::parse("https://downloads.example.org/album/index.html").unwrap();
        assert!(candidate(&u));
        let html = r#"<title>Public album</title><a download href='a.zip'>One</a><a href='a.zip'>Twice</a>
        <a href='https://pixeldrain.com/l/Test1234'>List</a><video><source src='https://cdn.example.org/item.mp4'></video>
        <a href='https://site.example.org/account'>Ignore</a><a href='https://cdn.example.org/tracker.zip'>Ignore</a>
        <a href='/advert.exe'>Ignore</a><a href='http://127.0.0.1/secret.pdf'>Ignore</a><a href='/x.zip?token=redacted'>Ignore</a>
        <img src='/thumb.jpg'><a download href='https://localhost/a.mp4'>Skip</a>
        <script type='application/ld+json'>{"@graph":[{"@type":"AudioObject","contentUrl":"audio.ogg"},{"@type":"VideoObject","contentUrl":"/preview.mp4"}]}</script>
        <script>window.open("fake.zip")</script>"#;
        let got = parse(&u, html).unwrap();
        assert_eq!(got.len(), 4);
        assert!(got.iter().all(|s| s.package == "Public album"));
        for bad in [
            "<input type='password'>",
            "<div class='captcha'>",
            "<title>Access denied</title>",
            "<base href='https://evil.example.org/'>",
        ] {
            assert!(parse(&u, &format!("{bad}{html}")).is_err());
        }
    }
    #[test]
    fn clouds_only_link_their_own_children() {
        for (root, file, child) in [
            (
                "drive.google.com/drive/folders/ABCD",
                "/file/d/Foo/view?resourcekey=abc",
                "/drive/folders/DEF",
            ),
            (
                "www.mediafire.com/folder/ABCD/group",
                "/file/BDF123/doc.zip/file",
                "/folder/longerID/new",
            ),
            (
                "sourceforge.net/projects/demo/files/",
                "/projects/demo/files/a.zip/download",
                "/projects/demo/files/next/",
            ),
        ] {
            let u = http::parse(&format!("https://{root}")).unwrap();
            assert!(folder(&u).is_some());
            let html=format!("<a href='{file}'>File</a><a href='{child}'>Folder</a><a href='https://unrelated.example.org/other.zip' download></a>");
            let files = parse(&u, &html).unwrap();
            assert_eq!(files.len(), 2, "{root}");
        }
        assert!(!candidate(
            &http::parse("https://example.org/archive.mp4").unwrap()
        ));
    }
}
