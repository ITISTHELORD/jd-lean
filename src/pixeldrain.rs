//! Public Pixeldrain viewer URLs, file lists and read-only filesystem shares.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    plugins::{self, MAX_FILES},
    transfer::{Job, Progress},
    transport as http,
};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use url::Url;
const ORIGIN: &str = "https://pixeldrain.com";
const BAD: &str = "Pixeldrain returned an incomplete or unrecognised share.";
fn id(s: &str) -> bool {
    (2..=80).contains(&s.len()) && plugins::slug(s) && s != "me"
}
pub(crate) fn host(h: &str) -> bool {
    matches!(
        h.strip_prefix("www.").unwrap_or(h),
        "pixeldrain.com"
            | "pixeldrain.net"
            | "pixeldrain.nl"
            | "pixeldrain.biz"
            | "pixeldrain.tech"
            | "pixeldrain.dev"
            | "pixeldra.in"
    )
}
fn api(u: &Url) -> bool {
    u.host_str() == Some("pixeldrain.com") && u.path().starts_with("/api/") && plugins::safe(u)
}
pub(super) fn list_view(u: &Url) -> bool {
    host(u.host_str().unwrap_or_default()) && u.path().starts_with("/l/")
}
#[derive(Debug, PartialEq)]
pub(crate) enum Share<'a> {
    File(&'a str),
    List(&'a str, Option<usize>),
    Tree(&'a str),
}
pub(crate) fn route(u: &Url) -> Option<Share<'_>> {
    if !host(u.host_str()?) || !plugins::safe(u) {
        return None;
    }
    let path = u.path().trim_end_matches('/');
    if let Some(key) = path.strip_prefix("/u/").filter(|s| id(s)) {
        return Some(Share::File(key));
    }
    if let Some(key) = path.strip_prefix("/l/").filter(|s| id(s)) {
        let item = match u.fragment().filter(|v| !v.is_empty()) {
            Some(s) => Some(s.strip_prefix("item=")?.parse::<usize>().ok()?),
            None => None,
        };
        return Some(Share::List(key, item));
    }
    let rest = path.strip_prefix("/d/")?;
    let mut parts = rest.split('/');
    let root = parts.next()?;
    if root.len() != 8
        || !id(root)
        || !parts.all(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .is_ok_and(|t| plugins::clean_part(&t))
        })
    {
        return None;
    }
    Some(Share::Tree(rest))
}
pub(super) fn error(code: u16) -> String {
    match code{
        401|403=>"Pixeldrain declined the download. Check permissions, verification or quota in your browser.".into(),
        _=>plugins::status("Pixeldrain",code)
    }
}
fn valid(doc: &Value) -> Res<()> {
    if doc["success"] == false
        || doc["can_download"] == false
        || doc["blocked"] == true
        || !doc["value"].is_null() && doc["value"].is_string()
    {
        return Err(
            "Pixeldrain did not authorise this file. Check its availability or limits.".into(),
        );
    }
    Ok(())
}
fn file_name(doc: &Value) -> Res<String> {
    valid(doc)?;
    doc["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(http::clean)
        .ok_or_else(|| BAD.into())
}
fn fetch(path: &str, p: &Progress) -> Res<Value> {
    let url = http::parse(&format!("{ORIGIN}/api/{path}"))?;
    plugins::json("Pixeldrain", &url, p, api, None)
}
pub(crate) fn name(u: &Url, p: &Progress) -> Option<Res<String>> {
    if let Some(Share::File(key)) = route(u) {
        return Some(fetch(&format!("file/{key}/info"), p).and_then(|d| {
            if d["id"].as_str() != Some(key) {
                return Err(BAD.into());
            }
            file_name(&d)
        }));
    }
    None
}
fn direct(key: &str) -> String {
    format!("{ORIGIN}/api/file/{key}?download")
}
fn listing(d: &Value, key: &str, item: Option<usize>) -> Res<Vec<Seed>> {
    valid(d)?;
    if d["id"].as_str().is_some_and(|s| s != key) {
        return Err(BAD.into());
    }
    let files = d["files"].as_array().ok_or(BAD)?;
    if files.is_empty()
        || files.len() > MAX_FILES
        || d["file_count"]
            .as_u64()
            .is_some_and(|n| n != files.len() as u64)
    {
        return Err("Pixeldrain list is empty, incomplete or exceeds 5,000 files.".into());
    }
    let files = if let Some(n) = item {
        std::slice::from_ref(files.get(n).ok_or("Pixeldrain list item not found.")?)
    } else {
        files.as_slice()
    };
    let pack = d["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Pixeldrain");
    let mut out = vec![];
    let mut ids = HashSet::new();
    for f in files {
        let key = f["id"].as_str().filter(|s| id(s)).ok_or(BAD)?;
        let name = file_name(f)?;
        if ids.insert(key) {
            out.push(Seed::new(&format!("{ORIGIN}/u/{key}"), &name, pack));
        }
    }
    Ok(out)
}
fn tree(rest: &str, mut get: impl FnMut(&str) -> Res<Value>) -> Res<(bool, Vec<Seed>)> {
    let root = http::parse(&format!("{ORIGIN}/api/filesystem/{rest}"))?;
    let mut todo = VecDeque::from([(root, 0usize)]);
    let mut seen = HashSet::new();
    let mut out = vec![];
    let mut pages = 0;
    while let Some((mut here, depth)) = todo.pop_front() {
        pages += 1;
        if pages > 100 || depth > 16 {
            return Err("Pixeldrain share is too large. Open a smaller folder.".into());
        }
        let doc = get(here.path().strip_prefix("/api/").ok_or(BAD)?)?;
        valid(&doc)?;
        if doc["permissions"]["read"] != true {
            return Err("This Pixeldrain share does not permit reading.".into());
        }
        let base = doc["base_index"].as_u64().ok_or(BAD)?;
        let node = doc["path"]
            .as_array()
            .and_then(|v| v.get(usize::try_from(base).ok()?))
            .ok_or(BAD)?;
        if depth == 0 && node["type"] == "file" {
            let name = file_name(node)?;
            here.set_query(Some("attach"));
            return Ok((false, vec![Seed::new(here.as_str(), &name, "Pixeldrain")]));
        }
        if node["type"] != "dir" {
            return Err(BAD.into());
        }
        let package = node["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Pixeldrain");
        let children = doc["children"].as_array().ok_or(BAD)?;
        for part in children {
            let n = part["name"]
                .as_str()
                .filter(|v| plugins::clean_part(v))
                .ok_or(BAD)?;
            let mut child = here.clone();
            child.path_segments_mut().map_err(|_| BAD)?.push(n);
            if child.as_str().len() > 8150 || !seen.insert(child.clone()) {
                return Err(BAD.into());
            }
            if seen.len() > MAX_FILES {
                return Err("Pixeldrain share exceeds 5,000 items.".into());
            }
            match part["type"].as_str() {
                Some("dir") => todo.push_back((child, depth + 1)),
                Some("file") => {
                    child.set_query(Some("attach"));
                    out.push(Seed::new(child.as_str(), &http::clean(n), package));
                }
                _ => return Err(BAD.into()),
            }
        }
    }
    if out.is_empty() {
        return Err("No files in this Pixeldrain share.".into());
    }
    Ok((true, out))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    if !host(u.host_str()?) {
        return None;
    }
    let share = route(u);
    if share.is_none()
        && !["/l/", "/u/", "/d/"]
            .iter()
            .any(|k| u.path().starts_with(k))
    {
        return None;
    }
    Some((|| {
        plugins::check(p)?;
        match share
            .ok_or("Invalid Pixeldrain share. Use the HTTPS file, list or shared folder address.")?
        {
            Share::File(key) => hosts::only(j, &direct(key), ""),
            Share::List(key, item) => {
                let files = listing(&fetch(&format!("list/{key}"), p)?, key, item)?;
                if item.is_some() {
                    let child = http::parse(&files[0].url)?;
                    let Some(Share::File(key)) = route(&child) else {
                        return Err(BAD.into());
                    };
                    hosts::only(j, &direct(key), &files[0].name)
                } else {
                    Ok(Plan::Many(files))
                }
            }
            Share::Tree(rest) => {
                let (many, files) = tree(rest, |path| fetch(&format!("{path}?stat"), p))?;
                if many {
                    Ok(Plan::Many(files))
                } else {
                    hosts::only(j, &files[0].url, &files[0].name)
                }
            }
        }
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn explicit_and_direct() {
        let u = http::parse("https://pixeldrain.com/l/TestList#item=1").unwrap();
        assert_eq!(route(&u), Some(Share::List("TestList", Some(1))));
        let item = crate::clipboard::address("https://pixeldrain.net/l/TestList#item=0").unwrap();
        assert!(item.ends_with("#item=0"));
        for bad in [
            "https://pixeldrain.com.evil.example/u/123",
            "http://pixeldrain.com/l/abc",
            "https://pixeldrain.com/u/bad/file",
            "https://pixeldrain.com/d/12345678/a%2Fb",
            "https://pixeldrain.com/d/me",
            "https://pixeldrain.com/l/test#item=invalid",
            "https://pixeldrain.com:777/u/123",
        ] {
            assert!(route(&http::parse(bad).unwrap()).is_none());
        }
        assert_eq!(
            route(&http::parse("https://pixeldrain.com/u/AB_-12?tracking=ignored").unwrap()),
            Some(Share::File("AB_-12"))
        );
        assert_eq!(
            direct("AB_-12"),
            "https://pixeldrain.com/api/file/AB_-12?download"
        );
    }
    #[test]
    fn ordered_lists_and_unavailable() {
        let mut d = json!({"success":true,"title":"Folder","id":"Test1234","file_count":3,"files":[{"id":"abc","name":"a.txt"},{"id":"xyz","name":"b.zip","detail_href":"https://malicious.example/"},{"id":"abc","name":"dup"}]});
        let all = listing(&d, "Test1234", None).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].url, "https://pixeldrain.com/u/xyz");
        assert_eq!(listing(&d, "Test1234", Some(1)).unwrap()[0].name, "b.zip");
        assert!(listing(&d, "Test1234", Some(20)).is_err());
        d["files"][0]["success"] = false.into();
        assert!(listing(&d, "Test1234", None).is_err());
        d["file_count"] = 5.into();
        assert!(listing(&d, "Test1234", Some(1)).is_err());
    }
    fn dir() -> Value {
        json!({"permissions":{"read":true},"base_index":0,"path":[{"name":"Root","type":"dir"}],"children":[{"name":"folder & data","type":"dir"}]})
    }
    #[test]
    fn shared_directory_and_safe_components() {
        let (many, files) = tree("testID01", |s| {
            let mut d = dir();
            if s != "filesystem/testID01" {
                assert!(s.ends_with("folder%20&%20data"));
                d["children"] =
                    json!([{"name":"a#你好.zip","type":"file","path":"//other.example/bad"}]);
            }
            Ok(d)
        })
        .unwrap();
        assert!(many);
        assert!(files[0]
            .url
            .starts_with("https://pixeldrain.com/api/filesystem/testID01/folder%20&%20data/a%23"));
        assert!(files[0].url.ends_with("?attach"));
        for n in ["..", "../escape", "a/b", r"a\b", ""] {
            let mut d = dir();
            d["children"][0]["name"] = n.into();
            assert!(tree("testID01", |_| Ok(d.clone())).is_err());
        }
        let mut d = dir();
        d["permissions"]["read"] = false.into();
        assert!(tree("testID01", |_| Ok(d.clone())).is_err());
        d["permissions"]["read"] = true.into();
        d["path"][0] = json!({"type":"file","name":"A.txt"});
        let (many, file) = tree("testID01", |_| Ok(d.clone())).unwrap();
        assert!(!many);
        assert_eq!(file[0].name, "A.txt");
    }
}
