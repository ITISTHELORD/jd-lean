//! Public cloud shares with no profile. Keep the stable share in the protected
//! queue. Ask for temporary media URLs only when the user starts a file.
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

const BAD: &str = "The shared folder changed or returned incomplete data. Refresh the share.";
fn hash(raw: &str) -> Res<String> {
    if raw.len() != 64 || !raw.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(BAD.into());
    }
    Ok(raw.to_ascii_lowercase())
}
fn clean(s: &str) -> bool {
    plugins::clean_part(s) && !s.contains('\u{fffd}') && s.trim() == s
}
fn bin(u: &Url) -> Option<&str> {
    if u.host_str() != Some("filebin.net")
        || !plugins::safe(u)
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return None;
    }
    let id = u.path().strip_prefix('/')?.trim_end_matches('/');
    (plugins::slug(id)
        && !matches!(
            id,
            "api"
                | "qr"
                | "about"
                | "archive"
                | "sha1"
                | "sha256"
                | "md5"
                | "contact"
                | "privacy"
                | "terms"
                | "stats"
                | "abuse"
                | "robots"
                | "admin"
                | "status"
        ))
    .then_some(id)
}
fn bin_files(id: &str, text: &str) -> Res<Vec<Seed>> {
    if !plugins::slug(id) {
        return Err(BAD.into());
    }
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines().filter(|s| !s.trim().is_empty()) {
        let (sha, name) = line.split_once("  ").ok_or(BAD)?;
        if list.len() >= plugins::MAX_FILES || !clean(name) || !seen.insert(name) {
            return Err(BAD.into());
        }
        let mut u = http::parse("https://filebin.net/")?;
        u.path_segments_mut().map_err(|_| BAD)?.push(id).push(name);
        let mut item = Seed::new(u.as_str(), &http::clean(name), id);
        item.checksum = hash(sha)?;
        list.push(item);
    }
    if list.is_empty() {
        return Err("No files in this bin.".into());
    }
    Ok(list)
}

