//! Public, static album listings. Listing does not follow individual items.
//! A detail page is resolved only when its item is started.
use crate::{
    clipboard,
    hosts::{self, Plan, Seed},
    library::Res,
    plugins,
    transfer::{Job, Progress},
    transport as http, types,
};
use scraper::{Html, Selector};
use std::collections::HashSet;
use url::Url;

const NAME: &str = "Cyberdrop";
const DOMAINS: [&str; 5] = [
    "cyberdrop.cc",
    "cyberdrop.ch",
    "cyberdrop.cr",
    "cyberdrop.me",
    "cyberdrop.to",
];
const INCOMPLETE: &str = "No complete public album listing. Original link kept.";
const DETAIL: &str = "The page needs a public original. Check it in your browser.";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page<'a> {
    Album(&'a str),
    Item(&'a str),
}
pub(crate) fn page(u: &Url) -> Option<Page<'_>> {
    let h = u.host_str()?;
    if !DOMAINS.contains(&h.strip_prefix("www.").unwrap_or(h))
        || !plugins::safe(u)
        || u.fragment().is_some()
    {
        return None;
    }
    let path = u.path().trim_matches('/');
    let (kind, id) = path.split_once('/')?;
    if !plugins::slug(id) || id.len() < 3 {
        return None;
    }
    match kind {
        "a" => Some(Page::Album(id)),
        "f" | "d" | "v" => Some(Page::Item(id)),
        _ => None,
    }
}

pub(crate) fn original(u: &Url) -> bool {
    let Some(h) = u.host_str() else { return false };
    let Some((server, zone)) = h.split_once('.') else {
        return false;
    };
    if !DOMAINS.contains(&zone) || !plugins::safe(u) || u.fragment().is_some() {
        return false;
    }
    if server != "fs"
        && !server
            .strip_prefix("fs-")
            .is_some_and(|s| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let path = u.path().to_ascii_lowercase();
    if path.contains("thumb")
        || path.contains("preview")
        || path.contains("sample/")
        || path.contains("/ads/")
        || path.contains("placeholder")
    {
        return false;
    }
    matches!(
        types::ext(&path),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "mp4"
            | "webm"
            | "mov"
            | "m4v"
            | "mkv"
            | "avi"
            | "rar"
            | "7z"
            | "zip"
            | "pdf"
            | "avif"
            | "m4a"
            | "mp3"
            | "flac"
            | "wav"
    ) && clipboard::address(u.as_str()).is_some()
}
fn parse(base: &Url, text: &str, album: bool) -> Res<Vec<Seed>> {
    let doc = Html::parse_document(text);
    if !crate::public_pages::accessible(&doc)||doc.select(&Selector::parse("#password,.password-protected,.over18,[data-password-required=true],a[rel~=next],.pagination a,[data-next-page]").unwrap()).next().is_some(){
        return Err("Album needs a browser check or more pages. Original link kept.".into())
    }
    let title = doc
        .select(&Selector::parse("#title,.album-title,h1,title").unwrap())
        .find_map(|e| {
            let s = e.text().collect::<String>();
            let v = s.trim();
            (v.len() <= 200 && plugins::clean_part(v)).then(|| http::clean(v))
        })
        .unwrap_or_else(|| NAME.into());
    let mut total = None;
    if album {
        for node in doc.select(&Selector::parse("#totalFilesAmount, [data-total-files]").unwrap()) {
            let text = node.text().collect::<String>();
            let value = node.attr("data-total-files").unwrap_or(text.trim()).trim();
            let count = value
                .replace(',', "")
                .parse::<usize>()
                .map_err(|_| INCOMPLETE)?;
            if total.is_some_and(|n| n != count) || !(1..=plugins::MAX_FILES).contains(&count) {
                return Err(INCOMPLETE.into());
            }
            total = Some(count)
        }
    }
    let selector = if album {
        "#file-content a[href], #files a[href], .album-files a[href], .image-container a[href], .file-container a[href], a.image[href], a.file[href], a[download][href]"
    } else {
        "a[download][href],a#download[href],a#download-button[href],a.download-button[href],video[src],video source[src],audio[src],img[data-original]"
    };
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for el in doc.select(&Selector::parse(selector).unwrap()) {
        let Some(raw) = el
            .attr("href")
            .or_else(|| el.attr("data-original"))
            .or_else(|| el.attr("src"))
        else {
            continue;
        };
        let Ok(link) = base.join(raw) else { continue };
        let explicit = original(&link);
        if !(explicit || album && matches!(page(&link), Some(Page::Item(_)))) {
            continue;
        }
        let address = clipboard::address(link.as_str()).ok_or(INCOMPLETE)?;
        if !seen.insert(address.clone()) {
            continue;
        }
        let name = el
            .attr("download")
            .filter(|x| plugins::clean_part(x) && x.contains('.'))
            .map(http::clean)
            .or_else(|| crate::names::meaningful(&link))
            .unwrap_or_default();
        items.push(Seed::new(&address, &name, &title));
        if items.len() > plugins::MAX_FILES {
            return Err(INCOMPLETE.into());
        }
    }
    if album {
        if items.is_empty() || total.is_some_and(|n| n != items.len()) {
            return Err(INCOMPLETE.into());
        }
    } else if items.len() != 1 {
        return Err(DETAIL.into());
    }
    Ok(items)
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let kind = page(u)?;
    Some((|| {
        let (base, html) = plugins::html(NAME, u, p, |v| page(v) == Some(kind))?;
        let album = matches!(kind, Page::Album(_));
        let mut files = parse(&base, &html, album)?;
        if album {
            return Ok(Plan::Many(files));
        }
        let single = files.pop().ok_or(DETAIL)?;
        hosts::only(j, &single.url, &single.name)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_originals_are_scoped_and_checked_for_completeness() {
        let src = Url::parse("https://cyberdrop.me/a/demo").unwrap();
        let body = r#"<span id="totalFilesAmount">2</span><div id="files"><a href="/f/one"></a>
           <a href="https://fs-01.cyberdrop.me/two.jpg"></a><a href="/f/one"></a>
           <a href="https://fs-02.cyberdrop.me/thumbs/stub.jpg"></a></div>"#;
        assert_eq!(parse(&src, body, true).unwrap().len(), 2);
        for bad in [
            body.replace(">2<", ">3<"),
            body.replace("fs-01.cyberdrop.me", "fs-01.cyberdrop.me.example.org"),
            body.replace("two.jpg", "preview.jpg"),
            body.replace("two.jpg", "two.exe"),
            format!("{body}<input type=password>"),
            format!("{body}<a rel=next href='/more'>More</a>"),
        ] {
            assert!(parse(&src, &bad, true).is_err())
        }
        let item = r#"<a id="download" href="https://fs-12.cyberdrop.cr/movie.mp4"></a>"#;
        assert!(parse(&src, item, false).is_ok());
        for bad in [
            item.replace("fs-12", "advertising"),
            item.replace("https:", "http:"),
            format!("{item}<div class='countdown'></div>"),
            format!("{item}{}", item.replace("movie", "other")),
        ] {
            assert!(parse(&src, &bad, false).is_err());
        }
    }
}
