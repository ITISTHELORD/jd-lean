//! Extract links from a public text list or a paste only after Expand.
//! Never apply instructions from a page. Do not fetch any candidate target.
use crate::{
    clipboard, expand::Found, hosts::Seed, library::Res, plugins, transfer::Progress,
    transport as http,
};
use scraper::{Html, Selector};
use std::collections::HashSet;
use url::Url;

const LIMIT: usize = 500;
const TOO_MANY: &str = "More than 500 links on this page. Split the list and import it in parts.";
const INVALID: &str = "The public text could not be read. Use the original page.";
#[derive(Debug)]
pub(crate) struct Page {
    pub(crate) name: &'static str,
    request: Url,
    selector: Option<&'static str>,
}
pub(crate) fn page(u: &Url) -> Option<Page> {
    if !plugins::safe(u) || u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    let h = u.host_str()?;
    let domain = h.strip_prefix("www.").unwrap_or(h);
    let path = u.path().trim_matches('/');
    let single = plugins::slug(path)
        && path.len() >= 3
        && !matches!(
            path,
            "login"
                | "signup"
                | "register"
                | "download"
                | "raw"
                | "about"
                | "contact"
                | "privacy"
                | "terms"
                | "settings"
                | "password"
                | "private"
                | "support"
                | "archive"
                | "docs"
                | "faq"
                | "recent"
                | "popular"
                | "contact-us"
                | "users"
                | "public"
                | "home"
        );
    let (name, request, selector) = match domain {
        "pastebin.com" | "gist.github.com" => {
            let (label, url) = crate::shares::simple(u)?;
            if !matches!(label, "Pastebin" | "GitHub Gist") {
                return None;
            }
            (label, url, None)
        }
        "paste2.org" if single => (
            "Paste2",
            u.clone(),
            Some("#code, #content pre, ol.code, .paste-code"),
        ),
        "justpaste.it" if single => (
            "JustPaste.it",
            u.clone(),
            Some("#articleContent, article .article-content, #content article"),
        ),
        "paste.ee"
            if path
                .strip_prefix("p/")
                .is_some_and(|id| plugins::slug(id) && id.len() >= 4) =>
        {
            (
                "Paste.ee",
                u.clone(),
                Some("#paste-content, .paste-content, #paste pre, #sections pre"),
            )
        }
        _ if u.path().ends_with(".urls") || u.path().ends_with(".txt") => {
            // A domain's own API or file resolver must win over the optional generic list reader.
            if crate::public::recognised(u)
                || crate::hosts::bunkr_page(u)
                || crate::filehosts::route(u).is_some()
                || crate::families::route(u).is_some()
                || crate::filester::route(u).is_some()
                || crate::public_pages::route(u).is_some()
                || crate::megacloud::recognised(u)
                || crate::pixeldrain::host(h)
                || matches!(
                    domain,
                    "archive.org"
                        | "filebin.net"
                        | "gofile.io"
                        | "pcloud.com"
                        | "dropbox.com"
                        | "pastebin.com"
                        | "gist.github.com"
                )
            {
                return None;
            }
            ("Text list", u.clone(), None)
        }
        _ => return None,
    };
    Some(Page {
        name,
        request,
        selector,
    })
}
fn links(u: &Url, page: &Page, body: &str) -> Res<Vec<Seed>> {
    if body.len() > 1_000_000 || body.contains('\0') {
        return Err("Use a UTF-8 link page under 1 MB.".into());
    }
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    let mut record = |url: String| -> Res<()> {
        let v = http::parse(&url)?;
        if !plugins::safe(&v) || v == *u || v == page.request || !seen.insert(url.clone()) {
            return Ok(());
        }
        if list.len() == LIMIT {
            return Err(TOO_MANY.into());
        }
        let name = crate::names::meaningful(&v).unwrap_or_default();
        list.push(Seed::new(&url, &name, page.name));
        Ok(())
    };
    if let Some(selector) = page.selector {
        let doc = Html::parse_document(body);
        let gate=Selector::parse("input[type=password],.g-recaptcha,.h-captcha,.cf-turnstile,#challenge-form,#captcha,.captcha,iframe[src*='captcha'],[data-countdown],.paywall").unwrap();
        if doc.select(&gate).next().is_some() {
            return Err(INVALID.into());
        }
        let anchors = Selector::parse("a[href]").unwrap();
        let areas = Selector::parse(selector).unwrap();
        let mut budget = 0;
        for region in doc.select(&areas) {
            if region
                .ancestors()
                .filter_map(scraper::ElementRef::wrap)
                .any(|e| areas.matches(&e))
            {
                continue;
            }
            // Never import script, style, form, ad, comment, or hidden elements.
            let ignored=Selector::parse("script,style,template,form,noscript,aside,nav,footer,.comments,.advertisement,[hidden],[aria-hidden=true]").unwrap();
            let visible = |e: scraper::ElementRef<'_>| {
                !ignored.matches(&e)
                    && !e
                        .ancestors()
                        .filter_map(scraper::ElementRef::wrap)
                        .any(|a| ignored.matches(&a))
            };
            for a in region.select(&anchors).filter(|a| visible(*a)) {
                if let Some(link) = a.attr("href").and_then(clipboard::address) {
                    record(link)?;
                }
            }
            for node in region.descendants() {
                if let Some(t) = node.value().as_text() {
                    if !node
                        .parent()
                        .and_then(scraper::ElementRef::wrap)
                        .is_some_and(&visible)
                    {
                        continue;
                    }
                    budget += t.len();
                    if budget > 1_000_000 {
                        return Err(INVALID.into());
                    }
                    let found = clipboard::links_bounded(t, LIMIT + 1);
                    if found.len() > LIMIT {
                        return Err(TOO_MANY.into());
                    }
                    for link in found {
                        record(link)?;
                    }
                }
            }
        }
    } else {
        let text = body.trim_start_matches('\u{feff}').trim();
        if text.starts_with('<')
            || text.starts_with('{')
            || text.starts_with('[') && text.contains("\"text\":")
            || text.contains("#EXT-X-")
        {
            return Err(INVALID.into());
        }
        let found = clipboard::links_bounded(text, LIMIT + 1);
        if found.len() > LIMIT {
            return Err(TOO_MANY.into());
        }
        for link in found {
            record(link)?;
        }
    }
    if list.is_empty() {
        return Err("No public HTTPS links were found. The original is still paused.".into());
    }
    Ok(list)
}
pub(crate) fn inspect(u: &Url, p: &Progress) -> Res<Found> {
    let source = page(u).ok_or(INVALID)?;
    let link = &source.request;
    let (_, text) = if source.selector.is_some() {
        plugins::html(source.name, link, p, |v| v == link)?
    } else {
        plugins::body(source.name, link, p, |v| v == link, None)?
    };
    plugins::check(p)?;
    links(u, &source, &text).map(Found::Extras)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_links_without_action_or_subrequests() {
        let u = http::parse("https://pastebin.com/abcd1234").unwrap();
        let source = page(&u).unwrap();
        assert_eq!(source.request.as_str(), "https://pastebin.com/raw/abcd1234");
        let text="One https://example.org/a.zip\nhttps://localhost/a\nhttps://demo.example.org/?token=fake\nhttps://pastebin.com/abcd1234\nhttps://example.org/a.zip\nhttps://pixeldrain.com/l/List001";
        let a = links(&u, &source, text).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].name, "a.zip");
        let v = http::parse("https://justpaste.it/abcd").unwrap();
        let doc = r#"<a href="https://elsewhere.example.org/wrong">Header</a><div id="articleContent"><a href="https://example.org/a">A</a><pre>https://demo.example.org/b.txt</pre><script>https://example.org/script</script><nav>https://example.org/nav</nav><div hidden>https://example.org/hidden</div></div>"#;
        let entries = links(&v, &page(&v).unwrap(), doc).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(links(
            &v,
            &page(&v).unwrap(),
            &format!("<input type=password>{doc}")
        )
        .is_err());
        assert!(page(&http::parse("https://paste2.org/home").unwrap()).is_none());
        assert!(page(&http::parse("https://justpaste.it.example.org/abc").unwrap()).is_none());
        assert!(page(&http::parse("https://example.org/data.txt?token=fake").unwrap()).is_none());
        let long = (0..501)
            .map(|i| format!("https://example.org/{i}.png\n"))
            .collect::<String>();
        assert!(links(&u, &source, &long).is_err());
    }
}
