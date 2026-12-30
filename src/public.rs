//! Standalone public link handlers. Only resolve on Start, never on clipboard collection.
//! The saved source stays intact so a retry can obtain a fresh file address.
use crate::{
    hosts::{self, Plan, Seed},
    library::Res,
    providers,
    transfer::Job,
    transport as http,
};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}
fn slug(value: &str) -> bool {
    value.len() <= 200
        && !matches!(value, "" | "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn parts(u: &Url) -> Vec<&str> {
    u.path().trim_start_matches('/').split('/').collect()
}
fn public(u: &Url) -> bool {
    u.scheme() == "https" && u.port().is_none() && u.username().is_empty() && u.password().is_none()
}
fn share(u: &Url) -> Option<Url> {
    if !public(u) {
        return None;
    }
    let host = u.host_str()?;
    if host == "drive.google.com" {
        let id = match parts(u).as_slice() {
            ["file", "d", v, "view" | "preview" | "edit" | ""] | ["file", "d", v] => v.to_string(),
            ["open"] => u.query_pairs().find(|(k, _)| k == "id")?.1.into_owned(),
            _ => return None,
        };
        if !identifier(&id) {
            return None;
        }
        let mut direct = Url::parse("https://drive.google.com/uc").ok()?;
        direct
            .query_pairs_mut()
            .append_pair("export", "download")
            .append_pair("id", &id);
        if let Some((_, key)) = u.query_pairs().find(|(k, _)| k == "resourcekey") {
            if !identifier(&key) {
                return None;
            }
            direct.query_pairs_mut().append_pair("resourcekey", &key);
        }
        return Some(direct);
    }
    let mut bits = parts(u);
    if bits.len() < 5 || bits.iter().any(|v| v.is_empty()) {
        return None;
    }
    let target = match host {
        "github.com" if bits[2] == "blob" && slug(bits[0]) && slug(bits[1]) => {
            bits.remove(2);
            "raw.githubusercontent.com"
        }
        "gitlab.com" => {
            let marker = bits.windows(2).position(|p| p == ["-", "blob"])?;
            if marker < 2 || marker + 3 >= bits.len() {
                return None;
            }
            bits[marker + 1] = "raw";
            host
        }
        "bitbucket.org" if bits[2] == "src" => {
            bits[2] = "raw";
            host
        }
        "huggingface.co" => {
            let idx = bits.iter().position(|v| *v == "blob")?;
            if !(1..=3).contains(&idx) || idx + 2 >= bits.len() {
                return None;
            }
            bits[idx] = "resolve";
            host
        }
        _ => return None,
    };
    // Keep the encoded file path and discard tracking and authentication parameters.
    http::parse(&format!("https://{target}/{}", bits.join("/"))).ok()
}

struct Release {
    api: String,
    repo: String,
}
fn release(u: &Url) -> Option<Release> {
    if !public(u) || u.host_str() != Some("github.com") {
        return None;
    }
    let path = parts(u);
    let [owner, repo, "releases", rest @ ..] = path.as_slice() else {
        return None;
    };
    if !slug(owner) || !slug(repo) {
        return None;
    }
    let endpoint = match rest {
        ["latest"] | ["latest", ""] => "latest".to_owned(),
        ["tag", tag] if slug(tag) => format!("tags/{tag}"),
        _ => return None,
    };
    Some(Release {
        api: format!("https://api.github.com/repos/{owner}/{repo}/releases/{endpoint}"),
        repo: format!("{owner}/{repo}"),
    })
}
fn assets(r: &Release, doc: &Value) -> Res<Vec<Seed>> {
    let tag = doc["tag_name"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 200)
        .ok_or("Missing release tag.")?;
    let files = doc["assets"].as_array().ok_or("Missing release assets.")?;
    if files.len() > 5000 {
        return Err("Release contains over 5,000 files.".into());
    }
    let package = http::clean(&format!(
        "{} - {}",
        r.repo.replace('/', " · "),
        tag.replace('/', "-")
    ));
    let mut seen = HashSet::new();
    let mut seeds = vec![];
    for file in files {
        if file["state"] != "uploaded" {
            continue;
        }
        let Some(name) = file["name"]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains(['\\', '/']))
        else {
            continue;
        };
        let Some(u) = file["browser_download_url"]
            .as_str()
            .and_then(|v| http::parse(v).ok())
        else {
            continue;
        };
        if !public(&u) || u.host_str() != Some("github.com") || u.query().is_some() {
            continue;
        }
        let seg = parts(&u);
        let [owner, repo, "releases", "download", version, leaf] = seg.as_slice() else {
            continue;
        };
        if version.is_empty()
            || percent_encoding::percent_decode_str(version).decode_utf8_lossy() != tag
            || leaf.is_empty()
            || !format!("{owner}/{repo}").eq_ignore_ascii_case(&r.repo)
            || http::guess(&u) != http::clean(name)
            || !seen.insert(u.clone())
        {
            continue;
        }
        let mut item = Seed::new(u.as_str(), &http::clean(name), &package);
        if let Some(raw) = file["digest"]
            .as_str()
            .and_then(|v| v.strip_prefix("sha256:"))
        {
            item.checksum = crate::repositories::sha256(raw)?;
        }
        seeds.push(item);
    }
    if seeds.is_empty() {
        Err("This release has no supported public attachments.".into())
    } else {
        Ok(seeds)
    }
}
fn collect(r: Release) -> Res<Plan> {
    let response = http::get(&r.api, None, None)?;
    if response.url.as_str() != r.api {
        return Err("Repository moved. Use its current public release link.".into());
    }
    if response.code == 403 || response.code == 429 {
        return Err("GitHub declined the listing. Check access or try again later.".into());
    }
    let doc = providers::data(response)?;
    assets(&r, &doc).map(Plan::Many)
}
pub(crate) fn is_release(u: &Url) -> bool {
    release(u).is_some()
}
pub(crate) fn recognised(u: &Url) -> bool {
    share(u).is_some() || release(u).is_some()
}
pub(crate) fn resolve(j: &Job, u: &Url) -> Option<Res<Plan>> {
    if let Some(r) = release(u) {
        return Some(collect(r));
    }
    let direct = share(u)?;
    Some(hosts::only(j, direct.as_str(), ""))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_routes_and_escaped_paths() {
        for (before, after) in [
            (
                "github.com/org/repo/blob/main/f%20x.zip?foo=1",
                "raw.githubusercontent.com/org/repo/main/f%20x.zip",
            ),
            (
                "gitlab.com/org/sub/repo/-/blob/main/f/bin.zip",
                "gitlab.com/org/sub/repo/-/raw/main/f/bin.zip",
            ),
            (
                "bitbucket.org/o/r/src/main/a.txt",
                "bitbucket.org/o/r/raw/main/a.txt",
            ),
            (
                "huggingface.co/datasets/org/id/blob/main/test.csv",
                "huggingface.co/datasets/org/id/resolve/main/test.csv",
            ),
            (
                "huggingface.co/org/id/blob/main/x.bin?download=true",
                "huggingface.co/org/id/resolve/main/x.bin",
            ),
            (
                "drive.google.com/open?id=A_0&usp=sharing",
                "drive.google.com/uc?export=download&id=A_0",
            ),
            (
                "drive.google.com/file/d/A_0/view?resourcekey=0-abc&usp=sharing",
                "drive.google.com/uc?export=download&id=A_0&resourcekey=0-abc",
            ),
        ] {
            let src = http::parse(&format!("https://{before}")).unwrap();
            assert_eq!(share(&src).unwrap().as_str(), format!("https://{after}"));
        }
    }
    #[test]
    fn unrelated_and_folder_links_stay_out() {
        for s in [
            "https://drive.google.com/drive/folders/some-id",
            "https://drive.google.com/open?id=bad%2Ffake",
            "https://github.com.example.org/a/b/blob/main/f.zip",
            "https://github.com/a/b/tree/main",
            "https://github.com:9000/a/b/blob/main/f.zip",
            "http://github.com/a/b/blob/main/f.zip",
            "https://github.com/a/b/releases/download/v1/file.zip",
            "https://gitlab.com/a/b/-/blob/main/",
            "https://github.com/a/b/releases/tag/v1/more",
            "https://huggingface.co/a/b/tree/main/x",
        ] {
            let u = http::parse(s).unwrap();
            assert!(share(&u).is_none() && release(&u).is_none(), "{s}");
        }
    }
    #[test]
    fn collect_only_the_release_assets() {
        let r = release(&http::parse("https://github.com/a/b/releases/latest").unwrap()).unwrap();
        assert_eq!(r.api, "https://api.github.com/repos/a/b/releases/latest");
        let tagged =
            release(&http::parse("https://github.com/a/b/releases/tag/v1.0").unwrap()).unwrap();
        assert_eq!(
            tagged.api,
            "https://api.github.com/repos/a/b/releases/tags/v1.0"
        );
        let mut doc = serde_json::json!({"tag_name":"v1.0","assets":[]});
        assert!(assets(&r, &doc).is_err());
        for link in [
            "https://github.com/a/b/releases/download/v1.0/f.zip",
            "https://github.com/a/b/releases/download/v1.0/f.zip",
            "https://github.com/a/c/releases/download/v1.0/f.zip",
            "https://github.com/a/b/releases/download/v1.0/other.exe",
            "https://github.com/a/b/releases/download/v1.0/f.zip?key=test",
            "https://example.com/a/b/releases/download/v1.0/f.zip",
        ] {
            doc["assets"].as_array_mut().unwrap().push(
                serde_json::json!({"name":"f.zip","state":"uploaded","browser_download_url":link}),
            );
        }
        let seeds = assets(&r, &doc).unwrap();
        assert_eq!(seeds.len(), 1);
        assert_eq!(seeds[0].name, "f.zip");
        doc["assets"][0]["digest"] = format!("sha256:{}", "ab".repeat(32)).into();
        assert_eq!(assets(&r, &doc).unwrap()[0].checksum, "ab".repeat(32));
        doc["assets"][0]["digest"] = "sha256:bad".into();
        assert!(assets(&r, &doc).is_err());
    }
}
