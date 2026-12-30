//! Manual import of text link containers. The input is untrusted data.
//! Only HTTP links, suggested labels and package names are accepted.
//! Never apply external paths, commands, account values or automatic actions.
use crate::{
    clipboard,
    hosts::{Plan, Seed},
    library::Res,
    plugins,
    transfer::Progress,
    transport as http,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;
const BAD: &str = "Unsupported or incomplete link list. Check the addresses and file format.";
const UNSAFE: &str =
    "Only public web links without credentials can be imported. No entries were added.";
const LIMIT: &str = "Import a UTF-8 link list of up to 5,000 items and 4 MiB.";
fn label(s: &str) -> String {
    if plugins::clean_part(s.trim()) {
        http::clean(s.trim())
    } else {
        String::new()
    }
}
fn push(
    out: &mut Vec<Seed>,
    address: &str,
    name: &str,
    package: &str,
    base: Option<&Url>,
) -> Res<()> {
    if out.len() >= plugins::MAX_FILES {
        return Err(LIMIT.into());
    }
    let s = address.trim();
    if s.is_empty() || s.len() > 8192 || s.contains(['\\', '\0']) || s.contains(char::is_control) {
        return Err(UNSAFE.into());
    }
    let raw = if let Some(source) = base {
        let u = source.join(s).map_err(|_| BAD)?;
        if u == *source || !plugins::safe(&u) {
            return Err(UNSAFE.into());
        }
        u.to_string()
    } else {
        s.to_owned()
    };
    let link = clipboard::address(&raw).ok_or(UNSAFE)?;
    out.push(Seed::new(&link, &label(name), &label(package)));
    Ok(())
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Item {
    text: String,
    #[serde(rename = "packageName", alias = "packagename")]
    group: String,
    filename: String,
}
fn crawl(doc: &str) -> Res<Vec<Seed>> {
    let jobs: Vec<Item> = if doc.starts_with('[') {
        serde_json::from_str(doc).map_err(|_| BAD)?
    } else if doc.starts_with('{') {
        vec![serde_json::from_str(doc).map_err(|_| BAD)?]
    } else {
        let mut item = Item::default();
        let mut seen = false;
        for line in doc
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with(['#', '!']))
        {
            let (key, value) = line.split_once('=').ok_or(BAD)?;
            match key.trim().to_ascii_lowercase().as_str() {
                "text" => {
                    if seen {
                        return Err("Use JSON arrays for several crawljobs.".into());
                    }
                    seen = true;
                    item.text = value.trim().into();
                }
                "packagename" => item.group = value.into(),
                "filename" => item.filename = value.into(),
                _ => {}
            }
        }
        vec![item]
    };
    if jobs.len() > plugins::MAX_FILES {
        return Err(LIMIT.into());
    }
    let mut list = vec![];
    for item in jobs {
        let text = item.text.trim();
        if text.is_empty() {
            return Err(BAD.into());
        }
        let mut tokens = text.split_whitespace();
        let first = tokens.next().ok_or(BAD)?;
        let name = if tokens.clone().next().is_none() {
            item.filename.as_str()
        } else {
            ""
        };
        push(&mut list, first, name, &item.group, None)?;
        for raw in tokens {
            push(&mut list, raw, "", &item.group, None)?;
        }
    }
    Ok(list)
}
fn m3u(doc: &str, base: Option<&Url>) -> Res<Vec<Seed>> {
    let mut list = vec![];
    let mut name = "";
    let mut group = "Playlist";
    for raw in doc.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if raw.starts_with("#EXT-X-") {
            return Err(
                "Use the original HTTPS .m3u8 address in LinkGrabber to import HLS.".into(),
            );
        }
        if let Some(value) = raw.strip_prefix("#PLAYLIST:") {
            group = value.trim();
            continue;
        }
        if let Some(value) = raw.strip_prefix("#EXTINF:") {
            name = value.split_once(',').map_or("", |(_, title)| title.trim());
            continue;
        }
        if raw.starts_with('#') {
            continue;
        }
        push(&mut list, raw, name, group, base)?;
        name = "";
    }
    Ok(list)
}
fn ini(doc: &str, shortcut: bool, base: Option<&Url>) -> Res<Vec<Seed>> {
    let mut lines = doc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with([';', '#']));
    let header = if shortcut {
        "[InternetShortcut]"
    } else {
        "[playlist]"
    };
    if !lines.next().is_some_and(|s| s.eq_ignore_ascii_case(header)) {
        return Err(BAD.into());
    }
    let mut entries: BTreeMap<usize, (&str, &str)> = BTreeMap::new();
    let mut count = None;
    for line in lines {
        if line.starts_with('[') {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key == "numberofentries" {
            count = Some(value.parse::<usize>().map_err(|_| BAD)?);
            continue;
        }
        let (i, file) = if shortcut {
            if key != "url" {
                continue;
            }
            (1, true)
        } else if let Some(v) = key.strip_prefix("file") {
            (v.parse().map_err(|_| BAD)?, true)
        } else if let Some(v) = key.strip_prefix("title") {
            (v.parse().map_err(|_| BAD)?, false)
        } else {
            continue;
        };
        if i == 0 || i > plugins::MAX_FILES {
            return Err(LIMIT.into());
        }
        let row = entries.entry(i).or_default();
        let slot = if file { &mut row.0 } else { &mut row.1 };
        if !slot.is_empty() {
            return Err(BAD.into());
        }
        *slot = value.trim();
    }
    if count.is_some_and(|n| n != entries.len()) {
        return Err(BAD.into());
    }
    let mut list = vec![];
    for (_, (url, title)) in entries {
        push(
            &mut list,
            url,
            title,
            if shortcut { "" } else { "Playlist" },
            base,
        )?;
    }
    Ok(list)
}
fn xspf(doc: &str, base: Option<&Url>) -> Res<Vec<Seed>> {
    let xml = roxmltree::Document::parse_with_options(
        doc,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 100000,
            entity_resolver: None,
        },
    )
    .map_err(|_| BAD)?;
    let root = xml.root_element();
    if !root.has_tag_name("playlist")
        || root
            .tag_name()
            .namespace()
            .is_some_and(|n| n != "http://xspf.org/ns/0/")
    {
        return Err(BAD.into());
    }
    if xml.descendants().any(|e| {
        e.attribute(("http://www.w3.org/XML/1998/namespace", "base"))
            .is_some()
    }) {
        return Err(BAD.into());
    }
    let group = root
        .children()
        .find(|c| c.has_tag_name("title"))
        .and_then(|c| c.text())
        .unwrap_or("Playlist");
    let tracks = root
        .children()
        .find(|c| c.has_tag_name("trackList"))
        .ok_or(BAD)?;
    let mut list = vec![];
    for track in tracks.children().filter(|n| n.has_tag_name("track")) {
        let title = track
            .children()
            .find(|c| c.has_tag_name("title"))
            .and_then(|c| c.text())
            .unwrap_or("");
        let url = track
            .children()
            .find(|c| c.has_tag_name("location"))
            .and_then(|c| c.text())
            .ok_or(BAD)?;
        push(&mut list, url, title, group, base)?;
    }
    Ok(list)
}
pub(crate) fn parse(doc: &str, kind: &str, base: Option<&Url>) -> Res<Vec<Seed>> {
    if doc.len() > 4194304 {
        return Err(LIMIT.into());
    }
    let doc = doc.trim_start_matches('\u{feff}').trim();
    let files = match kind {
        "crawljob" if base.is_none() => crawl(doc)?,
        "url" if base.is_none() => ini(doc, true, None)?,
        "txt" | "urls" if base.is_none() => {
            let mut list = vec![];
            for line in doc
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
            {
                push(&mut list, line, "", "", None)?;
            }
            list
        }
        "m3u" | "m3u8" => m3u(doc, base)?,
        "pls" => ini(doc, false, base)?,
        "xspf" => xspf(doc, base)?,
        "meta4" | "metalink" | "rss" | "atom" | "xml" if base.is_none() => {
            crate::manifests::parse(doc, None, None)?
        }
        _ => return Err(BAD.into()),
    };
    if files.is_empty() {
        return Err(BAD.into());
    }
    Ok(files)
}
pub(crate) fn playlist(u: &Url) -> bool {
    plugins::safe(u)
        && matches!(
            crate::types::ext(u.path()).to_ascii_lowercase().as_str(),
            "m3u" | "xspf" | "pls"
        )
        && clipboard::address(u.as_str()).is_some()
}
pub(crate) fn resolve(u: &Url, p: &Progress) -> Option<Res<Plan>> {
    if !playlist(u) {
        return None;
    }
    Some((|| {
        let (base, doc) = plugins::body(
            "Playlist",
            u,
            p,
            |v| playlist(v) && u.origin() == v.origin(),
            None,
        )?;
        plugins::check(p)?;
        let kind = crate::types::ext(base.path()).to_ascii_lowercase();
        parse(&doc, &kind, Some(&base)).map(Plan::Many)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crawljob_never_imports_actions_credentials_or_folders() {
        let text="text=https://files.example.org/one.zip\npackageName=Box\nfilename=first.zip\ncomment=https://outside.invalid/secret\nautoConfirm=TRUE\nforcedStart=true\ndownloadFolder=C:\\Temp\ndownloadPassword=not-a-real-password";
        let a = parse(text, "crawljob", None).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "first.zip");
        assert_eq!(a[0].package, "Box");
        let jobs = r#"[{"text":"https://files.example.org/one.zip","packageName":"Box","filename":"first.zip","autoStart":"TRUE","downloadPassword":"fake"},{"text":"https://files.example.org/a.zip\nhttps://files.example.org/b.zip","enabled":false}]"#;
        let v = parse(jobs, "crawljob", None).unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].url, a[0].url);
        for bad in [
            "text=file:///C:/Test",
            "text=https://localhost/private",
            "text=https://a.example.org/path?token=forbidden",
            "text=https://a.example.org\ntext=https://b.example.org",
            "not a job",
        ] {
            assert!(parse(bad, "crawljob", None).is_err());
        }
        let shortcut = "[InternetShortcut]\nURL=https://example.org/a.pdf\nIconFile=unused";
        assert_eq!(parse(shortcut, "url", None).unwrap().len(), 1);
    }
    #[test]
    fn web_playlists_only_and_no_truncated_results() {
        let list="[playlist]\nFile2=https://example.org/B.mp3\nTitle1=First\nFile1=https://example.org/A.mp3\nNumberOfEntries=2";
        let v = parse(list, "pls", None).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "First");
        assert!(parse(&list.replace("Entries=2", "Entries=3"), "pls", None).is_err());
        let url = http::parse("https://files.example.org/music/album.m3u").unwrap();
        let v = parse(
            "#EXTM3U\n#EXTINF:12,Example\none.mp3\nhttps://example.org/b.mp3",
            "m3u",
            Some(&url),
        )
        .unwrap();
        assert_eq!(v[0].url, "https://files.example.org/music/one.mp3");
        assert_eq!(v[0].name, "Example");
        assert!(parse(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128\none.ts",
            "m3u8",
            Some(&url)
        )
        .is_err());
        let xml = r#"<playlist xmlns="http://xspf.org/ns/0/"><title>Band</title><trackList><track><location>https://example.org/a.ogg</location><title>A</title></track></trackList></playlist>"#;
        let v = parse(xml, "xspf", None).unwrap();
        assert_eq!(v[0].package, "Band");
        assert_eq!(v[0].name, "A");
        assert!(parse(
            &format!("<!DOCTYPE playlist [<!ENTITY test 'x'>]>{xml}"),
            "xspf",
            None
        )
        .is_err());
        for v in [
            "file:///C:/item.mp3",
            "\\\\host\\sample.mp3",
            "javascript:void(0)",
            "http://127.0.0.1/admin",
            "a.mp3",
        ] {
            assert!(parse(v, "m3u", None).is_err(), "{v}");
        }
    }
}
