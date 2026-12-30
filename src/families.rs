//! Shared, deliberately limited public-page handlers. The list is a snapshot of
//! domain labels, not copied plugin bytecode. A recognized page is not proof
//! that the visitor has permission or that a public download is present.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    plugins::{self, at, slug},
    transfer::{Job, Progress},
    transport as http,
};
use scraper::{Html, Selector};
use std::{collections::HashSet, sync::OnceLock};
use url::Url;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Family {
    Xfs,
    Yeti,
    Kvs,
}
use Family::*;
pub(crate) fn table() -> &'static [(&'static str, Family)] {
    static MAP: OnceLock<Vec<(&str, Family)>> = OnceLock::new();
    MAP.get_or_init(|| {
        include_str!("public_domains.tsv")
            .lines()
            .filter_map(|s| {
                let (key, group) = s.split_once('\t')?;
                Some((
                    key,
                    match group {
                        "Xfs" => Xfs,
                        "Yeti" => Yeti,
                        "Kvs" => Kvs,
                        _ => return None,
                    },
                ))
            })
            .collect()
    })
    .as_slice()
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Page {
    pub family: Family,
    domain: &'static str,
    pub folder: bool,
}
impl Page {
    pub(crate) fn label(self) -> &'static str {
        match (self.family, self.folder) {
            (Xfs, true) => "XFileSharing folders",
            (Xfs, false) => "XFileSharing",
            (Yeti, true) => "YetiShare folders",
            (Yeti, false) => "YetiShare",
            (Kvs, _) => "KVS video",
        }
    }
}
pub(crate) fn route(u: &Url) -> Option<Page> {
    if !plugins::safe(u) {
        return None;
    }
    let h = u.host_str()?;
    let domain = h.strip_prefix("www.").unwrap_or(h);
    let list = table();
    let (domain, family) = list[list.binary_search_by_key(&domain, |(s, _)| *s).ok()?];
    let path = u.path().trim_matches('/');
    let mut parts = path.split('/');
    let first = parts.next()?;
    let second = parts.next();
    let folder = (matches!(family, Xfs | Yeti)
        && matches!(
            first,
            "users" | "folder" | "public" | "folders" | "folderView"
        )
        || family == Yeti && first == "shared")
        && second.is_some_and(slug);
    if !folder {
        let valid = match family {
            Xfs => {
                let id = first
                    .strip_prefix("embed-")
                    .unwrap_or(first)
                    .trim_end_matches(".html");
                (id.len() == 12 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
                    || (matches!(first, "d" | "f" | "e" | "v" | "download")
                        && second.is_some_and(|s| s.len() == 12 && slug(s)))
            }
            Yeti => {
                (3..=24).contains(&first.len())
                    && first.bytes().all(|c| c.is_ascii_alphanumeric())
                    && !matches!(
                        first,
                        "account"
                            | "login"
                            | "logout"
                            | "register"
                            | "premium"
                            | "password"
                            | "contact"
                            | "privacy"
                            | "abuse"
                            | "terms"
                            | "profile"
                            | "faq"
                            | "support"
                            | "help"
                            | "upgrade"
                            | "upload"
                    )
                    && !first.contains('.')
            }
            Kvs => {
                matches!(
                    first,
                    "video" | "videos" | "embed" | "watch" | "movies" | "movie"
                ) && second.is_some_and(|v| slug(v.trim_end_matches(".html")))
            }
        };
        if !valid
            || matches!(
                u.path().to_ascii_lowercase().rsplit('.').next(),
                Some("mp4" | "webm" | "m3u8" | "mpd" | "jpg" | "png" | "mkv")
            )
        {
            return None;
        }
    }
    Some(Page {
        family,
        domain,
        folder,
    })
}
fn blocked(doc: &Html) -> bool {
    if doc.select(&Selector::parse("input[type=password], iframe[src*='captcha'], .captcha, .g-recaptcha, .h-captcha, .cf-turnstile, #challenge-form, form[action*='login'] input[type='password'], #countdown, #countdown_str, #captcha").unwrap()).next().is_some(){return true}
    let mut msg = String::new();
    for x in doc.select(&Selector::parse("title,h1,h2,.alert,.error").unwrap()) {
        if msg.len() > 8192 {
            break;
        }
        for t in x.text() {
            msg.extend(t.chars().take(500));
        }
    }
    let lower = msg.to_lowercase();
    [
        "just a moment",
        "file not found",
        "file has been deleted",
        "access denied",
        "verify you are",
        "not available",
        "captcha",
        "premium only",
        "premium required",
        "download limit",
        "login required",
        "password protected",
    ]
    .iter()
    .any(|x| lower.contains(x))
}
// Only an explicit Expand can follow a folder. A child folder remains a paused
// row until its own Expand. Never execute provider JavaScript or submit forms.
struct Listing {
    files: Vec<Seed>,
    next: Option<Url>,
    total: Option<usize>,
}
fn number(s: &str) -> Option<usize> {
    (s.len() <= 8 && s.bytes().all(|c| c.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}
fn cursor(u: &Url) -> Option<(Url, usize)> {
    let mut origin = u.clone();
    if u.fragment().is_some() || !plugins::safe(u) {
        return None;
    }
    let mut page = None;
    let base = u.path().trim_end_matches('/');
    if let Some((path, n)) = base.rsplit_once("/page/") {
        page = Some(number(n)?);
        origin.set_path(path);
    } else {
        origin.set_path(base)
    }
    let mut keep = Vec::new();
    for (key, value) in u.query_pairs() {
        if key == "page" {
            if page.is_some() {
                return None;
            }
            page = Some(number(&value)?);
        } else {
            keep.push((key, value))
        }
    }
    origin.set_query(None);
    if !keep.is_empty() {
        origin.query_pairs_mut().extend_pairs(keep);
    }
    let n = page.unwrap_or(1);
    (n > 0).then_some((origin, n))
}
fn next_page(u: &Url, doc: &Html) -> Res<Option<Url>> {
    let (base, num) = cursor(u).ok_or("Unsupported folder page address.")?;
    let mut next = None;
    let mut ahead = false;
    let pages = Selector::parse(
        "a[rel~=next],link[rel~=next],a.next,.pagination a,.pager a,[data-next-page]",
    )
    .unwrap();
    let err = "Unclear folder pagination. The original link was kept.";
    for a in doc.select(&pages) {
        if a.attr("aria-disabled") == Some("true") || a.value().classes().any(|c| c == "disabled") {
            continue;
        }
        let required = a
            .attr("rel")
            .is_some_and(|s| s.split_ascii_whitespace().any(|r| r == "next"))
            || a.value().classes().any(|c| c == "next")
            || a.attr("data-next-page").is_some()
            || a.text()
                .collect::<String>()
                .trim()
                .eq_ignore_ascii_case("next");
        let Some(target) = a.attr("href").or_else(|| a.attr("data-next-page")) else {
            if required {
                return Err(err.into());
            }
            continue;
        };
        if !required && !(target.contains("page=") || target.contains("/page/")) {
            continue;
        }
        if target.len() > 8192 || target.contains('\\') || target.chars().any(char::is_control) {
            return Err(err.into());
        }
        let address = if a.attr("href").is_none() && number(target) == Some(num + 1) {
            let mut addr = base.clone();
            addr.query_pairs_mut().append_pair("page", target);
            addr
        } else {
            u.join(target).map_err(|_| err)?
        };
        let (origin, n) = cursor(&address).ok_or(err)?;
        if origin != base || (required && n != num + 1) {
            return Err(err.into());
        }
        if n > num {
            ahead = true
        }
        if n == num + 1 {
            if next.as_ref().is_some_and(|v| v != &address) {
                return Err(err.into());
            }
            next = Some(address)
        }
    }
    if ahead && next.is_none() {
        return Err(err.into());
    }
    if next.is_none()
        && doc
            .select(
                &Selector::parse("a[onclick*='loadImages'],[data-load-more],.load-more").unwrap(),
            )
            .any(|n| {
                n.attr("data-load-more").is_some()
                    || n.value().classes().any(|s| s == "load-more")
                    || n.text().collect::<String>().to_lowercase().contains("next")
            })
    {
        return Err("The remaining files need a browser. Original link kept.".into());
    }
    Ok(next)
}
fn folder_items(page: Page, u: &Url, doc: &Html, title: &str) -> Res<Listing> {
    let next = next_page(u, doc)?;
    let total = doc
        .select(&Selector::parse("[data-total-items], .file-list[data-total]").unwrap())
        .next()
        .and_then(|a| a.attr("data-total-items").or_else(|| a.attr("data-total")))
        .map(|x| number(x).ok_or("Unclear folder size."))
        .transpose()?;
    if total.is_some_and(|t| t > plugins::MAX_FILES) {
        return Err("Folder exceeds 5,000 items.".into());
    }
    let selectors=Selector::parse("table a[href],.file-list a[href],.fileList a[href],a.fileName,a[data-filename],a.file-link,a.folder-link,[dtfullurl],[data-file-url]").unwrap();
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for a in doc.select(&selectors) {
        let direct = a.attr("dtfullurl").or_else(|| a.attr("data-file-url"));
        let explicit = direct.is_some()
            || a.attr("data-filename").is_some()
            || a.value()
                .classes()
                .any(|c| matches!(c, "file-link" | "fileName" | "folder-link"));
        let Some(mut link) = direct
            .or_else(|| a.attr("href"))
            .and_then(|s| u.join(s.trim()).ok())
        else {
            if explicit {
                return Err("Invalid shared file. Folder kept.".into());
            }
            continue;
        };
        link.set_fragment(None);
        let Some(child) =
            route(&link).filter(|v| v.domain == page.domain && v.family == page.family)
        else {
            if explicit {
                return Err("Unrecognised shared file. Folder kept.".into());
            }
            continue;
        };
        if child.folder && (!explicit || cursor(&link).map(|p| p.0) == cursor(u).map(|p| p.0)) {
            continue;
        }
        let url = crate::clipboard::address(link.as_str())
            .ok_or("A folder link cannot be stored safely.")?;
        if !seen.insert(url.clone()) {
            continue;
        }
        let text = a
            .attr("dtfilename")
            .or_else(|| a.attr("data-filename"))
            .map(String::from)
            .unwrap_or_else(|| a.text().collect::<String>());
        let text = text.trim();
        let name = if plugins::clean_part(text) && (child.folder || text.contains('.')) {
            http::clean(text)
        } else {
            http::guess(&link)
        };
        files.push(Seed::new(&url, &name, title));
        if files.len() > plugins::MAX_FILES {
            return Err("Folder exceeds 5,000 items.".into());
        }
    }
    if files.is_empty() {
        return Err("No public files on this page. Original folder kept.".into());
    }
    Ok(Listing { files, next, total })
}
fn parse(page: Page, u: &Url, body: &str) -> Res<Listing> {
    if route(u) != Some(page) {
        return Err("Unrecognised page for this plugin.".into());
    }
    let doc = Html::parse_document(body);
    if blocked(&doc) {
        return Err("This page needs a browser check, a wait or sign-in. Link kept.".into());
    }
    let title = doc
        .select(&Selector::parse("h1,.folder-title").unwrap())
        .next()
        .map(|n| n.text().collect::<String>().trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() < 220)
        .unwrap_or_else(|| page.label().into());
    if page.folder {
        return folder_items(page, u, &doc, &title);
    }
    let choices:&[(&str,&str)]=match page.family{
        Xfs=>&[("a#downloadbtn, a.downloadbtn, a#direct_link, #direct_link a, a#download-link, a.download_link, a[download]","href"),("video source[src], video[src]","src")],
        Yeti=>&[("a#downloadFile, a.downloadFile, a.download-button, a.downloadButton, a.downloadLink, a[download]","href")],
        Kvs=>&[("video source[src],video[src]","src"),("a[download],.download a[href]","href")],
    };
    for &(sel, k) in choices {
        for node in doc.select(&Selector::parse(sel).unwrap()) {
            let Some(target) = node.attr(k).and_then(|s| u.join(s).ok()) else {
                continue;
            };
            let path = target.path().to_ascii_lowercase();
            if !plugins::safe(&target)
                || !at(target.host_str().unwrap_or_default(), page.domain)
                || target == *u
                || path == "/"
                || [
                    "/preview",
                    "/thumb",
                    "/ad/",
                    "/login",
                    "/account",
                    "/premium",
                    "/sample",
                    "/register",
                    "/captcha",
                ]
                .iter()
                .any(|x| path.contains(x))
                || matches!(
                    crate::types::ext(&path),
                    "html" | "htm" | "mpd" | "m3u8" | "js" | "css"
                )
            {
                continue;
            }
            if k == "src" || page.family == Kvs {
                if !matches!(crate::types::ext(&path), "mp4" | "webm" | "mkv" | "m4v") {
                    continue;
                }
            } else if !node.attr("download").is_some_and(plugins::clean_part)
                && crate::types::category(&path) == 9
                && !path.contains("/download/")
                && !path.contains("/dl/")
            {
                continue;
            }
            let name = node
                .attr("download")
                .filter(|s| plugins::clean_part(s))
                .unwrap_or("");
            return Ok(Listing {
                files: vec![Seed::new(target.as_str(), name, &title)],
                next: None,
                total: None,
            });
        }
    }
    Err(format!(
        "{} · no public file exposed. A provider-specific browser step may be required.",
        page.label()
    ))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let page = route(u)?;
    Some((|| {
        let mut current = u.clone();
        let mut visited = HashSet::new();
        let mut known = HashSet::new();
        let mut expected = None;
        let mut files = Vec::new();
        let mut total_bytes = 0usize;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
        for _ in 0..25 {
            plugins::check(p)?;
            if !visited.insert(current.clone()) || std::time::Instant::now() >= until {
                return Err("Folder scan repeated or timed out. Original link kept.".into());
            }
            let (base, body) = plugins::html(page.label(), &current, p, |v| {
                route(v) == Some(page)
                    && (!page.folder || (cursor(v).is_some() && cursor(v) == cursor(&current)))
            })?;
            total_bytes += body.len();
            if total_bytes > 24 * 1024 * 1024 {
                return Err("Folder exceeds the page size limit.".into());
            }
            let mut list = parse(page, &base, &body)?;
            if !page.folder {
                let single = list.files.pop().ok_or("Missing public file.")?;
                return hosts::only(j, &single.url, &single.name);
            }
            if let Some(size) = list.total {
                if expected.is_some_and(|x| x != size) {
                    return Err("Folder changed size. Expand again.".into());
                }
                expected = Some(size);
            }
            let start = files.len();
            for item in list.files {
                if known.insert(item.url.clone()) {
                    files.push(item)
                }
                if files.len() > plugins::MAX_FILES {
                    return Err("Folder exceeds 5,000 items.".into());
                }
            }
            if files.len() == start {
                return Err("Same files repeated. Original folder kept.".into());
            }
            if let Some(addr) = list.next {
                current = addr;
                continue;
            }
            if expected.is_some_and(|n| n != files.len()) {
                return Err("Incomplete folder listing. Original link kept.".into());
            }
            return Ok(Plan::Many(files));
        }
        Err("Folder exceeds 25 pages. Original link kept.".into())
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_dispatch_rows_and_spoofs() {
        assert_eq!(table().len(), 842);
        assert!(table().windows(2).all(|s| s[0].0 < s[1].0));
        for &(host, family) in table() {
            let tail = match family {
                Xfs => "abc123xyz987/example.zip.html",
                Kvs => "videos/123/demo/",
                Yeti => "Abc1/Example.zip",
            };
            let url = http::parse(&format!("https://{host}/{tail}")).unwrap();
            let page = route(&url).unwrap_or_else(|| panic!("{host}"));
            assert_eq!(family, page.family);
            assert_eq!(host, page.domain);
            assert!(
                route(&http::parse(&format!("https://{host}.example/{tail}")).unwrap()).is_none()
            );
            assert!(route(&http::parse(&format!("https://{host}:444/{tail}")).unwrap()).is_none());
            assert!(route(&http::parse(&format!("https://{host}/login")).unwrap()).is_none());
        }
    }
    #[test]
    fn only_explicit_public_links() {
        for (f, tail, html) in [
            (
                Xfs,
                "abc123xyz987",
                r#"<a id="downloadbtn" href="/dl/file.zip">Download</a>"#,
            ),
            (
                Yeti,
                "abc123",
                r#"<a class="downloadButton" href="/download/zipfile">Download</a>"#,
            ),
            (
                Kvs,
                "videos/123/demo",
                r#"<video><source src="/full/clip.mp4"></video>"#,
            ),
        ] {
            let h = table().iter().find(|(_, k)| *k == f).unwrap().0;
            let u = http::parse(&format!("https://{h}/{tail}")).unwrap();
            let page = route(&u).unwrap();
            let result = parse(page, &u, html).unwrap();
            assert!(result.files[0].url.starts_with(&format!("https://{h}/")));
            for block in [
                r#"<input type="password">"#,
                "<h1>Premium only</h1>",
                r#"<div class="g-recaptcha"></div>"#,
                r#"<div id="countdown"></div>"#,
            ] {
                assert!(parse(page, &u, &format!("{block}{html}")).is_err());
            }
            assert!(parse(page, &u, &html.replace("=\"/", "=\"https://other.invalid/")).is_err());
            assert!(parse(
                page,
                &u,
                "<a href='https://unrelated.example/file.zip'>Download</a>"
            )
            .is_err());
            if f != Kvs {
                let base = http::parse(&format!("https://{h}/folder/demo")).unwrap();
                let folder = route(&base).unwrap();
                assert!(folder.folder);
                let body=format!("<table><tr><td><a href='/{tail}'>File.zip</a><a href='/{tail}'>dup</a></td></tr></table>");
                let files = parse(folder, &base, &body).unwrap().files;
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name, "File.zip");
                assert!(parse(folder, &base, &format!("{body}<a rel='next'></a>")).is_err());
            }
        }
    }
}
