//! Public Filester shares. Only the original logical share, never a generated
//! download address, goes into a stored job or appears in the activity log.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    plugins::{self, MAX_FILES},
    transfer::{Job, Progress},
    transport as http,
};
use scraper::{Html, Selector};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use url::Url;
const ZONES: [&str; 4] = ["filester.me", "filester.si", "filester.sh", "filester.gg"];
const API: &str = "/v2/api/public/download";
const BAD: &str = "Filester did not return a valid public download. Check the original share.";
const LOCKED: &str =
    "Filester requires verification or a password. Open the share in your browser.";
fn site(u: &Url) -> bool {
    let h = u.host_str().unwrap_or_default();
    plugins::safe(u) && ZONES.contains(&h.strip_prefix("www.").unwrap_or(h))
}
fn endpoint(u: &Url) -> bool {
    site(u) && u.path() == API && u.query().is_none() && u.fragment().is_none()
}
#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum Share<'a> {
    File(&'a str),
    Folder(&'a str),
}
fn file_id(s: &str) -> bool {
    (2..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}
pub(crate) fn route(u: &Url) -> Option<Share<'_>> {
    if !site(u) {
        return None;
    }
    let path = u.path().trim_end_matches('/');
    if let Some(key) = path.strip_prefix("/d/").filter(|s| file_id(s)) {
        return Some(Share::File(key));
    }
    let id = path.strip_prefix("/f/")?;
    (id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(Share::Folder(id))
}
fn file_page(u: &Url) -> bool {
    matches!(route(u), Some(Share::File(_)))
}
fn folder_page(u: &Url) -> bool {
    matches!(route(u), Some(Share::Folder(_)))
}
fn response(d: &Value) -> Res<(Url, String)> {
    if d["success"] != true {
        return Err(
            "Filester declined the request. Check the share, permissions and limits.".into(),
        );
    }
    let field = |key: &str| {
        d[key]
            .as_str()
            .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control) && s.len() <= 2048)
            .ok_or(BAD)
    };
    let server = field("server")?;
    let origin = if server.contains("://") {
        server.to_owned()
    } else {
        format!("https://{server}")
    };
    let mut url = http::parse(&origin)?;
    if !plugins::safe(&url)
        || url.path() != "/"
        || url.query().is_some()
        || !ZONES
            .iter()
            .any(|z| plugins::at(url.host_str().unwrap_or(""), z))
    {
        return Err("Filester returned an unexpected file server.".into());
    }
    let file = field("file")?;
    let name = field("name")?;
    let token = field("token")?;
    if !plugins::clean_part(name) || file.split('/').count() > 8 {
        return Err(BAD.into());
    }
    {
        let mut path = url.path_segments_mut().map_err(|_| BAD)?;
        path.push("v2");
        for s in file.split('/') {
            let item = percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .map_err(|_| BAD)?;
            if !plugins::clean_part(&item) {
                return Err(BAD.into());
            }
            path.push(&item);
        }
    }
    url.query_pairs_mut()
        .append_pair("token", token)
        .append_pair("download", "true")
        .append_pair("n", name);
    Ok((http::parse(url.as_str())?, http::clean(name)))
}
fn locked(body: &str) -> bool {
    let s = body.to_ascii_lowercase();
    [
        "this folder is password protected",
        "this file is password protected",
        "<title>just a moment",
        "type=\"password\"",
        "type='password'",
        "cf-turnstile",
    ]
    .iter()
    .any(|k| s.contains(k))
}
fn title(body: &str) -> Res<String> {
    if locked(body) {
        return Err(LOCKED.into());
    }
    for (_, s) in body
        .match_indices("window.fileName")
        .map(|(i, k)| (k, &body[i + k.len()..]))
    {
        let Some(s) = s.trim_start().strip_prefix('=') else {
            continue;
        };
        if let Some(Ok(name)) = serde_json::Deserializer::from_str(s.trim_start())
            .into_iter::<String>()
            .next()
        {
            if plugins::clean_part(&name) {
                return Ok(http::clean(&name));
            }
        }
    }
    Err("Filester name is not available until Start.".into())
}
pub(crate) fn name(u: &Url, p: &Progress) -> Option<Res<String>> {
    let Some(Share::File(id)) = route(u) else {
        return None;
    };
    Some(
        plugins::body("Filester", u, p, file_page, None).and_then(|(base, body)| {
            if route(&base) != Some(Share::File(id)) {
                return Err(BAD.into());
            }
            title(&body)
        }),
    )
}
fn on_click(s: &str) -> Option<&str> {
    let s = s
        .trim()
        .strip_prefix("return ")
        .unwrap_or(s.trim())
        .strip_prefix("downloadFile(")?
        .trim_start();
    let q = s.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (id, tail) = s[1..].split_once(q)?;
    (file_id(id) && matches!(tail.trim(), ")" | ");")).then_some(id)
}
fn pages(root: &Url, mut fetch: impl FnMut(&Url) -> Res<(Url, String)>) -> Res<Vec<Seed>> {
    let mut todo = VecDeque::from([(root.clone(), 0)]);
    let mut seen = HashSet::new();
    let mut children = HashSet::new();
    let mut out = vec![];
    let items = Selector::parse("a[href], [onclick], [data-file-slug]").unwrap();
    let heading = Selector::parse("h1.folder-title, h1, title").unwrap();
    let folder_title = Selector::parse("h1.folder-title").unwrap();
    let mut count = 0;
    while let Some((mut here, depth)) = todo.pop_front() {
        count += 1;
        if count > 80 || depth > 12 {
            return Err("Filester share too large. Open a smaller folder.".into());
        }
        let Some(Share::Folder(requested)) = route(&here) else {
            return Err(BAD.into());
        };
        let key = requested.to_owned();
        if !seen.insert(key.clone()) {
            continue;
        }
        let mut previous = 0;
        for i in 1..=20 {
            let (base, body) = fetch(&here)?;
            if route(&base) != Some(Share::Folder(&key)) {
                return Err("Filester redirected to a different share.".into());
            }
            if locked(&body) {
                return Err(LOCKED.into());
            }
            let html = Html::parse_document(&body);
            let pack = html
                .select(&folder_title)
                .next()
                .or_else(|| html.select(&heading).next())
                .map(|e| e.text().collect::<String>().trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or("Filester".into());
            let mut next = None;
            let mut found = 0;
            let mut added = 0;
            let page = base
                .query_pairs()
                .find(|(k, _)| k == "page")
                .and_then(|(_, v)| v.parse::<usize>().ok())
                .unwrap_or(1);
            if previous != 0 && page != previous + 1 {
                return Err("Filester pagination did not advance.".into());
            }
            previous = page;
            for e in html.select(&items) {
                let Some(url) = e
                    .attr("data-file-slug")
                    .filter(|s| file_id(s))
                    .or_else(|| e.attr("onclick").and_then(on_click))
                    .and_then(|s| base.join(&format!("/d/{s}")).ok())
                    .or_else(|| e.attr("href").and_then(|s| base.join(s).ok()))
                else {
                    continue;
                };
                match route(&url) {
                    Some(Share::File(id)) => {
                        found += 1;
                        if !children.insert(id.to_owned()) {
                            continue;
                        }
                        let label = e
                            .ancestors()
                            .take(5)
                            .filter_map(scraper::ElementRef::wrap)
                            .find_map(|v| v.attr("data-name"));
                        let name = e
                            .attr("data-name")
                            .or(label)
                            .or_else(|| e.attr("title"))
                            .filter(|s| plugins::clean_part(s))
                            .unwrap_or(id);
                        let clean = base.join(&format!("/d/{id}")).map_err(|_| BAD)?;
                        out.push(Seed::new(clean.as_str(), &http::clean(name), &pack));
                        added += 1;
                    }
                    Some(Share::Folder(id)) if id == key => {
                        if page < 10000
                            && url
                                .query_pairs()
                                .any(|(k, n)| k == "page" && n.parse::<usize>() == Ok(page + 1))
                        {
                            let mut more = base.clone();
                            more.set_fragment(None);
                            more.set_query(Some(&format!("page={}", page + 1)));
                            next = Some(more);
                        }
                    }
                    Some(Share::Folder(id)) => {
                        // Breadcrumbs and parent folders are outside the selected share.
                        if e.ancestors()
                            .take(6)
                            .filter_map(scraper::ElementRef::wrap)
                            .chain(std::iter::once(e))
                            .any(|a| {
                                a.value().name() == "nav"
                                    || a.attr("rel") == Some("up")
                                    || a.attr("class").is_some_and(|s| {
                                        s.contains("breadcrumb")
                                            || s.contains("parent-folder")
                                            || s.contains("back-button")
                                    })
                            })
                        {
                            continue;
                        }
                        if !e.attr("class").is_some_and(|s| s.contains("folder"))
                            && e.attr("data-name").is_none()
                            && !e
                                .ancestors()
                                .take(4)
                                .filter_map(scraper::ElementRef::wrap)
                                .any(|a| {
                                    a.attr("data-name").is_some()
                                        || a.attr("class").is_some_and(|s| {
                                            s.contains("folder-item") || s.contains("file-item")
                                        })
                                })
                        {
                            continue;
                        }
                        found += 1;
                        if !seen.contains(id)
                            && !todo
                                .iter()
                                .any(|(u, _)| route(u) == Some(Share::Folder(id)))
                        {
                            todo.push_back((
                                base.join(&format!("/f/{id}")).map_err(|_| BAD)?,
                                depth + 1,
                            ));
                            added += 1;
                        }
                    }
                    None => {}
                }
                if out.len() > MAX_FILES || todo.len() > 80 {
                    return Err("Filester exceeds the collection limit.".into());
                }
            }
            if found == 0 && !body.contains("empty-state") {
                return Err("No public Filester items found on a folder page.".into());
            }
            if i > 1 && found > 0 && added == 0 {
                return Err("Filester repeated the previous page.".into());
            }
            let Some(v) = next else { break };
            if i == 20 {
                return Err("Filester returned more than 20 pages in one folder.".into());
            }
            here = v;
        }
    }
    if out.is_empty() {
        return Err("No public Filester files found.".into());
    }
    Ok(out)
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    match route(u)? {
        Share::File(id) => Some((|| {
            let endpoint_url = u.join(API).map_err(|_| BAD)?;
            let doc = plugins::json(
                "Filester",
                &endpoint_url,
                p,
                endpoint,
                Some(&json!({"file_slug":id})),
            )?;
            let (direct, name) = response(&doc)?;
            hosts::only(j, direct.as_str(), &name)
        })()),
        Share::Folder(_) => Some(
            pages(u, |link| {
                plugins::body("Filester", link, p, folder_page, None)
            })
            .map(Plan::Many),
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_and_server_scope() {
        let u = http::parse("https://www.filester.me/d/Sample123").unwrap();
        assert_eq!(route(&u), Some(Share::File("Sample123")));
        assert!(endpoint(&u.join(API).unwrap()));
        assert!(!endpoint(&u));
        assert!(route(&http::parse("https://bogusfilester.me/d/Sample123").unwrap()).is_none());
        let mut d = json!({"success":true,"file":"store/obj%20x","name":"Notes & 1.pdf","server":"https://dl1.filester.me","token":"fake+fixture&n=other"});
        let (file, name) = response(&d).unwrap();
        assert_eq!(name, "Notes & 1.pdf");
        assert_eq!(file.path(), "/v2/store/obj%20x");
        assert_eq!(file.query_pairs().count(), 3);
        assert_eq!(file.query_pairs().last().unwrap().1, name);
        for f in ["../dir", "%2e%2e/data", "%2Fslash", "bad//name"] {
            d["file"] = f.into();
            assert!(response(&d).is_err());
        }
        d["file"] = "ok".into();
        for server in [
            "https://dl.filester.me.invalid",
            "http://dl.filester.me",
            "https://127.0.0.1",
            "https://u@filester.me",
            "https://filester.me:8080",
            "https://filester.me/a/b",
        ] {
            d["server"] = server.into();
            assert!(response(&d).is_err());
        }
        assert!(response(&json!({"success":false})).is_err());
        assert_eq!(
            title(r#"<script>window.fileName = "a\u0020b.zip";</script>"#).unwrap(),
            "a b.zip"
        );
    }
    #[test]
    fn public_folders() {
        let root = http::parse("https://filester.si/f/0123456789abcdef").unwrap();
        let mut count = 0;
        let items=pages(&root,|u|{
            count+=1;
            let body=match count{
                1=>r#"<h1 class="folder-title">Root &amp; branch</h1><nav><a href="/f/1234123412341234" class="folder">Parent</a></nav><div data-name="Title.zip"><button onclick="downloadFile('abc')">Download</button></div><a href="/d/abc">dup</a><a href="https://evil.invalid/d/bad">ignore</a><a href="/f/abcdef0123456789" class="folder-item">Sub</a><a href="?page=2">2</a>"#,
                2=>{assert_eq!(u.query(),Some("page=2"));r#"<a data-name="Second.mp4" href="/d/two">Two</a>"#}
                3=>{assert!(u.path().ends_with("abcdef0123456789"));r#"<h1>Nested</h1><button data-file-slug="third">Three</button>"#}
                _=>panic!(),
            };
            Ok((u.clone(),body.into()))
        }).unwrap();
        assert_eq!(count, 3);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].name, "Title.zip");
        assert_eq!(items[0].package, "Root & branch");
        assert_eq!(items[2].package, "Nested");
        assert!(pages(&root, |u| Ok((
            u.clone(),
            "<p>This folder is password protected.</p>".into()
        )))
        .is_err());
        assert!(pages(&root, |_| Ok((
            http::parse("https://other.invalid/f/0123456789abcdef")?,
            String::new()
        )))
        .is_err())
    }
}
