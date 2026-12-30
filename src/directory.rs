//! Explicit inspection for public Apache/nginx/Python indexes. A single
//! expansion only reads the chosen folder. Subfolders remain paused.
use crate::{hosts::Seed, library::Res, plugins, transport as http};
use scraper::{Html, Selector};
use std::collections::HashSet;
use url::Url;
pub(crate) fn candidate(u: &Url) -> bool {
    plugins::safe(u)
        && u.query().is_none()
        && u.fragment().is_none()
        && u.path().ends_with('/')
        && match crate::support::route(u, "").service {
            "Other web links" => true,
            "Reference sites" => crate::site_index::eligible(u),
            _ => false,
        }
}
fn segment(s: &str) -> Option<String> {
    let s = percent_encoding::percent_decode_str(s).decode_utf8().ok()?;
    if !plugins::clean_part(&s)
        || s.starts_with('.')
        || s.trim() != s
        || s.contains([':', '%', '?', '#'])
    {
        return None;
    }
    Some(s.into_owned())
}
pub(crate) fn parse(base: &Url, body: &str) -> Res<Vec<Seed>> {
    if !candidate(base) {
        return Err("Use a public HTTPS directory link ending with a slash.".into());
    }
    let doc = Html::parse_document(body);
    if doc
        .select(
            &Selector::parse("input[type=password],#challenge-form,.g-recaptcha,.cf-turnstile")
                .unwrap(),
        )
        .next()
        .is_some()
    {
        return Err("The directory needs a browser check.".into());
    }
    let recognised = doc.select(&Selector::parse("title,h1").unwrap()).any(|n| {
        let text = n.text().collect::<String>().trim().to_ascii_lowercase();
        text.starts_with("index of /")
            || text.starts_with("directory listing for /")
            || text.starts_with("directory index of /")
    });
    if !recognised {
        return Err("No public directory index found. The link was kept.".into());
    }
    if doc
        .select(&Selector::parse("a[rel~=next],.pagination a,.pager .next").unwrap())
        .next()
        .is_some()
    {
        return Err("This index has several pages. The link was kept for review.".into());
    }
    let group = base
        .path()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(segment)
        .unwrap_or_else(|| base.host_str().unwrap_or("Web directory").into());
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    for a in doc.select(&Selector::parse("a[href]").unwrap()) {
        let Some(s) = a.attr("href") else { continue };
        if s.contains(['?', '#', '\\'])
            || s.contains("..")
            || s.starts_with("//")
            || s.contains(char::is_control)
        {
            continue;
        }
        let Ok(url) = base.join(s) else { continue };
        if url.origin() != base.origin() || !plugins::safe(&url) || url == *base {
            continue;
        }
        let Some(tail) = url.path().strip_prefix(base.path()) else {
            continue;
        };
        let Some(name) = segment(tail.strip_suffix('/').unwrap_or(tail)) else {
            continue;
        };
        let Some(link) = crate::clipboard::address(url.as_str()) else {
            continue;
        };
        if !seen.insert(link.clone()) {
            continue;
        }
        let name = if url.path().ends_with('/') {
            format!("Folder · {name}")
        } else {
            http::clean(&name)
        };
        list.push(Seed::new(&link, &name, &group));
        if list.len() > plugins::MAX_FILES {
            return Err("Directory exceeds 5,000 entries. The original link was kept.".into());
        }
    }
    if list.is_empty() {
        return Err("No public files or subfolders found.".into());
    }
    Ok(list)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_fanout_or_parent_navigation() {
        let base = Url::parse("https://files.example.org/manuals/").unwrap();
        let data = r#"<h1>Index of /manuals/</h1><a href='../'>parent</a><a href='?C=N;O=D'>Sort</a>
        <a href='/manuals/A%20book.pdf'>A book.pdf</a><a href='A%20book.pdf'>dup</a>
        <a href="part_b/">part_b</a><a href='part_b/readme'>nested</a>
        <a href='%2fsecret'>bad</a><a href='.%2ehidden'>bad</a><a href='%5Cbad'>bad</a>
        <a href='/other/file'>other</a><a href='//bad.example/manuals/1'>alien</a>
        <a href='https://guest@files.example.org/manuals/key'>creds</a><a href='.env'>hidden</a>
        <a href='README'>no extension</a>"#;
        for title in [
            "Index of /",
            "Directory listing for /",
            "Directory index of /",
        ] {
            let list = parse(&base, &data.replace("Index of /", title)).unwrap();
            assert_eq!(list.len(), 3);
            assert_eq!(list[0].name, "A book.pdf");
            assert_eq!(list[0].package, "manuals");
            assert!(candidate(&Url::parse(&list[1].url).unwrap()));
            assert_eq!(list[2].name, "README");
        }
        assert!(parse(&base, &data.replace("Index of /", "Products")).is_err());
        assert!(parse(&base, &format!("{data}<a rel='next'></a>")).is_err());
        for v in [
            "https://example.test/x/abc?key=s",
            "https://127.0.0.1/",
            "http://example.test/",
            "https://www.youtube.com/",
            "https://github.com/me/repo/releases/latest/",
            "https://bunkr.cr/a/xyz/",
            "https://gofile.io/d/ABC123/",
        ] {
            assert!(!candidate(&Url::parse(v).unwrap()), "{v}")
        }
    }
}
