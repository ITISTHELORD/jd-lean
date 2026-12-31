use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};
pub type Res<T> = Result<T, String>;
/// Only pre-existing protected snapshots can use this larger selection limit.
pub const SAVED_BATCH: usize = 25_000;
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Group {
    name: Option<String>,
    download_folder: Option<String>,
}
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Link {
    name: Option<String>,
    host: Option<String>,
    size: Option<i64>,
    current: Option<i64>,
    created: Option<i64>,
    enabled: Option<bool>,
    final_link_state: Option<String>,
    availablestatus: Option<String>,
}
#[derive(Deserialize)]
struct Saved {
    #[serde(rename = "downloadLink")]
    inner: Link,
    enabled: Option<bool>,
    name: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub enum Kind {
    Done,
    Waiting,
    Partial,
    Issue,
    Disabled,
    Grab,
}
#[derive(serde::Serialize, Deserialize)]
pub struct Package {
    pub title: String,
    pub folder: String,
    pub files: usize,
}
#[derive(serde::Serialize, Deserialize)]
pub struct Entry {
    pub slot: usize,
    pub category: i32,
    pub name: String,
    pub host: String,
    pub pkg: usize,
    pub kind: Kind,
    pub label: String,
    pub size: i64,
    pub done: i64,
    pub created: i64,
    #[serde(skip)]
    search: String,
}
#[derive(Default, serde::Serialize, Deserialize)]
pub struct Library {
    #[serde(skip)]
    pub local: bool,
    #[serde(skip)]
    pub routes: Vec<crate::support::Route>,
    pub entries: Vec<Entry>,
    pub groups: Vec<Package>,
    pub counts: [usize; 5],
    pub fallback: bool,
    pub modified: Option<SystemTime>,
    pub version: u64,
}
fn err<T>(_: T) -> String {
    "Snapshot incomplete or invalid".into()
}
fn safe(s: Option<String>) -> String {
    let mut s = s.unwrap_or_default();
    if s.contains("://") || s.to_ascii_lowercase().starts_with("magnet:") {
        return "(address hidden)".into();
    }
    if s.chars()
        .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        s.retain(|c| {
            !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        });
    }
    s
}
fn status(
    state: &str,
    enabled: bool,
    grab: bool,
    current: i64,
    offline: bool,
) -> (Kind, &'static str) {
    use Kind::*;
    if state == "FINISHED" || state.starts_with("FINISHED_") {
        return (
            Done,
            if state == "FINISHED_MIRROR" {
                "Mirror"
            } else {
                "Finished"
            },
        );
    }
    if !enabled {
        return (Disabled, "Disabled");
    }
    match state {
        "OFFLINE" => (Issue, "Offline"),
        "FAILED_EXISTS" => (Issue, "File exists"),
        "FAILED_FATAL" => (Issue, "Failed"),
        "FAILED_MD5" | "FAILED_SHA1" | "FAILED_CRC32" | "FAILED_SHA256" => (Issue, "Hash error"),
        "" if offline => (Issue, "Offline"),
        "" if grab => (Grab, "Collected"),
        "" if current > 0 => (Partial, "Partial"),
        "" => (Waiting, "Pending"),
        _ => (Issue, "Review"),
    }
}
fn number(s: &str) -> Res<u64> {
    if s.len() > 20 || s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err(()));
    }
    s.parse().map_err(err)
}
fn parse(path: &Path, grab: bool, version: u64) -> Res<Library> {
    let f = File::open(path).map_err(err)?;
    let info = f.metadata().map_err(err)?;
    if info.len() > 320 * 1024 * 1024 || info.len() < 22 {
        return Err(err(()));
    }
    let mut zip = zip::ZipArchive::new(BufReader::with_capacity(128 * 1024, f)).map_err(err)?;
    if zip.len() > 500_000 {
        return Err(err(()));
    }
    let mut lib = Library {
        version,
        modified: info.modified().ok(),
        ..Default::default()
    };
    lib.entries.reserve(zip.len());
    let mut ids = HashMap::<u64, usize>::new();
    let mut buf = Vec::new();
    let mut length = 0u64;
    let mut extra = false;
    // Classify numeric entries only. Never extract ZIP paths or parse URLs, credentials or plugin properties.
    for i in 0..zip.len() {
        let mut z = zip.by_index(i).map_err(err)?;
        let key = z.name().map_err(err)?.into_owned();
        if z.size() > 8 * 1024 * 1024 || z.is_dir() {
            return Err(err(()));
        }
        length = length.saturating_add(z.size());
        if length > 512 * 1024 * 1024 {
            return Err(err(()));
        }
        let len = z.size();
        buf.clear();
        z.by_ref()
            .take(len + 1)
            .read_to_end(&mut buf)
            .map_err(err)?;
        if buf.len() as u64 != len {
            return Err(err(()));
        }
        if key == "extraInfo" {
            extra = true;
            continue;
        }
        if let Some((pk, idx)) = key.split_once('_') {
            let pid = number(pk)?;
            number(idx)?;
            let pkg = *ids.get(&pid).ok_or_else(|| err(()))?;
            let mut l: Link = if grab {
                let rec: Saved = serde_json::from_slice(&buf).map_err(err)?;
                let mut l = rec.inner;
                if rec.enabled == Some(false) {
                    l.enabled = Some(false)
                }
                if rec.name.as_deref().is_some_and(|s| !s.is_empty()) {
                    l.name = rec.name;
                }
                l
            } else {
                serde_json::from_slice(&buf).map_err(err)?
            };
            let size = l.size.unwrap_or(-1);
            let done = l.current.unwrap_or_default().max(0);
            let (kind, label) = status(
                l.final_link_state.as_deref().unwrap_or_default(),
                l.enabled.unwrap_or(true),
                grab,
                done,
                l.availablestatus.as_deref() == Some("FALSE"),
            );
            let mut name = safe(l.name.take());
            if name.trim().is_empty() {
                name = "Untitled file".into()
            }
            let host = safe(l.host);
            let g = &mut lib.groups[pkg];
            g.files += 1;
            let search = format!("{} {} {}", name, host, g.title).to_lowercase();
            lib.entries.push(Entry {
                slot: i,
                category: crate::types::category(&name),
                name,
                host,
                pkg,
                kind,
                label: label.into(),
                size,
                done,
                created: l.created.unwrap_or_default(),
                search,
            });
        } else {
            let pid = number(&key)?;
            let g: Group = serde_json::from_slice(&buf).map_err(err)?;
            if ids.insert(pid, lib.groups.len()).is_some() {
                return Err(err(()));
            }
            let mut title = safe(g.name);
            if title.trim().is_empty() {
                title = "Unnamed package".into()
            }
            lib.groups.push(Package {
                title,
                folder: safe(g.download_folder),
                files: 0,
            });
        }
    }
    if !extra {
        return Err(err(()));
    }
    for e in &lib.entries {
        lib.counts[0] += 1;
        lib.counts[e.bucket()] += 1
    }
    let end = fs::metadata(path).map_err(err)?;
    if end.len() != info.len() || end.modified().ok() != lib.modified {
        return Err(err(()));
    }
    Ok(lib)
}
impl Entry {
    pub fn bucket(&self) -> usize {
        match self.kind {
            Kind::Done | Kind::Grab => 1,
            Kind::Partial | Kind::Waiting => 2,
            Kind::Issue => 3,
            Kind::Disabled => 4,
        }
    }
}
pub fn candidates(cfg: &Path, grab: bool) -> Res<Vec<(u64, PathBuf)>> {
    let prefix = if grab {
        "linkcollector"
    } else {
        "downloadList"
    };
    let mut paths = Vec::new();
    for file in fs::read_dir(cfg)
        .map_err(|_| "JDownloader configuration unavailable".to_string())?
        .flatten()
    {
        if !file.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = file.file_name();
        let Some(n) = name
            .to_str()
            .and_then(|s| s.strip_prefix(prefix))
            .and_then(|s| s.strip_suffix(".zip"))
        else {
            continue;
        };
        if let Ok(v) = number(n) {
            paths.push((v, file.path()))
        }
    }
    paths.sort_unstable_by_key(|p| std::cmp::Reverse(p.0));
    Ok(paths)
}
pub fn load(cfg: &Path, grab: bool) -> Res<Library> {
    let paths = candidates(cfg, grab)?;
    for (i, (v, p)) in paths.into_iter().take(6).enumerate() {
        if let Ok(mut l) = parse(&p, grab, v) {
            l.fallback = i != 0;
            return Ok(l);
        }
    }
    Err(format!(
        "No readable {} snapshot",
        if grab { "LinkGrabber" } else { "Downloads" }
    ))
}
impl Library {
    pub fn filter(&self, query: &str, bucket: i32, group: Option<usize>, sort: i32) -> Vec<usize> {
        let q = query.to_lowercase();
        let tokens: Vec<_> = q.split_whitespace().collect();
        let mut v: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(index, r)| {
                (bucket == 0 || r.bucket() as i32 == bucket)
                    && group.is_none_or(|id| r.pkg == id)
                    && tokens.iter().all(|s| {
                        if s.starts_with("plugin:") || s.starts_with("service:") {
                            self.routes
                                .get(*index)
                                .is_some_and(|route| route.matches(s))
                        } else {
                            crate::types::matches(s, &r.name, &r.host, &r.search)
                        }
                    })
            })
            .map(|(i, _)| i)
            .collect();
        let d = &self.entries;
        match sort {
            1 => v.sort_by_cached_key(|&i| d[i].name.to_lowercase()),
            2 => v.sort_by_key(|&i| std::cmp::Reverse(d[i].size)),
            3 | 4 | 11 => (),
            5 => v.sort_by_cached_key(|&i| std::cmp::Reverse(d[i].name.to_lowercase())),
            6 => v.sort_by_key(|&i| (d[i].size <= 0, d[i].size)),
            7 => v.sort_by_key(|&i| d[i].created),
            8 => v.sort_by_cached_key(|&i| d[i].host.to_lowercase()),
            9 => v.sort_by_key(|&i| d[i].bucket()),
            10 => v.sort_by_cached_key(|&i| {
                (
                    d[i].category,
                    crate::types::ext(&d[i].name).to_ascii_lowercase(),
                )
            }),
            _ => v.sort_unstable_by(|a, b| d[*b].created.cmp(&d[*a].created).then(a.cmp(b))),
        }
        v
    }
}
pub fn size(n: i64) -> String {
    if n < 0 {
        return "Unknown".into();
    }
    let mut d = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if d < 1024.0 || unit == "PiB" {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{d:.1} {unit}")
            };
        }
        d /= 1024.0;
    }
    unreachable!()
}
pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut val = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            val.push(',')
        }
        val.push(c)
    }
    val
}
pub fn demo() -> Library {
    let mut l = Library {
        modified: Some(SystemTime::now()),
        ..Default::default()
    };
    for (i, (name, title, host, sz, k, txt)) in [
        (
            "Coastline • 4K footage.zip",
            "Coastline project",
            "media.example",
            2780,
            Kind::Done,
            "Finished",
        ),
        (
            "City ambience — stereo.wav",
            "Soundscapes",
            "studio.example",
            145,
            Kind::Waiting,
            "Pending",
        ),
        (
            "Typeface collection.otf",
            "Design tools",
            "type.example",
            5,
            Kind::Done,
            "Finished",
        ),
        (
            "Forest walk • sample.mp4",
            "Field recordings",
            "media.example",
            2180,
            Kind::Partial,
            "Partial",
        ),
        (
            "Quick start guide.pdf",
            "Reference",
            "docs.example",
            17,
            Kind::Issue,
            "File exists",
        ),
        (
            "Island • colour grade.cube",
            "Coastline project",
            "studio.example",
            8,
            Kind::Done,
            "Finished",
        ),
        (
            "Linux desktop image.iso",
            "Installers",
            "mirror.example",
            5089,
            Kind::Done,
            "Finished",
        ),
        (
            "Mountains • panorama.tiff",
            "Field recordings",
            "photos.example",
            162,
            Kind::Done,
            "Finished",
        ),
        (
            "Rendering tutorial.mp4",
            "Design tools",
            "studio.example",
            901,
            Kind::Done,
            "Finished",
        ),
        (
            "Sound library.zip",
            "Soundscapes",
            "media.example",
            237,
            Kind::Disabled,
            "Disabled",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let pkg = l
            .groups
            .iter()
            .position(|g| g.title == title)
            .unwrap_or_else(|| {
                l.groups.push(Package {
                    title: title.into(),
                    folder: "D:\\Downloads".into(),
                    files: 0,
                });
                l.groups.len() - 1
            });
        l.groups[pkg].files += 1;
        let r = Entry {
            slot: i,
            category: crate::types::category(name),
            name: name.into(),
            host: host.into(),
            pkg,
            kind: k,
            label: txt.into(),
            size: sz * 1048576,
            done: if k == Kind::Done { sz * 1048576 } else { 0 },
            created: 1797480000000 - i as i64 * 12600000,
            search: name.to_lowercase(),
        };
        l.counts[0] += 1;
        l.counts[r.bucket()] += 1;
        l.entries.push(r);
    }
    l
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn archive() {
        let tmp = std::env::temp_dir().join(format!(
            "JDL-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&tmp).unwrap();
        for grab in [true, false] {
            let prefix = if grab {
                "linkcollector"
            } else {
                "downloadList"
            };
            let path = tmp.join(format!("{prefix}9.zip"));
            let partial = tmp.join(format!("{prefix}10.zip"));
            let mut z = zip::ZipWriter::new(File::create(&path).unwrap());
            for (k, v) in [
                ("00", r#"{"name":"Monitor tools"}"#),
                (
                    "00_0",
                    if grab {
                        r#"{"downloadLink":{"name":"Audio.zip","host":"unit.invalid","url":"https://example.org/Audio.zip","size":12}}"#
                    } else {
                        r#"{"name":"Audio.zip","host":"unit.invalid","url":"https://example.org/Audio.zip","size":12,"finalLinkState":"FINISHED_MD5"}"#
                    },
                ),
                ("extraInfo", "{}"),
            ] {
                z.start_file(k, zip::write::SimpleFileOptions::default())
                    .unwrap();
                z.write_all(v.as_bytes()).unwrap();
            }
            z.finish().unwrap();
            fs::write(&partial, b"PK").unwrap();
            let lib = load(&tmp, grab).unwrap();
            assert!(lib.fallback);
            assert_eq!(lib.version, 9);
            let e = &lib.entries[0];
            let (picked, skipped) = chosen(
                &tmp,
                grab,
                9,
                lib.modified,
                vec![(e.slot, e.name.clone(), lib.groups[e.pkg].title.clone())],
            )
            .unwrap();
            assert_eq!(skipped, 0);
            assert_eq!(picked[0].url, "https://example.org/Audio.zip");
            assert_eq!(picked[0].package, "Monitor tools");
            assert!(chosen(&tmp, grab, 9, None, vec![]).is_err());
            assert_eq!(lib.counts, [1, 1, 0, 0, 0]);
            assert_eq!(lib.filter("aUDIo tools .invalid", 1, None, 0), vec![0]);
            assert!(lib.filter("x", 0, None, 1).is_empty());
            assert!(lib.filter("", 3, None, 2).is_empty());
            let save = tmp.join("mine");
            let info = preserve(&tmp, &save, grab).unwrap();
            assert!(info.contains("1 usable"));
            fs::remove_file(path).unwrap();
            let recovered = read_local(&save, grab).unwrap();
            assert_eq!(
                recovered.filter("plugin:direct service:httphttps ext:zip", 0, None, 0),
                vec![0]
            );
            assert!(recovered
                .filter("plugin:review,missing", 0, None, 0)
                .is_empty());
            assert_eq!(
                recovered.filter("aUDIo tools .invalid", 1, None, 0),
                vec![0]
            );
            let (items, lost) = local_selection(
                &save,
                grab,
                9,
                recovered.modified,
                vec![(e.slot, e.name.clone(), "Monitor tools".into())],
            )
            .unwrap();
            assert_eq!(lost, 0);
            assert_eq!(items[0].url, "https://example.org/Audio.zip");
            assert!(local_selection(&save, grab, 10, recovered.modified, vec![]).is_err());
            fs::remove_file(destination(&save, grab)).unwrap();
            fs::remove_dir(&save).unwrap();
            fs::remove_file(partial).unwrap();
        }
        fs::remove_dir(tmp).unwrap();
    }
    #[test]
    fn states() {
        assert_eq!(status("FAILED_MD5", true, false, 900, false).0, Kind::Issue);
        assert_eq!(status("", true, false, 4, false).0, Kind::Partial);
        assert_eq!(status("", true, true, 0, true).0, Kind::Issue);
        assert_eq!(status("", false, true, 0, false).0, Kind::Disabled);
        assert_eq!(safe(Some("https://example.org".into())), "(address hidden)");
        assert_eq!(count(15373), "15,373");
        assert_eq!(size(1024), "1.0 KiB");
    }
}
// Reopen just the chosen records, without loading credentials or plugin properties.
pub fn chosen(
    cfg: &Path,
    grab: bool,
    version: u64,
    stamp: Option<SystemTime>,
    records: Vec<(usize, String, String)>,
) -> Res<(Vec<crate::hosts::Seed>, usize)> {
    selected(cfg, grab, version, stamp, records, None)
}
fn selected(
    cfg: &Path,
    grab: bool,
    version: u64,
    stamp: Option<SystemTime>,
    records: Vec<(usize, String, String)>,
    mut capture: Option<&mut std::collections::BTreeMap<usize, String>>,
) -> Res<(Vec<crate::hosts::Seed>, usize)> {
    #[derive(Deserialize)]
    struct Source {
        url: Option<String>,
    }
    #[derive(Deserialize)]
    struct Wrapped {
        #[serde(rename = "downloadLink")]
        inner: Source,
    }
    let file = cfg.join(format!(
        "{}{version}.zip",
        if grab {
            "linkcollector"
        } else {
            "downloadList"
        }
    ));
    let f = File::open(&file).map_err(|_| "Snapshot retired. Refresh and reselect.")?;
    if stamp.is_none() || f.metadata().map_err(err)?.modified().ok() != stamp {
        return Err("List changed. Refresh first.".into());
    }
    let mut zip = zip::ZipArchive::new(BufReader::new(f)).map_err(err)?;
    let mut links = vec![];
    let mut skipped = 0;
    let mut buf = vec![];
    for (slot, name, group) in records {
        buf.clear();
        let mut z = zip.by_index(slot).map_err(err)?;
        if !z.name().map_err(err)?.contains('_') || z.size() > 8 * 1024 * 1024 {
            return Err(err(()));
        }
        z.by_ref()
            .take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map_err(err)?;
        let raw = if grab {
            serde_json::from_slice::<Wrapped>(&buf).map_err(err)?.inner
        } else {
            serde_json::from_slice(&buf).map_err(err)?
        };
        if let Some(url) = raw.url.as_deref().and_then(crate::hosts::from_saved) {
            if let Some(map) = capture.as_mut() {
                map.insert(slot, url);
                continue;
            }
            links.push(crate::hosts::Seed {
                checksum: String::new(),
                url,
                name,
                package: group,
            });
        } else {
            skipped += 1
        }
    }
    if fs::metadata(file).map_err(err)?.modified().ok() != stamp {
        return Err("List changed. Refresh first.".into());
    }
    Ok((links, skipped))
}
#[derive(serde::Serialize, Deserialize)]
struct Snapshot {
    format: u8,
    grab: bool,
    library: Library,
    links: std::collections::BTreeMap<usize, String>,
}
fn destination(dir: &Path, grab: bool) -> PathBuf {
    dir.join(if grab {
        "collected.dat"
    } else {
        "downloads.dat"
    })
}
pub fn local_dir(cfg: &Path) -> PathBuf {
    cfg.parent()
        .unwrap()
        .with_file_name("JD Lean")
        .join("Library")
}
fn read_checked(path: &Path, grab: bool) -> Res<Snapshot> {
    let s: Snapshot = crate::vault::read(path).map_err(|_| {
        "No readable local copy. Use Keep lists before removing the original program."
    })?;
    if s.format != 1
        || s.grab != grab
        || s.library.counts[0] != s.library.entries.len()
        || s.library
            .entries
            .iter()
            .any(|e| e.pkg >= s.library.groups.len() || !(1..=9).contains(&e.category))
    {
        return Err("Invalid local list.".into());
    }
    Ok(s)
}
pub(crate) fn count_routes(dir: &Path, grab: bool, counts: &mut crate::support::Audit) -> Res<()> {
    let snap = read_checked(&destination(dir, grab), grab)?;
    for item in &snap.library.entries {
        counts.add(grab, &item.host, snap.links.get(&item.slot));
    }
    Ok(())
}
pub fn read_local(dir: &Path, grab: bool) -> Res<Library> {
    let snap = read_checked(&destination(dir, grab), grab)?;
    let mut lib = snap.library;
    lib.routes = lib
        .entries
        .iter()
        .map(|e| crate::support::classify(&e.host, snap.links.get(&e.slot)))
        .collect();
    for e in &mut lib.entries {
        e.search = format!("{} {} {}", e.name, e.host, lib.groups[e.pkg].title).to_lowercase();
    }
    lib.local = true;
    Ok(lib)
}
pub fn local_selection(
    dir: &Path,
    grab: bool,
    version: u64,
    stamp: Option<SystemTime>,
    records: Vec<(usize, String, String)>,
) -> Res<(Vec<crate::hosts::Seed>, usize)> {
    if records.len() > SAVED_BATCH {
        return Err("Select up to 25,000 saved files per copy.".into());
    }
    let snap = read_checked(&destination(dir, grab), grab)?;
    if snap.library.version != version || snap.library.modified != stamp {
        return Err("Local copy changed. Refresh first.".into());
    }
    let mut list = vec![];
    let mut skipped = 0;
    for (slot, name, package) in records {
        if let Some(url) = snap
            .links
            .get(&slot)
            .and_then(|s| crate::hosts::from_saved(s))
        {
            list.push(crate::hosts::Seed {
                url,
                name,
                package,
                checksum: String::new(),
            })
        } else {
            skipped += 1
        }
    }
    Ok((list, skipped))
}
pub fn preserve(cfg: &Path, dir: &Path, grab: bool) -> Res<String> {
    fs::create_dir_all(dir).map_err(|_| "Cannot create the protected library directory.")?;
    let lib = load(cfg, grab)?;
    let records = lib
        .entries
        .iter()
        .map(|e| (e.slot, String::new(), String::new()))
        .collect();
    let mut links = std::collections::BTreeMap::new();
    let (_, skipped) = selected(
        cfg,
        grab,
        lib.version,
        lib.modified,
        records,
        Some(&mut links),
    )?;
    let kind = if grab { "LinkGrabber" } else { "Downloads" };
    if links.len() + skipped != lib.entries.len() || lib.entries.is_empty() {
        return Err(format!("Skipped empty or inconsistent {kind} snapshot."));
    }
    let report = format!(
        "{} {} files, {} packages, {} usable addresses, {} metadata only{}",
        kind,
        lib.entries.len(),
        lib.groups.len(),
        links.len(),
        skipped,
        if lib.fallback {
            " (previous readable list)"
        } else {
            ""
        }
    );
    let snapshot = Snapshot {
        format: 1,
        grab,
        library: lib,
        links,
    };
    let file = destination(dir, grab);
    let next = file.with_extension("checking");
    crate::vault::save(&next, &snapshot)?;
    let check = read_checked(&next, grab)?;
    if serde_json::to_vec(&snapshot).map_err(err)? != serde_json::to_vec(&check).map_err(err)? {
        return Err("Local list verification failed. Original copy preserved.".into());
    }
    if file.exists() {
        let old = read_checked(&file, grab)?;
        if old.library.version != snapshot.library.version
            || old.library.modified != snapshot.library.modified
        {
            crate::vault::save(&file.with_extension("previous"), &old)?;
        }
    }
    fs::rename(&next, &file).map_err(|_| "Could not publish verified list.")?;
    Ok(report)
}
pub fn preserve_both(cfg: &Path) -> Res<String> {
    let dir = local_dir(cfg);
    let _guard = crate::vault::lock(&dir)?;
    let d = preserve(cfg, &dir, false);
    let l = preserve(cfg, &dir, true);
    let ok = d.is_ok() && l.is_ok();
    let msg = format!(
        "{}   ·   {}",
        d.unwrap_or_else(|e| e),
        l.unwrap_or_else(|e| e)
    );
    if ok {
        Ok(msg)
    } else {
        Err(msg)
    }
}
pub fn verify_both(dir: &Path) -> Res<String> {
    let mut summary = vec![];
    for grab in [false, true] {
        let lib = read_local(dir, grab)?;
        let records = lib
            .entries
            .iter()
            .map(|e| (e.slot, e.name.clone(), lib.groups[e.pkg].title.clone()))
            .collect();
        let (items, skip) = local_selection(dir, grab, lib.version, lib.modified, records)?;
        if items.len() + skip != lib.entries.len() {
            return Err("Verification failed".into());
        }
        let mut totals = [0; 4];
        for i in &items {
            let u = url::Url::parse(&i.url).map_err(err)?;
            let h = u.host_str().unwrap_or("");
            if crate::megacloud::is_share(h) {
                totals[0] += 1
            }
            if h == "torbox.app" || h.ends_with(".torbox.app") {
                totals[1] += 1
            }
            if h == "archive.org" || h.ends_with(".archive.org") {
                totals[2] += 1
            }
            if h == "youtube.com" || h.ends_with(".youtube.com") || h == "youtu.be" {
                totals[3] += 1
            }
        }
        summary.push(format!(
            "{} {} rows, {} links, {} metadata only, MEGA/TorBox/Archive/YouTube {:?}",
            if grab { "Collected" } else { "Downloads" },
            lib.entries.len(),
            items.len(),
            skip,
            totals
        ));
    }
    Ok(summary.join("\n"))
}
