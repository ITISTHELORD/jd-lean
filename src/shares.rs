//! Public share transformations. Only carry provider-defined share parameters
//! across an endpoint change. These do not sign in or follow arbitrary page URLs.
use crate::{
    hosts::{self, Plan},
    library::Res,
    plugins::{self, slug},
    transfer::Job,
    transport as http,
};
use url::Url;
fn part(s: &str) -> bool {
    percent_encoding::percent_decode_str(s)
        .decode_utf8()
        .is_ok_and(|t| plugins::clean_part(&t))
}
fn text(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.~_!".contains(&b))
        && s != ".."
        && s != "."
}
fn resource(u: &Url, target: &mut Url) -> Option<()> {
    if let Some((_, key)) = u.query_pairs().find(|(k, _)| k == "resourcekey") {
        if !slug(&key) {
            return None;
        }
        target.query_pairs_mut().append_pair("resourcekey", &key);
    }
    Some(())
}
fn workspace(u: &Url, bits: &[&str]) -> Option<Url> {
    let (kind, id, act) = match bits {
        [kind, "d", id] => (*kind, *id, "view"),
        [kind, "d", id, act] | [kind, "u", _, "d", id, act] => (*kind, *id, *act),
        _ => return None,
    };
    if !slug(id)
        || id == "e"
        || !matches!(
            act,
            "view" | "edit" | "preview" | "present" | "copy" | "htmlview"
        )
    {
        return None;
    }
    let suffix = match kind {
        "document" => "export?format=docx",
        "spreadsheets" => "export?format=xlsx",
        "presentation" => "export/pptx",
        "drawings" => "export/png",
        _ => return None,
    };
    let mut url = http::parse(&format!("https://docs.google.com/{kind}/d/{id}/{suffix}")).ok()?;
    resource(u, &mut url)?;
    Some(url)
}
fn srcforge(u: &Url, bits: &[&str]) -> Option<Url> {
    let ["projects", project, "files", files @ ..] = bits else {
        return None;
    };
    if files.is_empty() || !slug(project) || !files.iter().all(|s| part(s)) {
        return None;
    }
    let files = files.strip_suffix(&["download"]).unwrap_or(files);
    if files.is_empty() {
        return None;
    }
    if files == ["latest"] {
        return http::parse(&format!(
            "https://sourceforge.net/projects/{project}/files/latest/download"
        ))
        .ok();
    }
    if u.path().ends_with('/') || !files.last()?.contains('.') {
        return None;
    }
    http::parse(&format!(
        "https://downloads.sourceforge.net/project/{project}/{}",
        files.join("/")
    ))
    .ok()
}
pub(crate) fn simple(u: &Url) -> Option<(&'static str, Url)> {
    if !plugins::safe(u) {
        return None;
    }
    let host = u.host_str()?;
    let bits = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    match (host, bits.as_slice()) {
        ("docs.google.com", _) => Some(("Google Docs", workspace(u, &bits)?)),
        ("sourceforge.net" | "www.sourceforge.net", _) => {
            Some(("SourceForge", srcforge(u, &bits)?))
        }
        ("onedrive.live.com", ["" | "view.aspx" | "embed" | "redir" | "download"]) => {
            let query = |name: &str| {
                u.query_pairs()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v.into_owned())
            };
            let rid = query("resid").or_else(|| query("id"))?;
            if !text(&rid) || !rid.contains('!') {
                return None;
            }
            let mut url = http::parse("https://onedrive.live.com/download").ok()?;
            url.query_pairs_mut().append_pair("resid", &rid);
            for k in ["authkey", "cid"] {
                if let Some(v) = query(k) {
                    if !text(&v) {
                        return None;
                    }
                    url.query_pairs_mut().append_pair(k, &v);
                }
            }
            Some(("OneDrive", url))
        }
        ("github.com", [org, repo, "releases", "download", tag, asset])
            if text(org) && text(repo) && part(tag) && part(asset) =>
        {
            let mut url = u.clone();
            url.set_query(None);
            Some(("GitHub", url))
        }
        ("gist.github.com", [owner, key])
            if slug(owner) && key.len() >= 8 && key.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Some((
                "GitHub Gist",
                http::parse(&format!(
                    "https://gist.githubusercontent.com/{owner}/{key}/raw"
                ))
                .ok()?,
            ))
        }
        ("gitlab.com", [.., "-", "releases", tag, "downloads", file])
            if part(tag) && part(file) =>
        {
            Some(("GitLab", u.clone()))
        }
        ("pastebin.com" | "www.pastebin.com", [id])
            if id.len() == 8
                && id.bytes().all(|c| c.is_ascii_alphanumeric())
                && !matches!(*id, "register" | "settings" | "password") =>
        {
            Some((
                "Pastebin",
                http::parse(&format!("https://pastebin.com/raw/{id}")).ok()?,
            ))
        }
        ("commons.wikimedia.org", ["wiki", title])
            if title.starts_with("File:") && part(title) && title.contains('.') =>
        {
            let name = title.strip_prefix("File:")?;
            Some((
                "Wikimedia Commons",
                http::parse(&format!(
                    "https://commons.wikimedia.org/wiki/Special:FilePath/{name}"
                ))
                .ok()?,
            ))
        }
        ("giphy.com" | "www.giphy.com", ["gifs" | "embed", tag]) => {
            let id = tag.rsplit('-').next()?;
            if !(6..=60).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            Some((
                "GIPHY",
                http::parse(&format!("https://media.giphy.com/media/{id}/giphy.gif")).ok()?,
            ))
        }
        ("imgur.com" | "www.imgur.com" | "i.imgur.com", [file])
            if file.ends_with(".gifv") && slug(file.strip_suffix(".gifv")?) =>
        {
            Some((
                "Imgur",
                http::parse(&format!(
                    "https://i.imgur.com/{}.mp4",
                    file.strip_suffix(".gifv")?
                ))
                .ok()?,
            ))
        }
        ("reddit.com" | "www.reddit.com", ["media"]) => {
            Some(("Reddit media", crate::galleries::reddit_media(u)?))
        }
        ("i.redd.it", [f]) if part(f) && matches!(crate::types::category(f), 2 | 4) => {
            Some(("Reddit media", u.clone()))
        }
        ("dl.dropboxusercontent.com", ["s" | "scl", ..]) => Some(("Dropbox", u.clone())),
        ("www.dropbox.com" | "dropbox.com", ["sh", _, ..] | ["scl", "fo", _, ..])
            if bits.iter().all(|s| part(s)) =>
        {
            let mut target = u.clone();
            target.set_query(None);
            for (k, v) in u.query_pairs().filter(|(k, _)| k == "rlkey") {
                if !text(&v) {
                    return None;
                }
                target.query_pairs_mut().append_pair(&k, &v);
            }
            target.query_pairs_mut().append_pair("dl", "1");
            Some(("Dropbox", target))
        }
        _ => None,
    }
}
pub(crate) fn folder_zip(u: &Url) -> bool {
    matches!(u.host_str(), Some("www.dropbox.com" | "dropbox.com"))
        && (u.path().starts_with("/sh/") || u.path().starts_with("/scl/fo/"))
        && simple(u).is_some()
}
pub(crate) fn resolve(j: &Job, u: &Url) -> Option<Res<Plan>> {
    let (svc, addr) = simple(u)?;
    let name = match svc {
        "Pastebin" => format!("{}.txt", http::guess(u)),
        "GIPHY" => format!("{}.gif", addr.path_segments()?.nth(1)?),
        _ => String::new(),
    };
    Some(hosts::only(j, addr.as_str(), &name))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_exports_and_stable_links() {
        for (src, want) in [
            (
                "docs.google.com/document/d/abc/edit?usp=sharing&resourcekey=ABC_1",
                "docs.google.com/document/d/abc/export?format=docx&resourcekey=ABC_1",
            ),
            (
                "docs.google.com/spreadsheets/d/id/view",
                "docs.google.com/spreadsheets/d/id/export?format=xlsx",
            ),
            (
                "docs.google.com/presentation/d/id/present",
                "docs.google.com/presentation/d/id/export/pptx",
            ),
            (
                "docs.google.com/drawings/d/id/edit",
                "docs.google.com/drawings/d/id/export/png",
            ),
            (
                "sourceforge.net/projects/demo/files/Release%201/Test.zip/download?source=foo",
                "downloads.sourceforge.net/project/demo/Release%201/Test.zip",
            ),
            (
                "sourceforge.net/projects/demo/files/latest/download",
                "sourceforge.net/projects/demo/files/latest/download",
            ),
            (
                "onedrive.live.com/?id=ABCD%2112&authkey=AB_4&tracking=no",
                "onedrive.live.com/download?resid=ABCD%2112&authkey=AB_4",
            ),
            (
                "github.com/demo/repo/releases/download/v1/example.zip?utm=foo",
                "github.com/demo/repo/releases/download/v1/example.zip",
            ),
            (
                "gist.github.com/name/abcdef01",
                "gist.githubusercontent.com/name/abcdef01/raw",
            ),
            ("pastebin.com/ab12CD34", "pastebin.com/raw/ab12CD34"),
            (
                "commons.wikimedia.org/wiki/File:Test%20Case.png",
                "commons.wikimedia.org/wiki/Special:FilePath/Test%20Case.png",
            ),
            (
                "giphy.com/gifs/demo-abcd1234",
                "media.giphy.com/media/abcd1234/giphy.gif",
            ),
            ("i.imgur.com/abc.gifv", "i.imgur.com/abc.mp4"),
            ("i.redd.it/case.png", "i.redd.it/case.png"),
            (
                "www.dropbox.com/scl/fo/key/name?rlkey=abc&dl=0",
                "www.dropbox.com/scl/fo/key/name?rlkey=abc&dl=1",
            ),
        ] {
            let u = http::parse(&format!("https://{src}")).unwrap();
            let (_, out) = simple(&u).unwrap_or_else(|| panic!("{src}"));
            assert_eq!(out.as_str(), format!("https://{want}"));
            let bad =
                http::parse(&format!("https://{}", src.replacen('/', ".invalid/", 1))).unwrap();
            assert!(simple(&bad).is_none());
        }
    }
    #[test]
    fn folders_and_other_sites_stay_out() {
        for raw in [
            "https://sourceforge.net/projects/demo/files/folder/",
            "https://sourceforge.net/projects/demo/files/%2Ftest.txt/download",
            "https://docs.google.com/forms/d/item/view",
            "https://docs.google.com/document/d/e/published",
            "https://pastebin.com/settings",
            "http://pastebin.com/abc12345",
            "https://onedrive.live.com/?id=invalid",
        ] {
            assert!(simple(&http::parse(raw).unwrap()).is_none());
        }
    }
}
