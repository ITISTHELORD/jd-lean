//! Public file pages. Parse only the host's download control. No form submission,
//! page scripting, executable redirects, accounts, browser state or page evaluation.
use crate::{
    hosts::{self, Plan},
    library::Res,
    plugins::{self, at, slug},
    transfer::{Job, Progress},
    transport as http,
};
use scraper::{Html, Selector};
use url::Url;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Page {
    MediaFire,
    Fast,
    Sendspace,
    Imgur,
    Postimg,
    Imgbox,
    Imagebam,
    Ibb,
    Kraken,
}
impl Page {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::MediaFire => "MediaFire",
            Self::Fast => "FuckingFast",
            Self::Sendspace => "Sendspace",
            Self::Imgur => "Imgur",
            Self::Postimg => "Postimages",
            Self::Imgbox => "imgbox",
            Self::Imagebam => "ImageBam",
            Self::Ibb => "ImgBB",
            Self::Kraken => "KrakenFiles",
        }
    }
    fn targets(self, url: &Url) -> bool {
        if !plugins::safe(url) {
            return false;
        }
        let domain = url.host_str().unwrap_or_default();
        let path = url.path().to_ascii_lowercase();
        if path == "/"
            || [
                "/thumb/",
                "/thumbs/",
                "/thumbnail/",
                "/placeholder",
                "/preview/",
                "/static/",
                "/assets/",
                "/logo.",
                "/advert",
            ]
            .iter()
            .any(|k| path.contains(k))
        {
            return false;
        }
        match self {
            Self::MediaFire => {
                at(domain, "mediafire.com")
                    && (domain.starts_with("download") || domain.starts_with("dl"))
                    && path.matches('/').count() >= 2
            }
            Self::Fast => {
                at(domain, "fuckingfast.co")
                    && (path.starts_with("/dl/")
                        || path.starts_with("/download/")
                        || path.starts_with("/f/")
                        || path.starts_with("/file/"))
            }
            Self::Sendspace => {
                at(domain, "sendspace.com")
                    && (domain.starts_with("fs")
                        || path.starts_with("/get/")
                        || path.starts_with("/file/"))
                    && domain != "www.sendspace.com"
            }
            Self::Imgur => domain == "i.imgur.com" && is_media(&path),
            Self::Postimg => domain == "i.postimg.cc" && is_media(&path),
            Self::Imgbox => {
                at(domain, "imgbox.com") && domain.starts_with("images") && is_media(&path)
            }
            Self::Imagebam => {
                at(domain, "imagebam.com") && domain.starts_with("images") && is_media(&path)
            }
            Self::Ibb => domain == "i.ibb.co" && is_media(&path),
            Self::Kraken => {
                at(domain, "krakenfiles.com")
                    && (path.starts_with("/download/") || path.starts_with("/get/"))
            }
        }
    }
}
fn is_media(path: &str) -> bool {
    matches!(
        path.rsplit('.').next(),
        Some("jpg" | "jpeg" | "png" | "webp" | "gif" | "avif" | "mp4" | "webm" | "bmp" | "tiff")
    )
}
pub(crate) fn route(u: &Url) -> Option<Page> {
    if !plugins::safe(u) {
        return None;
    }
    let h = u.host_str()?;
    let h = h.strip_prefix("www.").unwrap_or(h);
    let path = u.path().trim_matches('/');
    let mut parts = path.split('/');
    let first = parts.next()?;
    match h {
        "mediafire.com"
            if matches!(
                first,
                "file" | "view" | "file_premium" | "download" | "listen" | "watch" | "play"
            ) && parts.next().is_some_and(slug) =>
        {
            Some(Page::MediaFire)
        }
        "mediafire.com" if path.is_empty() && u.query().is_some_and(slug) => Some(Page::MediaFire),
        "fuckingfast.co"
            if path.len() == 12
                && path
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) =>
        {
            Some(Page::Fast)
        }
        "sendspace.com"
            if first == "file" && parts.next().is_some_and(slug) && parts.next().is_none() =>
        {
            Some(Page::Sendspace)
        }
        "imgur.com"
            if (5..=12).contains(&path.len())
                && path.bytes().all(|c| c.is_ascii_alphanumeric())
                && !matches!(
                    path,
                    "upload" | "signin" | "register" | "search" | "about" | "gallery" | "random"
                ) =>
        {
            Some(Page::Imgur)
        }
        "postimg.cc" if slug(path) => Some(Page::Postimg),
        "imgbox.com" if slug(path) => Some(Page::Imgbox),
        "imagebam.com" if matches!(first, "image" | "view") && parts.next().is_some_and(slug) => {
            Some(Page::Imagebam)
        }
        "ibb.co" if slug(path) => Some(Page::Ibb),
        "krakenfiles.com" if first == "view" && parts.next().is_some_and(slug) => {
            Some(Page::Kraken)
        }
        _ => None,
    }
}
fn html_page(u: &Url) -> bool {
    route(u).is_some()
}
fn button(kind: Page, base: &Url, body: &str) -> Res<Url> {
    let doc = Html::parse_document(body);
    if doc.select(&Selector::parse("input[type=password], .cf-turnstile, #challenge-form, .g-recaptcha, .h-captcha, iframe[src*='captcha']").unwrap()).next().is_some()
        || body.contains("challenges.cloudflare.com/turnstile/") || body.contains("<title>Just a moment"){
        return Err(format!("{} needs a browser check or password. Open the original page.",kind.label()));
    }
    let pairs: &[(&str, &str)] = match kind {
        Page::MediaFire => &[("a#downloadButton, a.input.popsok, a[download]", "href")],
        Page::Fast => &[(
            "a[download], a#download, a.download, a#downloadButton",
            "href",
        )],
        Page::Sendspace => &[("a#download_button, a#downloadButton, a[download]", "href")],
        Page::Kraken => &[("a#download-button, a[download], a.download-button", "href")],
        Page::Postimg => &[
            ("a#download, a[download]", "href"),
            ("img#main-image", "src"),
        ],
        Page::Imgbox => &[("img#img", "src"), ("a[download]", "href")],
        Page::Imagebam => &[
            ("img.main-image, img#image", "src"),
            ("a[download]", "href"),
        ],
        Page::Imgur | Page::Ibb => &[
            ("a[download]", "href"),
            (
                "meta[property='og:video'],meta[property='og:video:url']",
                "content",
            ),
            ("img#image-viewer, .image-viewer-main img", "src"),
            ("meta[property='og:image']", "content"),
        ],
    };
    let allowed = |s: &str| base.join(s).ok().filter(|v| kind.targets(v) && v != base);
    for &(sel, k) in pairs {
        for node in doc.select(&Selector::parse(sel).unwrap()) {
            if let Some(url) = node.attr(k).and_then(allowed) {
                return Ok(url);
            }
        }
    }
    // A published window.open("literal") download button is a URL, not a VM.
    if kind == Page::Fast {
        let mut options = std::collections::HashSet::new();
        for (i, _) in body.match_indices("window.open(") {
            let text = body[i + 12..].trim_start();
            let Some(q) = text.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
                continue;
            };
            let Some((raw, rest)) = text[1..].split_once(q) else {
                continue;
            };
            if !rest.trim_start().starts_with([')', ','])
                || raw.len() > 8192
                || !raw.starts_with("https://")
                || raw.contains('\\')
            {
                continue;
            }
            if let Some(url) = allowed(raw) {
                options.insert(url);
            }
        }
        if options.len() == 1 {
            return Ok(options.into_iter().next().unwrap());
        }
    }
    Err(format!(
        "{} · no public file button. Check access or use a direct download link.",
        kind.label()
    ))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let kind = route(u)?;
    Some((|| {
        let (base, body) = plugins::body(kind.label(), u, p, html_page, None)?;
        if route(&base) != Some(kind) {
            return Err("Provider page changed services.".into());
        }
        let direct = button(kind, &base, &body)?;
        let name = if kind == Page::Fast {
            Html::parse_document(&body)
                .select(&Selector::parse("meta[property='og:title']").unwrap())
                .next()
                .and_then(|e| e.attr("content"))
                .filter(|v| v.contains('.') && plugins::clean_part(v))
                .map(http::clean)
                .unwrap_or_default()
        } else {
            String::new()
        };
        hosts::only(j, direct.as_str(), &name)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_buttons() {
        for (source, control, want) in [
            (
                "mediafire.com/file/sample/file.zip/file",
                r#"<a id="downloadButton" href="https://download01.mediafire.com/key/sample/file.zip">Download</a>"#,
                "download01.mediafire.com",
            ),
            (
                "sendspace.com/file/sample",
                r#"<a id="download_button" href="https://fs23.sendspace.com/get/abc/sample.zip">Download</a>"#,
                "fs23.sendspace.com",
            ),
            (
                "fuckingfast.co/abc123xyz789",
                r#"<button onclick='window.open("https://files.fuckingfast.co/f/abc/file.zip")'>Download</button>"#,
                "files.fuckingfast.co",
            ),
            (
                "imgur.com/Sample1",
                r#"<meta property="og:image" content="https://i.imgur.com/Sample1.png">"#,
                "i.imgur.com",
            ),
            (
                "postimg.cc/Sample1",
                r#"<img id="main-image" src="https://i.postimg.cc/Example/file.jpg">"#,
                "i.postimg.cc",
            ),
            (
                "imgbox.com/Sample1",
                r#"<img id="img" src="https://images2.imgbox.com/ex/file.jpg">"#,
                "images2.imgbox.com",
            ),
            (
                "imagebam.com/view/Test",
                r#"<img class="main-image" src="https://images2.imagebam.com/ex/file.jpg">"#,
                "images2.imagebam.com",
            ),
            (
                "ibb.co/Sample1",
                r#"<meta property="og:image" content="https://i.ibb.co/Example/demo.png">"#,
                "i.ibb.co",
            ),
            (
                "krakenfiles.com/view/Test/file.html",
                r#"<a download href="https://d.krakenfiles.com/download/key/zip">file</a>"#,
                "d.krakenfiles.com",
            ),
        ] {
            let u = http::parse(&format!("https://{source}")).unwrap();
            let kind = route(&u).unwrap();
            let target = button(kind, &u, control).unwrap();
            assert_eq!(target.host_str().unwrap(), want);
            assert!(button(kind, &u, &control.replace(want, &format!("{want}.example"))).is_err());
            assert!(button(
                kind,
                &u,
                &format!("<div class='cf-turnstile'></div>{control}")
            )
            .is_err());
            assert!(button(kind, &u, &control.replace("https:", "http:")).is_err());
        }
    }
    #[test]
    fn no_javascript_or_session_recovery() {
        let u = http::parse("https://fuckingfast.co/abc123xyz789").unwrap();
        for script in [
            r#"window.open("https://files.fuckingfast.co/f/" + id)"#,
            r#"window.open("https://files.fuckingfast.co.evil.example/f/ad")"#,
            r#"window.open("https://other.invalid/f/ad")"#,
            r#"window.open("https://files.fuckingfast.co/f/a");window.open("https://files.fuckingfast.co/f/b")"#,
        ] {
            assert!(button(Page::Fast, &u, script).is_err());
        }
        assert!(
            route(&http::parse("https://mediafire.com.evil.example/file/abc").unwrap()).is_none()
        );
    }
}
