//! Public pCloud shares. Keep the stable code + file ID in the protected
//! queue. Ask for the short-lived data URL only on Start, never during Expand.
use crate::{
    expand::Found,
    hosts::{self, Plan, Seed},
    library::Res,
    plugins,
    transfer::{Job, Progress},
    transport as http,
};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;
const BAD: &str = "pCloud returned incomplete or unexpected metadata. Original link kept.";
#[derive(Clone, Debug)]
pub(crate) struct Share {
    api: &'static str,
    code: String,
    pub(crate) file: Option<u64>,
}
pub(crate) fn share(u: &Url) -> Option<Share> {
    if !plugins::safe(u) || u.path() != "/publink/show" || u.fragment().is_some() {
        return None;
    }
    let api = match u.host_str()? {
        "u.pcloud.link" | "my.pcloud.com" | "u.pcloud.com" => "api.pcloud.com",
        "e.pcloud.link" | "e.pcloud.com" => "eapi.pcloud.com",
        _ => return None,
    };
    let mut code = None;
    let mut file = None;
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "code" if code.is_none() && (5..=128).contains(&v.len()) && plugins::slug(&v) => {
                code = Some(v.into_owned())
            }
            "fileid" if file.is_none() && v.bytes().all(|c| c.is_ascii_digit()) => {
                file = Some(v.parse::<u64>().ok().filter(|n| *n > 0)?)
            }
            _ => return None,
        }
    }
    Some(Share {
        api,
        code: code?,
        file,
    })
}
fn status(doc: &Value) -> Res<()> {
    match doc["result"].as_u64() {
        Some(0) if doc["passwordprotected"] == true || doc["passwordrequired"] == true => {
            Err("pCloud requires a password. Use the website to access the file.".into())
        }
        Some(0) => Ok(()),
        Some(1000 | 2000) => Err("This pCloud share needs an account.".into()),
        Some(2009 | 7001 | 7002 | 7004) => {
            Err("pCloud link missing or expired. Use a fresh share.".into())
        }
        Some(7005 | 7006) => Err("pCloud sharing limit reached. Try later.".into()),
        _ => Err(BAD.into()),
    }
}
fn request(s: &Share, p: &Progress, list: bool) -> Res<Value> {
    let method = if list {
        "showpublink"
    } else {
        "getpublinkdownload"
    };
    let mut url = http::parse(&format!("https://{}/{method}", s.api))?;
    url.query_pairs_mut().append_pair("code", &s.code);
    if !list {
        if let Some(id) = s.file {
            url.query_pairs_mut().append_pair("fileid", &id.to_string());
        }
        url.query_pairs_mut().append_pair("forcedownload", "1");
    }
    let (_, body) = plugins::body("pCloud", &url, p, |v| *v == url, None)?;
    let doc: Value = serde_json::from_str(&body).map_err(|_| BAD)?;
    status(&doc)?;
    Ok(doc)
}
fn listing(base: &Url, doc: &Value) -> Res<Found> {
    status(doc)?;
    let root = &doc["metadata"];
    let name = |row: &Value| {
        row["name"]
            .as_str()
            .filter(|n| plugins::clean_part(n))
            .map(http::clean)
            .ok_or(BAD)
    };
    let is_dir = |row: &Value| row["isfolder"].as_bool().ok_or(BAD);
    let root_name = name(root)?;
    if !is_dir(root)? {
        return Ok(Found::Single(root_name));
    }
    let mut pending = vec![(root, root_name, 0)];
    let mut dirs = HashSet::new();
    let mut seen = HashSet::new();
    let mut files = vec![];
    while let Some((folder, package, depth)) = pending.pop() {
        let folder_id = folder["folderid"].as_u64().ok_or(BAD)?;
        if depth > 16 || !dirs.insert(folder_id) {
            return Err(BAD.into());
        }
        let children = folder["contents"].as_array().ok_or(BAD)?;
        if children.len() + pending.len() + files.len() + dirs.len() > plugins::MAX_FILES + 1 {
            return Err("pCloud share exceeds 5,000 entries. Choose a smaller share.".into());
        }
        let mut next = vec![];
        for item in children {
            if item["isdeleted"] == true || item["isrestricted"] == true {
                return Err(BAD.into());
            }
            let title = name(item)?;
            if is_dir(item)? {
                next.push((
                    item,
                    http::clean(&format!("{package} - {title}")),
                    depth + 1,
                ));
            } else {
                let id = item["fileid"].as_u64().filter(|id| *id != 0).ok_or(BAD)?;
                if seen.insert(id) {
                    let mut link = base.clone();
                    link.query_pairs_mut()
                        .append_pair("fileid", &id.to_string());
                    files.push(Seed::new(link.as_str(), &title, &package));
                }
            }
        }
        pending.extend(next.into_iter().rev());
    }
    if files.is_empty() {
        return Err("No accessible files in this pCloud share.".into());
    }
    Ok(Found::Many(files))
}
fn data_link(doc: &Value) -> Res<Url> {
    status(doc)?;
    let path = doc["path"]
        .as_str()
        .filter(|s| {
            s.starts_with('/')
                && !s.starts_with("//")
                && !s.contains(['\\', '#'])
                && !s.contains(char::is_control)
        })
        .ok_or(BAD)?;
    let hosts = doc["hosts"].as_array().ok_or(BAD)?;
    for item in hosts.iter().take(24) {
        let Some(h) = item.as_str() else { continue };
        if !h.ends_with(".pcloud.com")
            || !h
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || b".-".contains(&v))
        {
            continue;
        }
        let Ok(url) = http::parse(&format!("https://{h}{path}")) else {
            continue;
        };
        if url.host_str() == Some(h)
            && !matches!(h, "api.pcloud.com" | "eapi.pcloud.com")
            && plugins::safe(&url)
            && url.path() != "/"
        {
            return Ok(url);
        }
    }
    Err("No suitable public pCloud file server was provided.".into())
}
pub(crate) fn inspect(u: &Url, p: &Progress) -> Res<Found> {
    let s = share(u).filter(|s| s.file.is_none()).ok_or(BAD)?;
    listing(u, &request(&s, p, true)?)
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let s = share(u)?;
    Some((|| {
        let name = if s.file.is_none() && !j.checked_single {
            match inspect(u, p)? {
                Found::Single(name) => name,
                Found::Many(items) => return Ok(Plan::Many(items)),
                _ => return Err(BAD.into()),
            }
        } else {
            String::new()
        };
        let link = data_link(&request(&s, p, false)?)?;
        hosts::only(j, link.as_str(), &name)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_public_links_in_the_expected_region() {
        for value in [
            "https://u.pcloud.link/publink/show?code=XzExample",
            "https://e.pcloud.link/publink/show?code=kzExample",
        ] {
            let u = http::parse(value).unwrap();
            let s = share(&u).unwrap();
            assert!(crate::clipboard::address(value).is_some());
            assert!(crate::providers::web_target(value).is_err());
            assert_eq!(
                s.api,
                if value.contains("//e.") {
                    "eapi.pcloud.com"
                } else {
                    "api.pcloud.com"
                }
            );
            let doc = json!({"result":0,"metadata":{"isfolder":true,"folderid":1,"name":"Box","contents":[{"isfolder":true,"folderid":2,"name":"Inner","contents":[{"isfolder":false,"fileid":550,"name":"Document.pdf"}]}]}});
            let Found::Many(out) = listing(&u, &doc).unwrap() else {
                panic!()
            };
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].name, "Document.pdf");
            let child = http::parse(&out[0].url).unwrap();
            assert_eq!(share(&child).unwrap().file, Some(550));
            assert!(!crate::expand::potential(&child));
            assert!(crate::expand::potential(&u));
            let broken = json!({"result":0,"metadata":{"isfolder":true,"folderid":1,"name":"Box","contents":[{"isfolder":true,"folderid":1,"name":"Loop","contents":[]}]}});
            assert!(listing(&u, &broken).is_err());
        }
        for u in [
            "https://unrelated.example/publink/show?code=ABC123",
            "https://my.pcloud.com/oauth?code=ABC123",
            "https://u.pcloud.link/publink/show?code=ABC123&token=secret",
            "https://e.pcloud.link/publink/show?code=ABC123&code=ABC123",
        ] {
            assert!(crate::clipboard::address(u).is_none());
        }
    }
    #[test]
    fn provider_controls_the_destination() {
        let mut doc = json!({"result":0,"path":"/download/test.pdf","hosts":["bad.invalid","cdn.pcloud.com"]});
        assert_eq!(
            data_link(&doc).unwrap().as_str(),
            "https://cdn.pcloud.com/download/test.pdf"
        );
        doc["hosts"] = json!([
            "127.0.0.1",
            "api.pcloud.com",
            "cdn.pcloud.com.evil.example",
            "evil.example@cdn.pcloud.com"
        ]);
        assert!(data_link(&doc).is_err());
        doc["hosts"] = json!(["cdn.pcloud.com"]);
        doc["path"] = "//bad.example/file".into();
        assert!(data_link(&doc).is_err());
        for n in [7001, 7002, 7005, 1000] {
            assert!(status(&json!({"result":n})).is_err())
        }
    }
}
