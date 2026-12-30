//! JD Lean's own provider profiles. No browser or JDownloader credential discovery.
use crate::{hosts::Seed, library::Res, vault};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use zeroize::Zeroize;

pub const NAMES: [&str; 5] = ["MEGA", "TorBox", "Internet Archive", "YouTube", "GoFile"];
#[derive(Clone, Serialize, Deserialize, Zeroize)]
#[zeroize(drop)]
pub enum Access {
    Mega(String),
    Tor(String),
    Archive(String, String),
    Youtube(String),
    Gofile(String),
}
impl Access {
    pub fn provider(&self) -> usize {
        match self {
            Self::Mega(_) => 0,
            Self::Tor(_) => 1,
            Self::Archive(..) => 2,
            Self::Youtube(_) => 3,
            Self::Gofile(_) => 4,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub access: Access,
}
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Book {
    pub profiles: Vec<Profile>,
    #[serde(default)]
    pub expected: [u16; 5],
}
pub fn path(dir: &Path) -> PathBuf {
    dir.join("accounts-v1.dat")
}
pub fn key(value: &str) -> bool {
    (4..=1024).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~=+/".contains(&c))
}
pub fn validate_alias(alias: &str) -> Res<()> {
    if alias.is_empty()
        || alias.len() > 56
        || alias.chars().any(char::is_control)
        || alias.contains("://")
    {
        return Err("Use a short, non-secret profile label.".into());
    }
    Ok(())
}
pub fn youtube_file(s: &str) -> Res<()> {
    youtube_text(s).map(drop)
}
pub fn youtube_text(s: &str) -> Res<zeroize::Zeroizing<String>> {
    use std::{io::Read, os::windows::fs::MetadataExt};
    let p = Path::new(s);
    if !p.is_absolute()
        || s.starts_with('\\')
        || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt"))
    {
        return Err("Choose a local YouTube-only Netscape .txt file.".into());
    }
    let info = std::fs::symlink_metadata(p)
        .map_err(|_| "YouTube file unavailable. Choose the file again.")?;
    if !info.is_file() || info.file_attributes() & 0x400 != 0 || info.len() > 512 * 1024 {
        return Err("Choose a regular local .txt file up to 512 KiB.".into());
    }
    let mut text = zeroize::Zeroizing::new(String::new());
    std::fs::File::open(p)
        .and_then(|f| f.take(512 * 1024 + 1).read_to_string(&mut text))
        .map_err(|_| "Cannot read the selected .txt file.")?;
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    if !matches!(
        text.lines().next(),
        Some("# Netscape HTTP Cookie File" | "# HTTP Cookie File")
    ) {
        return Err("Expected a Netscape cookies file for YouTube only.".into());
    }
    let mut valid = false;
    for line in text.lines().skip(1) {
        let s = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if s.starts_with('#') || s.trim().is_empty() {
            continue;
        }
        let mut fields = s.split('\t');
        let domain = fields
            .next()
            .unwrap_or("")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if (domain != "youtube.com" && !domain.ends_with(".youtube.com")) || fields.count() != 6 {
            return Err("Choose a dedicated file containing only youtube.com entries.".into());
        }
        valid = true;
    }
    if !valid {
        return Err("No YouTube entries in this file.".into());
    }
    Ok(text)
}
// An import only describes the number of profiles to reconnect. No opaque JD
// settings, encrypted backups or keys are accepted. Match exact service hosts.
#[derive(Deserialize)]
struct Listed {
    hostname: String,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum List {
    Rows(Vec<Listed>),
    Response { data: Vec<Listed> },
}
fn services_from_json(input: &[u8]) -> Res<([u16; 5], usize)> {
    let rows =
        match serde_json::from_slice::<List>(input.strip_prefix(&[239, 187, 191]).unwrap_or(input))
            .map_err(|_| {
                "Choose a JSON list of JDownloader service hostnames. No backups or passwords."
            })? {
            List::Rows(v) | List::Response { data: v } => v,
        };
    if rows.len() > 1000 {
        return Err("Too many rows in this account list.".into());
    }
    let mut counts = [0u16; 5];
    let mut other = 0;
    for row in rows {
        let name = row.hostname.trim().to_ascii_lowercase();
        let id = match name.strip_prefix("www.").unwrap_or(&name) {
            "mega.nz" | "mega.co.nz" => 0,
            "torbox.app" => 1,
            "archive.org" => 2,
            "youtube.com" | "youtu.be" => 3,
            "gofile.io" => 4,
            _ => {
                other += 1;
                continue;
            }
        };
        counts[id] += 1;
    }
    if counts == [0; 5] {
        return Err("No matching services found. The existing setup list was kept.".into());
    }
    Ok((counts, other))
}
pub fn import(dir: &Path, p: &Path) -> Res<String> {
    use std::{io::Read, os::windows::fs::MetadataExt};
    if !p.is_absolute()
        || p.to_string_lossy().starts_with('\\')
        || !p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("json"))
    {
        return Err("Select a local service list in JSON format.".into());
    }
    let m = std::fs::symlink_metadata(p).map_err(|_| "Cannot open the selected list.")?;
    if !m.is_file() || m.file_attributes() & 0x400 != 0 || m.len() > 256 * 1024 {
        return Err("Select a regular JSON file up to 256 KiB.".into());
    }
    let mut b = zeroize::Zeroizing::new(Vec::new());
    std::fs::File::open(p)
        .and_then(|f| f.take(256 * 1024 + 1).read_to_end(&mut b))
        .map_err(|_| "Cannot read the service list.")?;
    let (counts, skipped) = services_from_json(&b)?;
    let mut book = Book::load(dir)?;
    book.expected = counts;
    vault::save(&path(dir), &book)?;
    Ok(format!("{} matched, {} unsupported. The setup counts are saved. Enter sign-ins separately. Existing profiles are unchanged.",counts.iter().sum::<u16>(),skipped))
}
impl Book {
    pub fn load(dir: &Path) -> Res<Self> {
        let p = path(dir);
        if !p.try_exists().map_err(|_| "Account storage unavailable.")? {
            return Ok(Self::default());
        }
        let v: Book =
            vault::read(&p).map_err(|_| "Cannot unlock account storage. Originals kept.")?;
        let mut ids = std::collections::HashSet::new();
        let mut enabled = std::collections::HashSet::new();
        for profile in &v.profiles {
            if profile.id.len() != 32
                || !profile.id.bytes().all(|b| b.is_ascii_hexdigit())
                || !ids.insert(&profile.id)
                || profile.enabled && !enabled.insert(profile.access.provider())
            {
                return Err("Invalid account store. Originals kept.".into());
            }
        }
        Ok(v)
    }
    pub fn active(&self, provider: usize) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.enabled && p.access.provider() == provider)
    }
    pub fn get(&self, provider: usize, id: &str) -> Res<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.id == id && p.access.provider() == provider)
            .ok_or("Select a saved profile.".into())
    }
    pub fn add(&mut self, alias: &str, access: Access) -> Res<String> {
        validate_alias(alias)?;
        let provider = access.provider();
        if self
            .profiles
            .iter()
            .any(|p| p.access.provider() == provider && p.name.eq_ignore_ascii_case(alias))
        {
            return Err("Choose a different label or remove the previous profile.".into());
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| "Cannot generate profile ID.")?;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.profiles.push(Profile {
            id: id.clone(),
            name: alias.into(),
            enabled: false,
            access,
        });
        self.enable(provider, &id, true)?;
        Ok(id)
    }
    pub fn enable(&mut self, provider: usize, id: &str, enabled: bool) -> Res<()> {
        self.get(provider, id)?;
        for p in &mut self.profiles {
            if p.access.provider() == provider && (enabled || p.id == id) {
                p.enabled = enabled && p.id == id;
            }
        }
        Ok(())
    }
    pub fn routes(&self, url: &str) -> Option<Profile> {
        let u = url::Url::parse(url).ok()?;
        self.active(route(&u)?).cloned()
    }
}
pub fn route(u: &url::Url) -> Option<usize> {
    let host = u.host_str()?;
    let at = |domain: &str| {
        host == domain || host.strip_suffix(domain).is_some_and(|v| v.ends_with('.'))
    };
    let kind = if host == "jdlean.invalid" {
        if u.path().starts_with("/mega/") {
            0
        } else if u.path().starts_with("/tor/") {
            1
        } else {
            return None;
        }
    } else if crate::megacloud::is_share(host) {
        0
    } else if matches!(
        host,
        "archive.org" | "www.archive.org" | "s3.us.archive.org"
    ) {
        2
    } else if at("youtube.com")
        || at("youtube-nocookie.com")
        || matches!(host, "youtu.be" | "www.youtu.be")
    {
        3
    } else if at("gofile.io") {
        4
    } else {
        return None;
    };
    Some(kind)
}
pub struct Input {
    pub provider: usize,
    pub id: String,
    pub alias: String,
    pub login: String,
    pub secret: zeroize::Zeroizing<String>,
    pub otp: zeroize::Zeroizing<String>,
}
pub struct Outcome {
    pub message: String,
    pub seeds: Vec<Seed>,
    pub selected: String,
}
pub fn action(dir: &Path, cmd: &str, input: Input) -> Res<Outcome> {
    let mut book = Book::load(dir)?;
    let kind = input.provider;
    let mut selected = input.id;
    let mut seeds = Vec::new();
    let mut save = false;
    let message = match cmd {
        "check" => {
            let profile = book.get(kind, &selected)?;
            if !profile.enabled {
                return Err("Enable the selected profile before checking it.".into());
            }
            return crate::services::verify(&profile.access).map(|message| Outcome {
                message: message.into(),
                seeds,
                selected,
            });
        }
        "public" => {
            return crate::services::probe(kind).map(|message| Outcome {
                message,
                seeds,
                selected,
            })
        }
        "replace-file" if kind == 3 => {
            book.get(kind, &selected)?;
            let file = input.login.trim();
            youtube_file(file)?;
            let replacement = Access::Youtube(file.into());
            crate::services::verify(&replacement)?;
            let profile = book
                .profiles
                .iter_mut()
                .find(|p| p.id == selected)
                .ok_or("Select a YouTube profile.")?;
            profile.access = replacement;
            save = true;
            "YouTube sign-in verified. File replaced for this profile."
        }
        "add" | "checked" => {
            let alias = if input.alias.trim().is_empty() {
                "Personal"
            } else {
                input.alias.trim()
            };
            validate_alias(alias)?;
            if book.profiles.len() >= 40 {
                return Err("Up to 40 saved profiles.".into());
            }
            if book
                .profiles
                .iter()
                .any(|p| p.access.provider() == kind && p.name.eq_ignore_ascii_case(alias))
            {
                return Err("Use a different profile label.".into());
            }
            let user = input.login.trim();
            let value = input.secret.trim();
            let access = match kind {
                0 => Access::Mega(crate::megacloud::login(
                    user,
                    &input.secret,
                    input.otp.trim(),
                )?),
                1 if key(value) => Access::Tor(value.into()),
                2 if key(value) && key(user) && !user.contains(':') => {
                    Access::Archive(user.into(), value.into())
                }
                3 => {
                    youtube_file(user)?;
                    Access::Youtube(user.into())
                }
                4 if key(value) && value.len() <= 512 => Access::Gofile(value.into()),
                _ => return Err("Check the required account fields and key format.".into()),
            };
            if cmd == "checked" && kind != 0 {
                crate::services::verify(&access)?;
            }
            selected = book.add(alias, access)?;
            save = true;
            if kind == 0 {
                "MEGA signed in. Only the new session is stored."
            } else if cmd == "checked" {
                "Sign-in verified. Profile saved and enabled."
            } else if kind == 3 {
                "YouTube file format accepted. Use Check profile to verify sign-in."
            } else {
                "Profile saved and enabled. Use Check profile to verify access."
            }
        }
        "submit" => {
            let p = book.get(kind, &selected)?;
            let Access::Tor(key) = &p.access else {
                return Err("Select a TorBox profile.".into());
            };
            if !p.enabled {
                return Err("Enable this TorBox profile.".into());
            }
            crate::providers::submit_web(key, &input.login)?;
            "Accepted by TorBox. Click Web when the cloud transfer finishes to import it paused."
        }
        "toggle" => {
            let enabled = !book.get(kind, &selected)?.enabled;
            book.enable(kind, &selected, enabled)?;
            save = true;
            if enabled {
                "Profile enabled for new starts."
            } else {
                "Profile disabled. Started jobs keep their existing connection."
            }
        }
        "forget" | "logout" => {
            let p = book.get(kind, &selected)?;
            if cmd == "logout" {
                if let Access::Mega(session) = &p.access {
                    crate::megacloud::logout(session)?
                } else {
                    return Err("No MEGA session.".into());
                }
            }
            book.profiles.retain(|p| p.id != selected);
            selected.clear();
            save = true;
            if cmd == "logout" {
                "MEGA session closed and removed."
            } else {
                "Local profile removed. External keys and files are unchanged."
            }
        }
        "cloud" | "webdl" | "torrents" | "usenet" => {
            let p = book.get(kind, &selected)?;
            if !p.enabled {
                return Err("Enable this profile before importing.".into());
            }
            seeds = match &p.access {
                Access::Mega(s) if cmd == "cloud" => crate::megacloud::drive(&selected, s)?,
                Access::Tor(s) if cmd != "cloud" => crate::providers::torbox(&selected, s, cmd)?,
                _ => return Err("Select the matching cloud account.".into()),
            };
            "Cloud listing read. Matching files are being added paused."
        }
        _ => return Err("Unknown profile action.".into()),
    };
    if save {
        vault::save(&path(dir), &book)
            .map_err(|_| "Cannot save the protected account store. Check disk space.")?;
    }
    Ok(Outcome {
        message: message.into(),
        seeds,
        selected,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jd_list_is_just_a_count() {
        let src=br#"{"data":[{"hostname":"www.MEGA.nz","username":"ignored"},{"hostname":"mega.co.nz"},{"hostname":"torbox.app"},{"hostname":"archive.org"},{"hostname":"youtube.com"},{"hostname":"youtube.com.test"}]}"#;
        assert_eq!(services_from_json(src).unwrap(), ([2, 1, 1, 1, 0], 1));
        assert!(services_from_json(br#"[{"password":"example"}]"#).is_err());
        assert!(services_from_json(br#"[{"hostname":"notyoutube.com"}]"#).is_err());
    }
    #[test]
    fn private_profiles() {
        let dir = std::env::temp_dir().join(format!(
            "jd5-profile-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        let mut b = Book::default();
        let a = b.add("First", Access::Tor("synthetic-key".into())).unwrap();
        let c = b.add("Second", Access::Tor("fake-two".into())).unwrap();
        assert_eq!(b.active(1).unwrap().id, c);
        b.enable(1, &a, true).unwrap();
        assert!(b.routes("https://api.torbox.app.evil.test/").is_none());
        assert_eq!(b.routes("https://jdlean.invalid/tor/x").unwrap().id, a);
        vault::save(&path(&dir), &b).unwrap();
        assert!(
            !String::from_utf8_lossy(&std::fs::read(path(&dir)).unwrap()).contains("synthetic-key")
        );
        assert_eq!(Book::load(&dir).unwrap().active(1).unwrap().id, a);
        let jar = dir.join("fake.txt");
        std::fs::write(
            &jar,
            "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\ttest\tsynthetic\n",
        )
        .unwrap();
        assert!(youtube_file(jar.to_str().unwrap()).is_ok());
        std::fs::write(
            &jar,
            "# Netscape HTTP Cookie File\n.evil.test\tTRUE\t/\tTRUE\t0\ttest\tsynthetic\n",
        )
        .unwrap();
        assert!(youtube_file(jar.to_str().unwrap()).is_err());
        std::fs::remove_file(jar).unwrap();
        std::fs::remove_file(path(&dir)).unwrap();
        std::fs::remove_dir(dir).unwrap()
    }
}

#[test]
fn replacing_a_youtube_file_never_loses_the_saved_one_on_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let first = dir.join("first.txt");
    let other = dir.join("invalid.txt");
    std::fs::write(
        &first,
        "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t0\ttest\tsynthetic\n",
    )
    .unwrap();
    std::fs::write(&other, "bad file").unwrap();
    let input = |id: String, file: &Path| Input {
        provider: 3,
        id,
        alias: "Test only".into(),
        login: file.to_str().unwrap().into(),
        secret: Default::default(),
        otp: Default::default(),
    };
    let selected = action(dir, "add", input(String::new(), &first))
        .unwrap()
        .selected;
    let before = std::fs::read(path(dir)).unwrap();
    assert!(action(dir, "replace-file", input(selected, &other)).is_err());
    assert_eq!(before, std::fs::read(path(dir)).unwrap());
    assert!(
        matches!(&Book::load(dir).unwrap().active(3).unwrap().access,Access::Youtube(v) if Path::new(v)==first)
    );
}
