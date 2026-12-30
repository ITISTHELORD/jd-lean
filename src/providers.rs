//! Fixed provider routes. Only explicit cloud imports create account-bound references.
use crate::{
    accounts::{Access, Profile},
    hosts::{self, Plan, Seed},
    library::Res,
    transfer::{Job, Progress},
    transport as http,
};
use serde_json::Value;
use std::io::Read;
use url::Url;

pub(crate) fn data(mut response: http::Response) -> Res<Value> {
    match response.code {
        200 => (),
        401 | 403 => {
            return Err("Service rejected access. Check the active profile and permissions.".into())
        }
        429 => return Err("Service rate limit reached. Try later.".into()),
        n => return Err(format!("Provider returned HTTP {n}.")),
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    response
        .by_ref()
        .take(16_777_217)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the file listing.")?;
    if bytes.len() > 16_777_216 {
        return Err("Provider response exceeds 16 MiB.".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Unexpected provider response.".into())
}
fn tor_key(kind: &str) -> Res<&'static str> {
    match kind {
        "webdl" => Ok("web_id"),
        "torrents" => Ok("torrent_id"),
        "usenet" => Ok("usenet_id"),
        _ => Err("Unknown TorBox list.".into()),
    }
}
fn numeric(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
fn tor_items(profile: &str, kind: &str, json: &Value) -> Res<(usize, Vec<Seed>)> {
    tor_key(kind)?;
    if json["success"] != true {
        return Err("TorBox list unavailable. Check your API key and plan.".into());
    }
    let mut list = vec![];
    let entries = json["data"].as_array().ok_or("Unexpected TorBox list.")?;
    for entry in entries {
        if entry["download_present"] == false || entry["download_finished"] == false {
            continue;
        }
        if entry["download_finished"] != true
            && entry["download_present"] != true
            && !matches!(
                entry["download_state"].as_str(),
                Some("completed" | "cached" | "seeding")
            )
        {
            continue;
        }
        let Some(id) = numeric(&entry["id"]) else {
            continue;
        };
        let group = http::clean(entry["name"].as_str().unwrap_or("TorBox"));
        let Some(files) = entry["files"].as_array() else {
            continue;
        };
        for f in files {
            let Some(file) = numeric(&f["id"]).or_else(|| numeric(&f["file_id"])) else {
                continue;
            };
            let Some(name) = f["short_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| f["name"].as_str())
            else {
                continue;
            };
            list.push(Seed::new(
                &format!("https://jdlean.invalid/tor/{profile}/{kind}/{id}/{file}"),
                name.rsplit(['/', '\\']).next().unwrap_or("file"),
                &group,
            ));
            if list.len() > 5000 {
                return Err("TorBox list exceeds 5,000 files.".into());
            }
        }
    }
    Ok((entries.len(), list))
}
pub fn torbox(profile: &str, key: &str, kind: &str) -> Res<Vec<Seed>> {
    tor_key(kind)?;
    let mut offset = 0;
    let mut list = vec![];
    let mut known = std::collections::HashSet::new();
    for _ in 0..20 {
        let u = format!("https://api.torbox.app/v1/api/{kind}/mylist?offset={offset}&limit=100");
        let body = data(http::tor_get(&u, http::Auth::Tor(key))?)?;
        let (n, items) = tor_items(profile, kind, &body)?;
        list.extend(items.into_iter().filter(|i| known.insert(i.url.clone())));
        if list.len() > 5000 {
            return Err("TorBox list exceeds 5,000 files.".into());
        }
        if n < 100 {
            if list.is_empty() {
                return Err("No finished files in this TorBox list.".into());
            }
            return Ok(list);
        }
        offset += n;
        std::thread::sleep(std::time::Duration::from_millis(450))
    }
    Err("TorBox list exceeds the 20 page import limit.".into())
}
fn tor_ref(u: &Url, profile: &Profile) -> Res<(String, u64, u64)> {
    let seg: Vec<_> = u.path().split('/').collect();
    let err = "Enable the original TorBox profile to download this item.";
    if u.host_str() != Some("jdlean.invalid")
        || seg.len() != 6
        || seg[1] != "tor"
        || seg[2] != profile.id
    {
        return Err(err.into());
    }
    tor_key(seg[3])?;
    Ok((
        seg[3].into(),
        seg[4].parse().map_err(|_| err)?,
        seg[5].parse().map_err(|_| err)?,
    ))
}
fn tor_resolve(j: &Job, u: &Url, p: Option<&Profile>) -> Res<Plan> {
    let profile = p.ok_or("Enable your TorBox profile in Accounts.")?;
    let (kind, id, file) = tor_ref(u, profile)?;
    let Access::Tor(key) = &profile.access else {
        return Err("TorBox account unavailable.".into());
    };
    let mut endpoint =
        Url::parse(&format!("https://api.torbox.app/v1/api/{kind}/requestdl")).unwrap();
    endpoint
        .query_pairs_mut()
        .append_pair("token", key)
        .append_pair(tor_key(&kind)?, &id.to_string())
        .append_pair("file_id", &file.to_string())
        .append_pair("redirect", "false");
    let v = data(http::tor_get(endpoint.as_str(), http::Auth::TorLink)?)?;
    let link = http::parse(
        v["data"]
            .as_str()
            .ok_or("No TorBox link. Check availability or quota.")?,
    )?;
    if v["success"] != true
        || link.scheme() != "https"
        || http::local(&link)
        || link.as_str().contains(key)
        || link.host_str() == Some("api.torbox.app")
    {
        return Err("Unexpected TorBox download response.".into());
    }
    hosts::only(j, link.as_str(), &j.name)
}
pub(crate) fn ia_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s != ".."
        && s != "."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}
pub(crate) fn archive_items(id: &str, v: &Value) -> Res<Vec<Seed>> {
    if !ia_id(id) {
        return Err("Invalid Archive item identifier.".into());
    }
    let group = http::clean(v["metadata"]["title"].as_str().unwrap_or(id));
    let mut result = vec![];
    let files = v["files"]
        .as_array()
        .ok_or("No Archive file list available.")?;
    for row in files {
        let Some(name) = row["name"].as_str() else {
            continue;
        };
        if name.split('/').any(|p| {
            matches!(p, "" | "." | "..") || p.contains('\\') || p.chars().any(char::is_control)
        }) {
            continue;
        }
        let mut u = Url::parse("https://archive.org/download").unwrap();
        u.path_segments_mut()
            .unwrap()
            .push(id)
            .extend(name.split('/'));
        result.push(Seed::new(
            u.as_str(),
            name.rsplit('/').next().unwrap(),
            &group,
        ));
        if result.len() > 5000 {
            return Err("Archive item exceeds the 5,000-file import limit.".into());
        }
    }
    if result.is_empty() {
        Err("No files found in this Archive item.".into())
    } else {
        Ok(result)
    }
}
fn archive_file(j: &Job, u: &Url, access: Option<&Access>) -> Res<Plan> {
    let mut job = j.clone();
    if let Some(a @ Access::Archive(..)) = access {
        let path = if u.host_str() == Some("s3.us.archive.org") {
            u.path().trim_start_matches('/')
        } else {
            u.path()
                .strip_prefix("/download/")
                .ok_or("Expected an Archive download link.")?
        };
        let (id, file) = path.split_once('/').ok_or("Expected an Archive file.")?;
        if !ia_id(id)
            || file.is_empty()
            || u.query().is_some()
            || u.scheme() != "https"
            || u.port().is_some()
        {
            return Err("Use a canonical HTTPS Archive file URL without parameters for S3.".into());
        }
        let s3 = http::parse(&format!("https://s3.us.archive.org/{id}/{file}"))?;
        job.url = s3.into();
        job.archive_auth = Some(a.clone());
    }
    Ok(Plan::One(job))
}
pub fn resolve(j: &Job, p: &Progress, profile: Option<&Profile>, legacy: &str) -> Res<Plan> {
    let u = http::parse(&j.url)?;
    let h = u.host_str().unwrap_or("");
    let access = profile.map(|a| &a.access);
    if h == "jdlean.invalid" {
        return tor_resolve(j, &u, profile);
    }
    if !j.scan {
        if crate::dash::route(&u) && !crate::public::recognised(&u) {
            return crate::dash::resolve(j, &u, p);
        }
        if let Some(plan) = crate::shortlinks::resolve(&u, p) {
            return plan;
        }
        if let Some(plan) = crate::shares::resolve(j, &u) {
            return plan;
        }
        if let Some(plan) = crate::clips::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::album::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::galleries::resolve(&u, p) {
            return plan;
        }
        if let Some(plan) = crate::filehosts::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::filester::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::storage::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::pcloud::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::pixeldrain::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::public_pages::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::families::resolve(j, &u, p) {
            return plan;
        }
        if let Some(plan) = crate::repositories::resolve(&u, p) {
            return plan;
        }
        if let Some(plan) = crate::public::resolve(j, &u) {
            return plan;
        }
        if let Some(plan) = crate::list_input::resolve(&u, p) {
            return plan;
        }
        if let Some(plan) = crate::manifests::resolve(&u, p) {
            return plan;
        }
        if matches!(h, "archive.org" | "www.archive.org") {
            let path = u.path().trim_end_matches('/');
            if let Some(id) = path
                .strip_prefix("/details/")
                .or_else(|| path.strip_prefix("/download/"))
                .filter(|id| ia_id(id))
            {
                let body = data(http::get(
                    &format!("https://archive.org/metadata/{id}"),
                    None,
                    None,
                )?)?;
                return archive_items(id, &body).map(Plan::Many);
            }
            if path.starts_with("/download/") {
                return archive_file(j, &u, access);
            }
        }
        if h == "s3.us.archive.org" {
            return archive_file(j, &u, access);
        }
        if matches!(h, "www.dropbox.com" | "dropbox.com")
            && u.scheme() == "https"
            && (u.path().starts_with("/scl/fi/") || u.path().starts_with("/s/"))
        {
            let mut direct = u.clone();
            direct.set_query(None);
            direct
                .query_pairs_mut()
                .extend_pairs(u.query_pairs().filter(|(k, _)| k != "dl" && k != "raw"))
                .append_pair("dl", "1");
            return hosts::only(j, direct.as_str(), "");
        }
    }
    let jar = if let Some(Access::Youtube(path)) = access {
        Some(path.as_str())
    } else {
        None
    };
    let token = if let Some(Access::Gofile(k)) = access {
        k.as_str()
    } else {
        legacy
    };
    hosts::resolve(j, p, token, jar)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn torbox_ready_only() {
        let v = serde_json::json!({"success":true,"data":[{"id":123,"download_present":true,"files":[{"id":0,"name":"dir/one.mp4"}]},{"id":456,"download_finished":false,"files":[{"id":4,"name":"not-yet"}]}]});
        for k in ["torrents", "webdl", "usenet"] {
            let (_, items) = tor_items("same", k, &v).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "one.mp4");
            let mut profile = Profile {
                id: "same".into(),
                enabled: true,
                name: "Fixture".into(),
                access: Access::Tor("fake-key".into()),
            };
            let url = http::parse(&items[0].url).unwrap();
            assert!(!url.as_str().contains("fake-key"));
            assert_eq!(tor_ref(&url, &profile).unwrap(), (k.to_owned(), 123, 0));
            profile.id = "other".into();
            assert!(tor_ref(&url, &profile).is_err());
        }
    }
    #[test]
    fn archive_files() {
        let v = serde_json::json!({"files":[{"name":"video/A #1.mkv"},{"name":"../escape"},{"name":"file.bin"}]});
        let items = archive_items("collection", &v).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].url,
            "https://archive.org/download/collection/video/A%20%231.mkv"
        );
        let j = Job::make(
            &items[0].url,
            std::env::temp_dir().to_str().unwrap(),
            "",
            "",
            "",
        )
        .unwrap();
        let Plan::One(a) = archive_file(
            &j,
            &http::parse(&j.url).unwrap(),
            Some(&Access::Archive("user".into(), "hidden_secret".into())),
        )
        .unwrap() else {
            panic!()
        };
        assert!(a.url.starts_with("https://s3.us.archive.org/collection/"));
        assert!(!serde_json::to_string(&a).unwrap().contains("hidden_secret"));
    }
    #[test]
    fn dropbox_keep_key() {
        let j = Job::make(
            "https://www.dropbox.com/scl/fi/abc/file.pdf?rlkey=example&dl=0",
            std::env::temp_dir().to_str().unwrap(),
            "",
            "",
            "",
        )
        .unwrap();
        let Plan::One(a) = resolve(&j, &Progress::default(), None, "").unwrap() else {
            panic!()
        };
        assert!(a.url.contains("rlkey=example&dl=1"))
    }
}
// Separate user-confirmed action. Ordinary transfers never send their source to TorBox.
pub(crate) fn web_target(raw: &str) -> Res<String> {
    if raw.contains('#') || crate::clipboard::address(raw).is_none() {
        return Err("Use a public HTTPS file link without sign-in parameters.".into());
    }
    let u = http::parse(raw.trim())?;
    if u.scheme() != "https"
        || u.port().is_some()
        || http::local(&u)
        || u.host_str().is_none_or(|h| {
            h.ends_with(".invalid")
                || h == "torbox.app"
                || h.ends_with(".torbox.app")
                || crate::megacloud::is_share(h)
        })
        || u.fragment().is_some()
        || u.query_pairs().any(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "token" | "authorization" | "api_key" | "access_token" | "apikey" | "code"
            )
        })
    {
        return Err("Choose a public HTTPS file link without account keys.".into());
    }
    Ok(u.into())
}
pub fn submit_web(key: &str, link: &str) -> Res<()> {
    let url = web_target(link)?;
    if !crate::accounts::key(key) {
        return Err("Invalid TorBox key.".into());
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "TorBox runtime unavailable.")?;
    rt.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|_| "Cannot start TorBox client.")?;
        let mut r = client
            .post("https://api.torbox.app/v1/api/webdl/createwebdownload")
            .bearer_auth(key)
            .form(&[("link", url.as_str())])
            .send()
            .await
            .map_err(|_| "No confirmation. Check TorBox before retrying.")?;
        if !r.status().is_success() {
            return Err(format!(
                "TorBox HTTP {}. Check the link, quota and Web list before retrying.",
                r.status().as_u16()
            ));
        }
        let mut buf = vec![];
        while let Some(chunk) = r
            .chunk()
            .await
            .map_err(|_| "Incomplete response. Check TorBox before retrying.")?
        {
            if buf.len() + chunk.len() > 512 * 1024 {
                return Err("Unexpected response. Check TorBox Web downloads.".into());
            }
            buf.extend_from_slice(&chunk);
        }
        let doc: Value = serde_json::from_slice(&buf)
            .map_err(|_| "No confirmation. Check TorBox before retrying.")?;
        if doc["success"] != true {
            return Err(
                "TorBox did not accept the request. Check link support or your plan.".into(),
            );
        }
        Ok(())
    })
}
#[test]
fn web_validation() {
    assert!(web_target("https://www.example.org/x.zip").is_ok());
    for x in [
        "http://www.example.org/x",
        "https://127.0.0.1/x",
        "https://a.example/x?token=hidden",
        "https://example.org/doc#secret",
        "https://a.example/x?sig=hidden",
        "https://example.org:8443/x",
        "https://jdlean.invalid/tor/abc",
        "https://mega.nz/file/id#key",
        "https://user:test@www.example.org/x",
    ] {
        assert!(web_target(x).is_err())
    }
}
