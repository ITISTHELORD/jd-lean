//! Fixed read-only requests. Never accept a destination from a link, log profile data,
//! import cloud rows, or treat a public response as proof of sign-in.
use crate::{
    accounts::{self, Access},
    library::Res,
    providers,
    transport::{self as http, Auth},
};
use serde_json::Value;
use std::io::Read;
use zeroize::Zeroizing;
const IA: &str = "https://archive.org/services/user.php?op=whoami";
const TOR: &str = "https://api.torbox.app/v1/api/user/me";
const YT: &str = "https://www.youtube.com/";
pub fn probe(kind: usize) -> Res<String> {
    match kind {
        0 => {
            crate::megacloud::public_probe()?;
            Ok("Public MEGA service configuration received. Sign-in untested.".into())
        }
        1 => {
            let v = providers::data(http::get(
                "https://api.torbox.app/v1/api/webdl/hosters",
                None,
                None,
            )?)?;
            let n = v["data"].as_array().map_or(0, Vec::len);
            if v["success"] != true || n == 0 {
                return Err("TorBox did not return a public host list.".into());
            }
            Ok(format!(
                "TorBox returned {n} public host entries. Sign-in untested."
            ))
        }
        2 => {
            let v = providers::data(http::get(
                "https://archive.org/metadata/xfetch",
                None,
                None,
            )?)?;
            let n = providers::archive_items("xfetch", &v)?.len();
            if n == 0 {
                return Err("Archive returned no usable file entries.".into());
            }
            Ok(format!(
                "Archive returned {n} public file entries for xfetch. Sign-in untested."
            ))
        }
        3 => crate::hosts::test_video(),
        _ => Err("No public check for this provider.".into()),
    }
}
fn identity(kind: usize, v: &Value) -> bool {
    v["success"] == true
        && match kind {
            1 => {
                v["data"]["id"].as_u64().is_some()
                    || ["id", "email", "user_id"]
                        .iter()
                        .any(|k| v["data"][k].as_str().is_some_and(|s| !s.trim().is_empty()))
            }
            2 => v["value"]["username"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
            _ => false,
        }
}
// Only the user-selected Netscape file. Match domain, include-subdomains, path,
// expiration and field boundaries for this one fixed HTTPS request.
fn youtube_header(src: &str, now: i64) -> Res<Zeroizing<String>> {
    let mut out = Zeroizing::new(String::new());
    for line in src.lines().skip(1) {
        let s = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if s.starts_with('#') || s.is_empty() {
            continue;
        }
        let v: Vec<_> = s.split('\t').collect();
        if v.len() != 7 {
            return Err("Invalid YouTube file row.".into());
        }
        let domain = v[0].trim_start_matches('.').to_ascii_lowercase();
        if !(domain == "www.youtube.com" || (domain == "youtube.com" && v[1] == "TRUE"))
            || v[2] != "/"
        {
            continue;
        }
        let Ok(exp) = v[4].parse::<i64>() else {
            continue;
        };
        if exp != 0 && exp <= now {
            continue;
        }
        if v[5].is_empty()
            || !v[5]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            || !v[6]
                .bytes()
                .all(|b| (33..127).contains(&b) && !b";,\\".contains(&b))
        {
            continue;
        }
        if !out.is_empty() {
            out.push_str("; ")
        }
        out.push_str(v[5]);
        out.push('=');
        out.push_str(v[6]);
        if out.len() > 16384 {
            return Err("YouTube entries are too large for a sign-in check.".into());
        }
    }
    if out.is_empty() {
        return Err("No current YouTube entries for www.youtube.com. Choose a fresh file.".into());
    }
    Ok(out)
}
fn logged_in(doc: &str) -> bool {
    // Match a top-level boolean in YouTube's configuration, never page text.
    for s in doc.split("ytcfg.set(").skip(1) {
        if let Some(Ok(v)) = serde_json::Deserializer::from_str(s.trim_start())
            .into_iter::<Value>()
            .next()
        {
            if let Some(b) = v["LOGGED_IN"].as_bool() {
                return b;
            }
        }
    }
    false
}
pub fn verify(access: &Access) -> Res<&'static str> {
    match access {
        Access::Mega(s) => {
            crate::megacloud::verify(s)?;
            Ok("MEGA confirmed your active session. No drive listing was imported.")
        }
        Access::Tor(k) => {
            let v = providers::data(http::check_get(TOR, Auth::Tor(k))?)?;
            if !identity(1, &v) {
                return Err("TorBox did not confirm an account. Check the API key.".into());
            }
            Ok("TorBox confirmed the API key. No transfer or cloud import was requested.")
        }
        Access::Archive(k, s) => {
            let v = providers::data(http::check_get(IA, Auth::Identity(k, s))?)?;
            if !identity(2, &v) {
                return Err("Archive did not confirm an account. Check both S3 keys.".into());
            }
            Ok("Internet Archive verified your S3 key pair. Individual items may have access limits.")
        }
        Access::Youtube(path) => {
            let src = accounts::youtube_text(path)?;
            let h = youtube_header(&src, chrono::Utc::now().timestamp())?;
            let r = http::check_get(YT, Auth::YouTube(&h))?;
            if r.code != 200 {
                return Err(format!("YouTube HTTP {}. Sign-in unconfirmed.", r.code));
            }
            let mut doc = Zeroizing::new(String::new());
            r.take(3 * 1024 * 1024)
                .read_to_string(&mut doc)
                .map_err(|_| "Could not read the YouTube page.")?;
            if !logged_in(&doc) {
                return Err(
                    "YouTube did not confirm sign-in. Check expiration or consent in your browser."
                        .into(),
                );
            }
            Ok("YouTube reported a signed-in session. No video played and the selected file was unchanged.")
        }
        Access::Gofile(_) => Err("GoFile checks the token on the first folder request.".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_guest_success() {
        assert!(!identity(
            1,
            &serde_json::json!({"success":true,"data":[{"id":7}]})
        ));
        assert!(!identity(
            2,
            &serde_json::json!({"success":false,"value":{"username":"fake"}})
        ));
        assert!(identity(
            1,
            &serde_json::json!({"success":true,"data":{"id":12}})
        ));
        assert!(identity(
            2,
            &serde_json::json!({"success":true,"value":{"username":"synthetic"}})
        ));
        assert!(!logged_in(r#"{"LOGGED_IN":true}"#));
        assert!(!logged_in(r#"ytcfg.set({"LOGGED_IN":false});"#));
        assert!(logged_in(
            r#"<script>ytcfg.set({"LOGGED_IN":true});</script>"#
        ));
    }
    #[test]
    fn only_current_scoped_entries() {
        let src="# dummy\n.youtube.com\tTRUE\t/\tTRUE\t0\tExample\tok\n.youtube.com\tTRUE\t/\tTRUE\t50\tOld\told\nwww.youtube.com\tFALSE\t/sub\tTRUE\t0\tSub\tother\n.youtube.com\tTRUE\t/\tTRUE\t0\tBad\tx;malicious\n.youtube.com\tFALSE\t/\tTRUE\t0\tNo\tno\n.other.test\tTRUE\t/\tTRUE\t0\tForeign\tno\n";
        assert_eq!(&*youtube_header(src, 100).unwrap(), "Example=ok");
    }
}
