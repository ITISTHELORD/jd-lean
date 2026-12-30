//! Public Metalink mirrors and feed enclosures. Expanding one list never follows
//! a link inside it. Starting each child is a separate, explicit queue action.
use crate::{
    hosts::{Plan, Seed},
    library::Res,
    plugins,
    transfer::Progress,
    transport as http,
};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::HashMap;
use url::Url;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Metal,
    Feed,
}
impl Kind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Metal => "Metalink",
            Self::Feed => "RSS / Atom",
        }
    }
}
pub(crate) fn route(u: &Url) -> Option<Kind> {
    if !plugins::safe(u) {
        return None;
    }
    match crate::types::ext(u.path()).to_ascii_lowercase().as_str() {
        "metalink" | "meta4" => Some(Kind::Metal),
        "rss" | "atom" => Some(Kind::Feed),
        _ => None,
    }
}
const V4: &str = "urn:ietf:params:xml:ns:metalink";
const V3: &str = "http://www.metalinker.org/";
const ATOM: &str = "http://www.w3.org/2005/Atom";
fn key(node: Node<'_, '_>, name: &str, ns: Option<&str>) -> bool {
    node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == ns
}
fn clean_url(s: &str, base: Option<&Url>) -> Option<String> {
    let s = s.trim();
    if s.is_empty()
        || s.len() > 8192
        || s.contains(['\\', '#'])
        || s.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let u = match base {
        Some(v) => v.join(s).ok()?,
        None => Url::parse(s).ok()?,
    };
    if !plugins::safe(&u) || Some(&u) == base || route(&u).is_some() {
        return None;
    }
    let name = u.host_str()?;
    if !name.contains('.') || name.ends_with(".internal") || name.ends_with(".home.arpa") {
        return None;
    }
    crate::clipboard::address(u.as_str())
}
fn flat(n: Node<'_, '_>) -> Res<String> {
    if n.children().any(|c| c.is_element()) {
        return Err("Nested markup in a mirror or checksum.".into());
    }
    Ok(n.children()
        .filter(|c| c.is_text())
        .filter_map(|c| c.text())
        .collect::<String>()
        .trim()
        .to_owned())
}
fn metal(root: Node<'_, '_>, base: Option<&Url>) -> Res<Vec<Seed>> {
    let ns = root.tag_name().namespace();
    if !key(root, "metalink", ns) || !matches!(ns, Some(V4 | V3) | None) {
        return Err("This is not a Metalink document.".into());
    }
    let legacy = ns == Some(V3) || root.attribute("version") == Some("3.0");
    let parent = if legacy {
        root.children()
            .find(|&n| key(n, "files", ns))
            .ok_or("Missing Metalink files.")?
    } else {
        root
    };
    let mut list = Vec::new();
    for file in parent.children().filter(|&n| key(n, "file", ns)) {
        let name = file
            .attribute("name")
            .map(str::trim)
            .filter(|s| plugins::clean_part(s) && !s.contains(':'))
            .ok_or("Metalink needs simple file names without directories.")?;
        let source = if legacy {
            file.children()
                .find(|&n| key(n, "resources", ns))
                .ok_or("No Metalink resources.")?
        } else {
            file
        };
        let mut best = None;
        for mirror in source.children().filter(|&n| key(n, "url", ns)) {
            let Some(url) = clean_url(&flat(mirror)?, base) else {
                continue;
            };
            let rank = if legacy {
                100u32.saturating_sub(
                    mirror
                        .attribute("preference")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                )
            } else {
                mirror
                    .attribute("priority")
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|v| (1..=999999).contains(v))
                    .unwrap_or(999999)
            };
            if best.as_ref().is_none_or(|(priority, _)| rank < *priority) {
                best = Some((rank, url));
            }
        }
        let (_, url) =
            best.ok_or("A Metalink file has no eligible public HTTPS mirror. List kept intact.")?;
        let mut seed = Seed::new(&url, &http::clean(name), "Metalink");
        let digests = if legacy {
            file.children()
                .find(|&n| key(n, "verification", ns))
                .unwrap_or(file)
        } else {
            file
        };
        for hash in digests.children().filter(|&n| key(n, "hash", ns)) {
            let alg = hash.attribute("type").unwrap_or("").to_ascii_lowercase();
            if !matches!(alg.as_str(), "sha-256" | "sha256") {
                continue;
            }
            let digest = flat(hash)?.to_ascii_lowercase();
            if digest.len() != 64
                || !digest.bytes().all(|c| c.is_ascii_hexdigit())
                || (!seed.checksum.is_empty() && seed.checksum != digest)
            {
                return Err("Invalid or conflicting Metalink SHA-256. No files imported.".into());
            }
            seed.checksum = digest;
        }
        list.push(seed);
        if list.len() > plugins::MAX_FILES {
            return Err("Metalink has more than 5,000 files.".into());
        }
    }
    Ok(list)
}
fn feed(root: Node<'_, '_>, base: Option<&Url>) -> Res<Vec<Seed>> {
    let atom = key(root, "feed", Some(ATOM));
    let ns = if atom { Some(ATOM) } else { None };
    let channel = if atom {
        root
    } else if key(root, "rss", None) {
        root.children()
            .find(|&c| key(c, "channel", None))
            .ok_or("Missing RSS channel.")?
    } else {
        return Err("Expected RSS 2.0 or Atom feed.".into());
    };
    let group = channel
        .children()
        .find(|&n| key(n, "title", ns))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| plugins::clean_part(s) && s.len() < 200)
        .unwrap_or("Feed enclosures");
    let mut list = Vec::new();
    for entry in channel
        .children()
        .filter(|&n| key(n, if atom { "entry" } else { "item" }, ns))
    {
        for link in entry.children().filter(|&n| {
            if atom {
                key(n, "link", ns) && n.attribute("rel") == Some("enclosure")
            } else {
                key(n, "enclosure", ns)
            }
        }) {
            let address = link
                .attribute(if atom { "href" } else { "url" })
                .and_then(|s| clean_url(s, base))
                .ok_or("An enclosure is not a public HTTPS file. List left unchanged.")?;
            let u = http::parse(&address)?;
            let name = crate::names::meaningful(&u).unwrap_or_default();
            list.push(Seed::new(&address, &name, group));
            if list.len() > plugins::MAX_FILES {
                return Err("Feed has more than 5,000 enclosures.".into());
            }
        }
    }
    Ok(list)
}
pub(crate) fn parse(doc: &str, base: Option<&Url>, expected: Option<Kind>) -> Res<Vec<Seed>> {
    if doc.len() > 4 * 1024 * 1024 {
        return Err("List exceeds 4 MiB.".into());
    }
    let xml = Document::parse_with_options(
        doc,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100000,
            entity_resolver: None,
        },
    )
    .map_err(|_| "Invalid XML, oversized list or disallowed DTD.")?;
    if xml.descendants().any(|n| {
        n.attribute(("http://www.w3.org/XML/1998/namespace", "base"))
            .is_some()
    }) {
        return Err("Documents with custom XML base addresses are unsupported.".into());
    }
    let root = xml.root_element();
    let kind = if root.tag_name().name() == "metalink" {
        Kind::Metal
    } else {
        Kind::Feed
    };
    if expected.is_some_and(|k| k != kind) {
        return Err("The file does not match the selected list format.".into());
    }
    let mut list = match kind {
        Kind::Metal => metal(root, base)?,
        Kind::Feed => feed(root, base)?,
    };
    if list.is_empty() {
        return Err("No file mirrors or feed enclosures found.".into());
    }
    let mut seen = HashMap::new();
    for item in &list {
        if seen
            .insert(&item.url, (&item.name, &item.checksum))
            .is_some_and(|old| old != (&item.name, &item.checksum))
        {
            return Err("Two entries disagree about the same file. List left unchanged.".into());
        }
    }
    seen.clear();
    let mut unique = std::collections::HashSet::new();
    list.retain(|s| unique.insert(s.url.clone()));
    Ok(list)
}
pub(crate) fn resolve(u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let kind = route(u)?;
    Some((|| {
        let (actual, doc) = plugins::body(kind.label(), u, p, |v| v.origin() == u.origin(), None)?;
        plugins::check(p)?;
        parse(&doc, Some(&actual), Some(kind)).map(Plan::Many)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mirrors_and_bounds() {
        let digest = "AB".repeat(32);
        let doc = format!(
            r#"<metalink xmlns="{V4}"><file name="A.zip"><hash type="sha-256">{digest}</hash>
        <url>https://mirror.example.org/A.zip</url><url priority="1">http://127.0.0.1/x</url><url priority="3">https://example.org/A.zip</url></file></metalink>"#
        );
        let files = parse(&doc, None, Some(Kind::Metal)).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].url, "https://example.org/A.zip");
        assert_eq!(files[0].checksum, digest.to_ascii_lowercase());
        for fail in [
            doc.replace("A.zip", "../file"),
            doc.replace(&digest, "none"),
            doc.replace("https://", "ftp://"),
            doc.replace("https://", "https://secret@"),
            doc.replace("</hash>", r#"</hash><hash type="sha-256">x</hash>"#),
            doc.replace("https://", "https://localhost/"),
            format!(r#"<!DOCTYPE metalink [<!ENTITY x "no">]>{doc}"#),
        ] {
            assert!(parse(&fail, None, None).is_err());
        }
        assert!(parse(&doc, None, Some(Kind::Feed)).is_err());
        let v3 = r#"<metalink version="3.0" xmlns="http://www.metalinker.org/"><files><file name="x.bin"><resources><url preference="1">https://a.example/x</url><url preference="90">https://b.example/x</url></resources></file></files></metalink>"#;
        assert_eq!(parse(v3, None, None).unwrap()[0].url, "https://b.example/x");
    }
    #[test]
    fn explicit_enclosures_only() {
        let rss = r#"<rss version="2.0"><channel><title>Docs</title><item><link>https://example.net/root</link><enclosure url="https://files.example.org/book.pdf?a=2&amp;b=1"/><enclosure url="https://files.example.org/book.pdf?a=2&amp;b=1"/></item></channel></rss>"#;
        let list = parse(rss, None, None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].url, "https://files.example.org/book.pdf?a=2&b=1");
        assert_eq!(list[0].package, "Docs");
        let atom = format!(
            r#"<feed xmlns="{ATOM}"><entry><link rel="alternate" href="/preview"/><link rel="enclosure" href="guide.epub"/></entry></feed>"#
        );
        assert!(parse(&atom, None, None).is_err());
        let base = Url::parse("https://example.org/list.atom").unwrap();
        assert_eq!(
            parse(&atom, Some(&base), None).unwrap()[0].url,
            "https://example.org/guide.epub"
        );
        for bad in [
            "https://example.org/list.atom",
            "https://127.0.0.1/file",
            "file:///c:/path",
            "https://u:pw@test.invalid/doc",
            "https://files.example.org/doc?token=test",
            "https://jdlean.invalid/tor/url",
            "https://example.net/local.meta4",
        ] {
            assert!(parse(&atom.replace("guide.epub", bad), Some(&base), None).is_err());
        }
        assert!(parse(&atom.replace("enclosure", "other"), Some(&base), None).is_err());
    }
}
