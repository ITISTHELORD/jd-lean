//! GoFile Contents API. Traverse a bounded tree before changing the queue.
//! Page metadata belongs to the folder being requested, not its children.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    transfer::{Job, Progress},
    transport as http,
};
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    sync::atomic::Ordering::Relaxed,
};
use url::Url;

const LIMIT: usize = 5000;
const PAGE: usize = 100;
const PARTIAL: &str = "GoFile returned an incomplete folder. Refresh or try a smaller share.";
pub(crate) fn valid(s: &str) -> bool {
    match s.len() {
        6 | 8 => s.bytes().all(|b| b.is_ascii_alphanumeric()),
        36 => s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        }),
        _ => false,
    }
}
pub(crate) fn share(u: &Url) -> Option<&str> {
    if u.scheme() != "https"
        || u.port().is_some()
        || !matches!(u.host_str()?, "gofile.io" | "www.gofile.io")
    {
        return None;
    }
    u.path()
        .trim_end_matches('/')
        .strip_prefix("/d/")
        .filter(|s| valid(s))
}
fn access(doc: &Value) -> Res<&Value> {
    if doc["status"] != "ok" {
        return Err(match doc["status"].as_str() {
            Some("error-notPremium") => {
                "GoFile folder access needs Premium. Direct file links also work."
            }
            Some("error-passwordRequired" | "error-passwordWrong" | "error-password") => {
                "GoFile needs a folder password. Use a permitted direct file link."
            }
            Some("error-notFound" | "error-contentNotFound") => "GoFile could not find this share.",
            Some("error-rateLimit" | "error-rateLimited") => "GoFile rate limit. Retry later.",
            _ => "GoFile access failed. Check the selected account and sharing permissions.",
        }
        .into());
    }
    let data = &doc["data"];
    if matches!(
        data["passwordStatus"].as_str(),
        Some("passwordRequired" | "passwordWrong")
    ) {
        return Err("GoFile needs a folder password. Use a permitted direct file link.".into());
    }
    Ok(data)
}
fn file(item: &Value, parent: &str, child: bool) -> Res<Seed> {
    let s = item["link"]
        .as_str()
        .ok_or("Missing GoFile download link.")?;
    let u = http::parse(s)?;
    let h = u.host_str().unwrap_or_default();
    if u.scheme() != "https"
        || u.port().is_some()
        || !(h == "gofile.io" || h.ends_with(".gofile.io"))
        || !u.path().starts_with("/download/")
        || u.path() == "/download/"
    {
        return Err("Unexpected GoFile file URL.".into());
    }
    let name = item["name"]
        .as_str()
        .filter(|n| !n.trim().is_empty())
        .map(http::clean)
        .unwrap_or_else(|| http::guess(&u));
    // Use a stable content ID when the API supplies one. A resumed child
    // receives a fresh link through the selected GoFile account.
    let url = if child {
        if let Some(id) = item["id"].as_str().filter(|s| valid(s)) {
            format!("https://gofile.io/d/{id}")
        } else if u.query().is_some() {
            return Err("GoFile returned a temporary child without a stable ID.".into());
        } else {
            u.into()
        }
    } else {
        u.into()
    };
    Ok(Seed::new(&url, &name, parent))
}
fn number(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|n| usize::try_from(n).ok())
}
fn walk(
    id: &str,
    title: &str,
    mut fetch: impl FnMut(&str, usize) -> Res<Value>,
) -> Res<(bool, Vec<Seed>)> {
    if !valid(id) {
        return Err("Invalid GoFile share code.".into());
    }
    let mut todo = VecDeque::from([(id.to_owned(), title.to_owned(), 0usize)]);
    let mut visited = HashSet::from([id.to_owned()]);
    let mut seen_files = HashSet::new();
    let mut out = vec![];
    let mut requests = 0;
    while let Some((id, parent, depth)) = todo.pop_front() {
        let mut page = 1;
        let mut seen = HashSet::new();
        let mut total = None;
        let mut pages = None;
        loop {
            requests += 1;
            if requests > 128 || depth > 16 || visited.len() > 128 {
                return Err("GoFile folder too deep or large. Open a smaller subfolder.".into());
            }
            let doc = fetch(&id, page)?;
            let data = access(&doc)?;
            if let Some(remote) = data["id"].as_str() {
                if id.len() == 36 && !id.eq_ignore_ascii_case(remote) {
                    return Err(PARTIAL.into());
                }
                if valid(remote) {
                    visited.insert(remote.to_owned());
                }
            }
            if data["type"] == "file" && depth == 0 && page == 1 {
                return Ok((false, vec![file(data, &parent, false)?]));
            }
            if data["type"] != "folder" {
                return Err(PARTIAL.into());
            }
            let label = data["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&parent);
            let meta = doc.get("metadata").unwrap_or(&data["metadata"]);
            if number(&meta["page"]).is_some_and(|p| p != page) {
                return Err(PARTIAL.into());
            }
            for count in [number(&meta["totalCount"]), number(&data["childrenCount"])]
                .into_iter()
                .flatten()
            {
                if total.is_some_and(|n| n != count) {
                    return Err(PARTIAL.into());
                }
                if count > LIMIT {
                    return Err("GoFile folder exceeds 5,000 items.".into());
                }
                total = Some(count);
            }
            if let Some(count) = number(&meta["totalPages"]) {
                if pages.is_some_and(|n| n != count) || count > 128 {
                    return Err(PARTIAL.into());
                }
                pages = Some(count.max(1));
            }
            let children = match data["children"].as_object() {
                Some(c) => c,
                None if total == Some(0) && page == 1 => break,
                _ => return Err(PARTIAL.into()),
            };
            for (key, child) in children {
                let key = child["id"].as_str().unwrap_or(key);
                if !seen.insert(key.to_string()) {
                    return Err(PARTIAL.into());
                }
                match child["type"].as_str() {
                    Some("folder") => {
                        if !valid(key) || !visited.insert(key.to_owned()) {
                            return Err(PARTIAL.into());
                        }
                        if number(&child["childrenCount"]) != Some(0) {
                            todo.push_back((
                                key.to_owned(),
                                child["name"].as_str().unwrap_or(label).to_owned(),
                                depth + 1,
                            ));
                        }
                    }
                    Some("file") => {
                        let next = file(child, label, true)?;
                        if seen_files.insert(next.url.clone()) {
                            out.push(next);
                        }
                    }
                    _ => return Err(PARTIAL.into()),
                }
                if seen.len() > LIMIT || out.len() > LIMIT {
                    return Err("GoFile folder exceeds 5,000 items.".into());
                }
            }
            let more = meta["hasNextPage"]
                .as_bool()
                .or_else(|| pages.map(|n| page < n))
                .or_else(|| total.map(|n| seen.len() < n))
                .unwrap_or(false);
            if pages.is_some_and(|n| more != (page < n))
                || total.is_some_and(|n| seen.len() > n || more != (seen.len() < n))
                || (more && children.is_empty())
                || (total.is_none()
                    && pages.is_none()
                    && meta["hasNextPage"].is_null()
                    && children.len() >= PAGE)
            {
                return Err(PARTIAL.into());
            }
            if !more {
                break;
            }
            page += 1;
        }
    }
    if out.is_empty() {
        return Err("No accessible files in this GoFile folder.".into());
    }
    Ok((true, out))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress, token: &str) -> Res<Plan> {
    let id = share(u).ok_or("Use a valid HTTPS GoFile share code.")?;
    if token.is_empty() {
        return Err(
            "Choose a GoFile Premium profile in Accounts, or use a direct file link.".into(),
        );
    }
    let (folder, mut items) = walk(id, &j.package, |key, n| {
        if p.pause.load(Relaxed) {
            return Err("Paused".into());
        }
        let addr=format!("https://api.gofile.io/contents/{key}?page={n}&pageSize={PAGE}&maxdepth=1&sortField=name&sortDirection=1");
        let r = http::api_get(&addr, token)?;
        match r.code {
            401 | 403 => {
                return Err(
                    "GoFile access denied. Check account, plan and sharing permissions.".into(),
                )
            }
            404 => return Err("GoFile could not find this share.".into()),
            429 => return Err("GoFile rate limit. Retry later.".into()),
            _ => {}
        }
        let (_, body) = hosts::page(r)?;
        serde_json::from_str(&body).map_err(|_| "Unreadable GoFile listing.".into())
    })?;
    if folder {
        Ok(Plan::Many(items))
    } else {
        let item = items.pop().ok_or(PARTIAL)?;
        hosts::only(j, &item.url, &item.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn first() -> Value {
        json!({"status":"ok","data":{"type":"folder","name":"Root","childrenCount":1,
    "children":{"1":{"type":"file","name":"one","link":"https://store-1.gofile.io/download/web/one"}}}})
    }
    #[test]
    fn listing_and_strict_destinations() {
        let mut v = first();
        assert_eq!(
            walk("ABC123", "go", |_, _| Ok(v.clone())).unwrap().1[0].package,
            "Root"
        );
        for bad in [
            "https://gofile.io.evil.example/download/web/1",
            "https://gofile.io:444/download/web/1",
            "https://api.gofile.io/contents/abc",
            "http://store.gofile.io/download/web/1",
            "https://x@gofile.io/download/1",
        ] {
            v["data"]["children"]["1"]["link"] = bad.into();
            assert!(walk("ABC123", "", |_, _| Ok(v.clone())).is_err());
        }
        assert!(walk("ABC123", "", |_, _| Ok(
            json!({"status":"error-notPremium"})
        ))
        .err()
        .unwrap()
        .contains("Premium"));
        assert!(!valid("------------------------------------"));
    }
    #[test]
    fn paged_folders_stable_ids_and_refresh() {
        let mut calls = vec![];
        let (_, items) = walk("ABC123", "go", |id, n| {
            calls.push((id.to_string(), n));
            let mut d = first();
            if id == "ABC123" {
                d["data"]["childrenCount"] = 2.into();
                d["metadata"] = json!({"page":n,"totalCount":2,"totalPages":2,"hasNextPage":n==1});
                if n == 1 {
                    d["data"]["children"] = json!({"ABC124":{"type":"folder","name":"Group"}});
                }
            } else {
                d["data"]["name"] = "Group".into();
                d["data"]["children"]["1"]["id"] = "ABC125".into();
                d["data"]["children"]["1"]["link"] =
                    "https://s.gofile.io/download/web/item?temp=example".into();
            }
            Ok(d)
        })
        .unwrap();
        assert_eq!(
            calls,
            vec![
                ("ABC123".into(), 1),
                ("ABC123".into(), 2),
                ("ABC124".into(), 1)
            ]
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].package, "Group");
        assert_eq!(items[1].url, "https://gofile.io/d/ABC125");
        let (many,single)=walk("ABC125","group",|_,_|Ok(json!({"status":"ok","data":{"type":"file","name":"item","link":"https://s.gofile.io/download/web/item?temp=fresh"}}))).unwrap();
        assert!(!many);
        assert!(single[0].url.ends_with("?temp=fresh"));
    }
    #[test]
    fn repeated_partial_and_cycles_stop() {
        let mut doc = first();
        doc["data"]["childrenCount"] = 2.into();
        let mut calls = 0;
        assert!(walk("ABC123", "", |_, _| {
            calls += 1;
            Ok(doc.clone())
        })
        .is_err());
        assert_eq!(calls, 2);
        doc["metadata"] = json!({"hasNextPage":false});
        assert!(walk("ABC123", "", |_, _| Ok(doc.clone())).is_err());
        let mut cycle = first();
        cycle["data"]["children"] = json!({"ABC123":{"type":"folder"}});
        assert!(walk("ABC123", "", |_, _| Ok(cycle.clone())).is_err());
        assert!(
            walk("ABC123", "", |_, _| Err("Paused".into()))
                .err()
                .unwrap()
                == "Paused"
        );
    }
}
