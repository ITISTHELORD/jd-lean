//! Public repository folder pages. One level per explicit Expand. Rebuild
//! browse addresses from a verified path, never persist expiring API media URLs.
use crate::{
    hosts::{Plan, Seed},
    library::Res,
    plugins,
    transfer::Progress,
    transport as http,
};
use serde_json::Value;
use std::collections::BTreeSet;
use url::Url;
const PARTIAL: &str =
    "The repository returned an incomplete or unexpected directory. The folder link was kept.";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Site {
    Hub,
    Lab,
    Face,
}
use Site::*;
#[derive(Debug)]
pub(crate) struct Tree {
    site: Site,
    owner: Vec<String>,
    revision: String,
    path: Vec<String>,
}
fn slug(v: &str) -> bool {
    (1..=160).contains(&v.len())
        && !matches!(v, "." | "..")
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}
fn segment(v: &str) -> bool {
    plugins::clean_part(v) && !v.contains(['%', '?', '#', ':']) && v.trim() == v
}
pub(crate) fn tree(u: &Url) -> Option<Tree> {
    if !plugins::safe(u) {
        return None;
    }
    let site = match u.host_str()? {
        "github.com" => Hub,
        "gitlab.com" => Lab,
        "huggingface.co" => Face,
        _ => return None,
    };
    let names = u
        .path()
        .trim_matches('/')
        .split('/')
        .map(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .ok()
                .map(|s| s.into_owned())
        })
        .collect::<Option<Vec<_>>>()?;
    let marker = match site {
        Hub if names.get(2).is_some_and(|s| s == "tree") => 2,
        Lab => names.windows(2).position(|v| v == ["-", "tree"])?,
        Face => names.iter().position(|v| v == "tree")?,
        _ => return None,
    };
    let i = marker + if site == Lab { 2 } else { 1 };
    let revision = names.get(i)?.clone();
    let owner = names[..marker].to_vec();
    let path = names[i + 1..].to_vec();
    if site == Face {
        if !matches!(owner.len(), 1..=3)
            || (owner.len() == 3 && !matches!(owner[0].as_str(), "spaces" | "datasets"))
        {
            return None;
        }
    } else if !(2..=12).contains(&owner.len()) {
        return None;
    }
    if !owner.iter().all(|s| slug(s))
        || !slug(&revision)
        || !path.iter().all(|s| segment(s))
        || path.len() > 64
    {
        return None;
    }
    Some(Tree {
        site,
        owner,
        revision,
        path,
    })
}
impl Tree {
    pub(crate) fn service(&self) -> &'static str {
        match self.site {
            Hub => "GitHub",
            Lab => "GitLab",
            Face => "Hugging Face",
        }
    }
    fn endpoint(&self, page: usize) -> Res<Url> {
        let org = self.owner.join("/");
        match self.site {
            Hub => {
                let mut u = http::parse(&format!("https://api.github.com/repos/{org}/contents"))?;
                u.path_segments_mut()
                    .map_err(|_| PARTIAL)?
                    .extend(&self.path);
                u.query_pairs_mut().append_pair("ref", &self.revision);
                Ok(u)
            }
            Lab => {
                let mut u = http::parse("https://gitlab.com/api/v4/projects")?;
                u.path_segments_mut()
                    .map_err(|_| PARTIAL)?
                    .push(&org)
                    .push("repository")
                    .push("tree");
                u.query_pairs_mut()
                    .append_pair("ref", &self.revision)
                    .append_pair("path", &self.path.join("/"))
                    .append_pair("per_page", "100")
                    .append_pair("page", &page.to_string());
                Ok(u)
            }
            Face => {
                let prefix = if matches!(self.owner[0].as_str(), "spaces" | "datasets") {
                    ""
                } else {
                    "models/"
                };
                let mut u = http::parse(&format!(
                    "https://huggingface.co/api/{prefix}{org}/tree/{}",
                    self.revision
                ))?;
                u.path_segments_mut()
                    .map_err(|_| PARTIAL)?
                    .extend(&self.path);
                Ok(u)
            }
        }
    }
    fn browse(&self, child: &str, folder: bool) -> Res<String> {
        let origin = match self.site {
            Hub => "github.com",
            Lab => "gitlab.com",
            Face => "huggingface.co",
        };
        let separator = if self.site == Lab { "-/" } else { "" };
        let shape = if folder { "tree" } else { "blob" };
        let mut u = http::parse(&format!(
            "https://{origin}/{}/{separator}{shape}/{}",
            self.owner.join("/"),
            self.revision
        ))?;
        u.path_segments_mut()
            .map_err(|_| PARTIAL)?
            .extend(&self.path)
            .push(child);
        if u.as_str().len() > 8192
            || folder && tree(&u).is_none()
            || !folder && !crate::public::recognised(&u)
        {
            return Err(PARTIAL.into());
        }
        Ok(u.into())
    }
    fn list(&self, mut fetch: impl FnMut(Url) -> Res<Value>) -> Res<Vec<Seed>> {
        let prefix = if self.path.is_empty() {
            String::new()
        } else {
            format!("{}/", self.path.join("/"))
        };
        let group = http::clean(&format!(
            "{} · {}",
            self.owner.last().ok_or(PARTIAL)?,
            self.path.last().unwrap_or(&self.revision)
        ));
        let mut seen = BTreeSet::new();
        let mut files = Vec::new();
        for page in 1..=51 {
            let doc = fetch(self.endpoint(page)?)?;
            let items = doc.as_array().ok_or(PARTIAL)?;
            if self.site != Lab && items.len() >= 1000 {
                return Err("This folder may be truncated at the service limit. Expand a smaller subfolder.".into());
            }
            if self.site == Lab && items.len() > 100 {
                return Err(PARTIAL.into());
            }
            for object in items {
                let Some(kind) = object["type"].as_str() else {
                    return Err(PARTIAL.into());
                };
                if matches!(kind, "symlink" | "submodule" | "commit")
                    || matches!(object["mode"].as_str(), Some("120000" | "160000"))
                {
                    continue;
                }
                let folder = match kind {
                    "file" | "blob" => false,
                    "dir" | "tree" | "directory" => true,
                    _ => return Err(PARTIAL.into()),
                };
                let name = object["path"]
                    .as_str()
                    .and_then(|s| s.strip_prefix(&prefix))
                    .filter(|n| segment(n))
                    .ok_or(PARTIAL)?;
                if object["name"].as_str().is_some_and(|s| s != name)
                    || !seen.insert(name.to_string())
                {
                    return Err(PARTIAL.into());
                }
                let href = self.browse(name, folder)?;
                let label = if folder {
                    format!("Folder · {name}")
                } else {
                    http::clean(name)
                };
                let mut seed = Seed::new(&href, &label, &group);
                if self.site == Face && !folder {
                    if let Some(oid) = object["lfs"]["oid"].as_str() {
                        seed.checksum = sha256(oid)?;
                    }
                }
                files.push(seed);
                if files.len() > plugins::MAX_FILES {
                    return Err("Repository folder exceeds 5,000 items.".into());
                }
            }
            if self.site != Lab || items.len() < 100 {
                return if files.is_empty() {
                    Err("No regular files or folders in this directory.".into())
                } else {
                    Ok(files)
                };
            }
        }
        Err(PARTIAL.into())
    }
}
pub(crate) fn sha256(hex: &str) -> Res<String> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Provider supplied a malformed SHA-256. No files imported.".into());
    }
    Ok(hex.to_ascii_lowercase())
}
pub(crate) fn resolve(u: &Url, p: &Progress) -> Option<Res<Plan>> {
    let t = tree(u)?;
    Some(
        t.list(|api| {
            let (_, body) = plugins::body(t.service(), &api, p, |v| *v == api, None)?;
            serde_json::from_str(&body).map_err(|_| PARTIAL.into())
        })
        .map(Plan::Many),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn one_click_one_level() {
        for (src,api,out) in [
            ("github.com/a/b/tree/main/Foo%20bar","https://api.github.com/repos/a/b/contents/Foo%20bar?ref=main","github.com/a/b/blob/main/Foo%20bar/A%20file.pdf"),
            ("gitlab.com/a/b/c/-/tree/main/Foo%20bar","https://gitlab.com/api/v4/projects/a%2Fb%2Fc/repository/tree?ref=main&path=Foo+bar&per_page=100&page=1","gitlab.com/a/b/c/-/blob/main/Foo%20bar/A%20file.pdf"),
            ("huggingface.co/datasets/org/data/tree/main/Foo%20bar","https://huggingface.co/api/datasets/org/data/tree/main/Foo%20bar","huggingface.co/datasets/org/data/blob/main/Foo%20bar/A%20file.pdf"),
            ("huggingface.co/org/model/tree/main/Foo%20bar","https://huggingface.co/api/models/org/model/tree/main/Foo%20bar","huggingface.co/org/model/blob/main/Foo%20bar/A%20file.pdf"),
        ]{
            let base=http::parse(&format!("https://{src}")).unwrap();let t=tree(&base).unwrap();
            let files=t.list(|u|{assert_eq!(u.as_str(),api);Ok(json!([
                {"type":"dir","path":"Foo bar/sub","url":"https://unrelated.invalid/"},
                {"type":"file","name":"A file.pdf","path":"Foo bar/A file.pdf","download_url":"https://invalid.invalid/one-use","lfs":{"oid":"af".repeat(32)}},
                {"type":"symlink","path":"elsewhere"}
            ]))}).unwrap();
            assert_eq!(files.len(),2);assert!(tree(&http::parse(&files[0].url).unwrap()).is_some());
            assert_eq!(files[1].url,format!("https://{out}"));assert_eq!(files[1].checksum.len(),if t.site==Face{64}else{0});
            for bad in ["Other/a.zip","Foo bar/../../x","Foo bar/%2Fpath","Foo bar/dir/file"]{
                assert!(t.list(|_|Ok(json!([{"type":"file","path":bad}]))).is_err());
            }
        }
        for u in [
            "https://github.com.evil.example/a/b/tree/main",
            "https://github.com/a/b/blob/main",
            "https://gitlab.com/one/-/tree/main",
            "https://github.com/a/b/tree/ref/f%2Ff",
        ] {
            assert!(tree(&http::parse(u).unwrap()).is_none());
        }
    }
    #[test]
    fn pagination_cannot_silently_repeat() {
        let t = tree(&http::parse("https://gitlab.com/a/b/-/tree/release").unwrap()).unwrap();
        let doc=Value::Array((0..100).map(|id|json!({"type":"blob","name":format!("item{id}"),"path":format!("item{id}")})).collect());
        assert!(t.list(|_| Ok(doc.clone())).is_err());
        let files = t
            .list(|api| {
                if api.query().unwrap().ends_with("page=2") {
                    Ok(json!([{"type":"tree","path":"final"}]))
                } else {
                    Ok(doc.clone())
                }
            })
            .unwrap();
        assert_eq!(files.len(), 101);
        assert!(files[100].url.ends_with("/tree/release/final"));
    }
}