#[derive(Clone, Debug)]
struct Disk {
    base: Url,
    path: String,
    file: bool,
}
fn safe_path(s: &str) -> bool {
    s.len() <= 1024
        && s.starts_with('/')
        && s.split('/').count() <= 40
        && (s == "/" || s[1..].split('/').all(clean))
}
fn disk(u: &Url) -> Option<Disk> {
    if !matches!(
        u.host_str()?,
        "disk.yandex.com"
            | "disk.yandex.ru"
            | "disk.yandex.com.tr"
            | "disk.yandex.kz"
            | "disk.yandex.by"
            | "yadi.sk"
            | "disk.360.yandex.ru"
    ) || !plugins::safe(u)
        || u.fragment().is_some()
    {
        return None;
    }
    let mut parts = u.path().trim_end_matches('/').strip_prefix('/')?.split('/');
    let kind = parts.next()?;
    let key = parts.next()?;
    if !matches!(kind, "i" | "d") || !plugins::slug(key) || key.len() < 6 || parts.next().is_some()
    {
        return None;
    }
    let mut path = None;
    let mut file = false;
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "path" if path.is_none() && safe_path(&v) => path = Some(v.into_owned()),
            "item" if !file && v == "file" => file = true,
            _ => return None,
        }
    }
    if file && path.as_deref().is_none_or(|s| s == "/") {
        return None;
    }
    let mut base = u.clone();
    base.set_query(None);
    base.set_path(&format!("/{kind}/{key}"));
    Some(Disk {
        base,
        path: path.unwrap_or_else(|| "/".to_string()),
        file,
    })
}
impl Disk {
    fn endpoint(&self, offset: Option<usize>) -> Res<Url> {
        let mut url = http::parse(if offset.is_some() {
            "https://cloud-api.yandex.net/v1/disk/public/resources"
        } else {
            "https://cloud-api.yandex.net/v1/disk/public/resources/download"
        })?;
        let mut q = url.query_pairs_mut();
        q.append_pair("public_key", self.base.as_str());
        if self.path != "/" {
            q.append_pair("path", &self.path);
        }
        if let Some(n) = offset {
            q.append_pair("limit", "100")
                .append_pair("offset", &n.to_string())
                .append_pair("sort", "name");
        }
        drop(q);
        http::parse(url.as_str())
    }
    fn request(&self, p: &Progress, offset: Option<usize>) -> Res<Value> {
        let u = self.endpoint(offset)?;
        let (_, body) = plugins::body("Yandex Disk", &u, p, |s| *s == u, None)?;
        let doc: Value = serde_json::from_str(&body).map_err(|_| BAD)?;
        if doc.get("error").is_some() {
            return Err("Yandex Disk declined this public share.".into());
        }
        Ok(doc)
    }
    fn inspect(&self, mut read: impl FnMut(usize) -> Res<Value>) -> Res<Found> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut total = None;
        let mut title = None;
        for _ in 0..100 {
            let doc = read(out.len())?;
            let group = doc["name"].as_str().filter(|v| clean(v)).ok_or(BAD)?;
            if title.get_or_insert_with(|| group.to_string()) != group {
                return Err(BAD.into());
            }
            match doc["type"].as_str() {
                Some("file") if out.is_empty() => return Ok(Found::Single(http::clean(group))),
                Some("dir") => {}
                _ => return Err(BAD.into()),
            }
            let listing = &doc["_embedded"];
            if listing["offset"].as_u64() != Some(out.len() as u64)
                || listing["path"].as_str() != Some(self.path.as_str())
            {
                return Err(BAD.into());
            }
            let n = listing["total"].as_u64().ok_or(BAD)?;
            if n > plugins::MAX_FILES as u64 {
                return Err("This folder exceeds 5,000 items. Choose a smaller folder.".into());
            }
            if n == 0 && out.is_empty() {
                return Err("The shared directory has no files.".into());
            }
            if *total.get_or_insert(n) != n {
                return Err(BAD.into());
            }
            let items = listing["items"]
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= 100)
                .ok_or(BAD)?;
            if out.len() + items.len() > n as usize {
                return Err(BAD.into());
            }
            for row in items {
                let name = row["name"].as_str().filter(|v| clean(v)).ok_or(BAD)?;
                let path = format!("{}/{}", self.path.trim_end_matches('/'), name);
                if !safe_path(&path)
                    || row["path"].as_str() != Some(&path)
                    || !seen.insert(path.clone())
                {
                    return Err(BAD.into());
                }
                let mut url = self.base.clone();
                url.query_pairs_mut().append_pair("path", &path);
                let mut sha = String::new();
                match row["type"].as_str() {
                    Some("file") => {
                        url.query_pairs_mut().append_pair("item", "file");
                        if let Some(h) = row["sha256"].as_str() {
                            sha = hash(h)?;
                        }
                    }
                    Some("dir") => {}
                    _ => return Err(BAD.into()),
                }
                let mut child = Seed::new(url.as_str(), &http::clean(name), &http::clean(group));
                child.checksum = sha;
                out.push(child);
            }
            if out.len() == n as usize {
                return Ok(Found::Many(out));
            }
        }
        Err("Folder exceeds the page limit.".into())
    }
}
fn download(doc: &Value) -> Res<Url> {
    if doc["method"].as_str() != Some("GET") || doc["templated"].as_bool() != Some(false) {
        return Err(BAD.into());
    }
    let url = http::parse(doc["href"].as_str().ok_or(BAD)?)?;
    let host = url.host_str().unwrap_or_default();
    if !plugins::safe(&url)
        || !matches!(
            host,
            "downloader.disk.yandex.ru"
                | "downloader.disk.yandex.com"
                | "downloader.dst.yandex.ru"
                | "downloader.disk.yandex.net"
        )
        || !url.path().starts_with("/disk/")
    {
        return Err("Unexpected Yandex Disk file address.".into());
    }
    Ok(url)
}
pub(crate) fn service(u: &Url) -> Option<(&'static str, bool)> {
    if u.host_str() == Some("filebin.net") {
        return bin(u).map(|_| ("Filebin", true));
    }
    disk(u).map(|d| ("Yandex Disk", !d.file))
}
pub(crate) fn inspect(u: &Url, p: &Progress) -> Res<Found> {
    if let Some(id) = bin(u) {
        let endpoint = http::parse(&format!("https://filebin.net/sha256/{id}"))?;
        let (_, listing) = plugins::body("Filebin", &endpoint, p, |v| *v == endpoint, None)?;
        return bin_files(id, &listing).map(Found::Many);
    }
    let disk = disk(u).filter(|v| !v.file).ok_or(BAD)?;
    disk.inspect(|offset| disk.request(p, Some(offset)))
}
pub(crate) fn resolve(j: &Job, u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let (_, folder) = service(u)?;
    Some((|| {
        let mut name = String::new();
        if folder && !j.checked_single {
            match inspect(u, p)? {
                Found::Many(list) => return Ok(Plan::Many(list)),
                Found::Single(n) => name = n,
                Found::Extras(_) => return Err(BAD.into()),
            }
        }
        let d = disk(u).ok_or(BAD)?;
        let actual = download(&d.request(p, None)?)?;
        if name.is_empty() {
            name = if d.file {
                d.path.rsplit('/').next().unwrap_or_default().into()
            } else {
                j.name.clone()
            };
        }
        hosts::only(j, actual.as_str(), &name)
    })())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn filebin_hashes_and_paths() {
        let sha = "Ab".repeat(32);
        let list = bin_files(
            "example01",
            &format!("{sha}  A& B #1.pdf\n{sha}  vidéo.mp4\n"),
        )
        .unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].checksum, sha.to_ascii_lowercase());
        assert_eq!(
            list[0].url,
            "https://filebin.net/example01/A&%20B%20%231.pdf"
        );
        assert!(bin(&http::parse(&list[0].url).unwrap()).is_none());
        for v in [
            "https://filebin.net/sha256/id",
            "https://filebin.net/api",
            "https://filebin.net.evil.example/a",
            "http://filebin.net/fixture",
            "https://filebin.net/A?key=example",
        ] {
            assert!(bin(&http::parse(v).unwrap()).is_none());
        }
        for v in ["a.zip\na", "../oops", r"..\oops", " ", "."] {
            assert!(bin_files("sample", &format!("{sha}  {v}")).is_err());
        }
        assert!(bin_files("sample", &format!("{sha}  name\n{sha}  name")).is_err());
    }
    #[test]
    fn public_folder_keeps_file_and_folder_separate() {
        let d = disk(&http::parse("https://yadi.sk/d/fake123Abc").unwrap()).unwrap();
        let page = |n: usize| json!({"type":"dir","name":"Share","_embedded":{"offset":n,"total":2,"path":"/","items":[if n==0{json!({"name":"A + B","path":"/A + B","type":"dir"})}else{json!({"name":"sample.txt","path":"/sample.txt","type":"file","sha256":"ba".repeat(32)})}]}});
        let Found::Many(list) = d.inspect(|n| Ok(page(n))).unwrap() else {
            panic!()
        };
        assert_eq!(list.len(), 2);
        let sub = disk(&http::parse(&list[0].url).unwrap()).unwrap();
        let file = disk(&http::parse(&list[1].url).unwrap()).unwrap();
        assert_eq!(sub.path, "/A + B");
        assert!(!sub.file && file.file);
        assert!(sub
            .endpoint(Some(5))
            .unwrap()
            .query_pairs()
            .any(|(k, v)| k == "path" && v == "/A + B"));
        assert!(file.endpoint(None).unwrap().path().ends_with("/download"));
        assert_eq!(list[1].checksum, "ba".repeat(32));
        assert!(d.inspect(|_| Ok(page(0))).is_err());
        let mut v = page(0);
        v["_embedded"]["items"][0]["path"] = "/private/out".into();
        assert!(d.inspect(|_| Ok(v.clone())).is_err());
        assert!(d
            .inspect(|_| Ok(json!({"name":"A.zip","type":"file"})))
            .is_ok());
        let ok = json!({"href":"https://downloader.disk.yandex.ru/disk/example","method":"GET","templated":false});
        assert!(download(&ok).is_ok());
        for bad in [
            "https://downloader.disk.yandex.ru.example.org/disk/key",
            "http://downloader.disk.yandex.ru/disk/file",
            "https://127.0.0.1/disk/file",
            "https://downloader.disk.yandex.ru/preview/1",
        ] {
            let mut item = ok.clone();
            item["href"] = bad.into();
            assert!(download(&item).is_err());
        }
    }
}
