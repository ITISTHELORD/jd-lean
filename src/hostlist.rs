//! Manual retrieval of the public, unauthenticated TorBox web-host directory.
//! No links or search queries from the user are included in this request.
use crate::{library::Res, plugins, transfer::Progress, transport};
use serde_json::Value;
use std::collections::BTreeSet;
const SITE: &str = "https://api.torbox.app/v1/api/webdl/hosters";
const ERR: &str = "Could not read the public site list. No links have been sent.";
#[derive(Debug)]
pub(crate) struct Host {
    pub name: String,
    pub domains: String,
    pub online: bool,
    pub kind: String,
    pub terms: String,
}
impl Host {
    pub fn hit(&self, q: &str) -> bool {
        q.is_empty() || self.terms.contains(q)
    }
}
fn domain(s: &str) -> bool {
    let valid = |part: &str| {
        !part.is_empty()
            && part.len() <= 63
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    };
    s.len() <= 253
        && s.split('.').all(valid)
        && s.rsplit_once('.')
            .is_some_and(|(_, t)| t.len() >= 2 && t.bytes().all(|b| b.is_ascii_alphabetic()))
}
fn parse(doc: &Value) -> Res<Vec<Host>> {
    if doc["success"] != true {
        return Err(ERR.into());
    }
    let list = doc["data"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 3000)
        .ok_or(ERR)?;
    let mut hosts = Vec::new();
    for row in list {
        let Some(name) = row["name"].as_str().map(str::trim).filter(|s| {
            !s.is_empty()
                && s.len() <= 100
                && !s.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
        }) else {
            continue;
        };
        let Some(online) = row["status"].as_bool() else {
            continue;
        };
        let Some(domains) = row["domains"].as_array().filter(|v| v.len() <= 500) else {
            continue;
        };
        let kind = if row["type"] == "stream" {
            "Stream"
        } else {
            "File host"
        };
        let domains = domains
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().trim_start_matches("*.").to_ascii_lowercase())
            .filter(|s| domain(s))
            .collect::<BTreeSet<_>>();
        if domains.is_empty() {
            continue;
        }
        let terms = format!(
            "{} {} {} {}",
            name.to_lowercase(),
            kind.to_lowercase(),
            if online { "online" } else { "offline" },
            domains.iter().cloned().collect::<Vec<_>>().join(" ")
        );
        let mut sample = domains
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join("  ·  ");
        if domains.len() > 6 {
            sample.push_str(&format!("  +{}", domains.len() - 6));
        }
        hosts.push(Host {
            name: name.to_string(),
            online,
            domains: sample,
            kind: kind.into(),
            terms,
        });
    }
    if hosts.is_empty() {
        return Err(ERR.into());
    }
    hosts.sort_by_cached_key(|v| (!v.online, v.name.to_lowercase()));
    Ok(hosts)
}
pub(crate) fn fetch() -> Res<Vec<Host>> {
    let u = transport::parse(SITE)?;
    parse(&plugins::json(
        "TorBox",
        &u,
        &Progress::default(),
        |v| v.as_str() == SITE,
        None,
    )?)
}
pub(crate) fn example() -> Vec<Host> {
    parse(&serde_json::json!({"success":true,"data":[
        {"name":"Example Files","type":"hoster","status":true,"domains":["files.example.org","dl.example.org"]},
        {"name":"Test Stream","type":"stream","status":false,"domains":["video.example.net"]}
    ]})).unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_remote_actions_or_site_regexes() {
        let sites = example();
        assert_eq!(sites.len(), 2);
        assert!(sites[0].hit("files.example"));
        assert!(sites[1].hit("offline"));
        assert!(!sites[0].hit("video"));
        assert!(!sites[1].hit("online"));
        assert!(parse(&serde_json::json!({"success":false,"data":[]})).is_err());
        assert!(parse(&serde_json::json!({"success":true,"data":[{"name":"bad","domains":["https://bad.example","<invalid>","127.0.0.1"],"status":true}]})).is_err());
        let x=parse(&serde_json::json!({"success":true,"data":[{"name":"a","domains":["*.Example.ORG","example.org"],"regex":"(a+)+","status":false,"url":"https://not-used.example/"}]})).unwrap();
        assert_eq!(x[0].domains, "example.org");
        assert!(!x[0].online);
    }
}
