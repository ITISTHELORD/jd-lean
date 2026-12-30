pub fn ext(n: &str) -> &str {
    n.rsplit_once('.').map_or("", |(_, x)| x.trim())
}
pub fn category(n: &str) -> i32 {
    let x = ext(n);
    if x.len() > 14 {
        return 9;
    }
    let s = x.to_ascii_lowercase();
    match s.as_str() {
        "zip" | "rar" | "7z" | "gz" | "tgz" | "xz" | "lz" | "lz4" | "zst" | "bz" | "bz2"
        | "bzip2" | "tbz2" | "tar" | "jar" | "cab" | "arj" | "cbr" | "cbz" | "tgz2" => 1,
        "mp4" | "webm" | "mkv" | "avi" | "mpeg" | "mov" | "m4v" | "mpg" | "flv" | "m2ts" | "ts"
        | "wmv" | "3gp" | "vob" | "ogv" | "m3u8" | "asf" | "hevc" => 2,
        "mp3" | "aac" | "m4a" | "flac" | "wav" | "aif" | "aiff" | "ogg" | "opus" | "alac"
        | "wma" | "mid" | "ac3" | "mka" | "m4b" => 3,
        "jpg" | "jpeg" | "jxl" | "gif" | "png" | "tga" | "tif" | "tiff" | "bmp" | "avif"
        | "ico" | "svg" | "webp" | "heic" | "raw" | "psd" | "cr2" | "dng" => 4,
        "pdf" | "doc" | "docx" | "odt" | "txt" | "rtf" | "md" | "mobi" | "epub" | "azw3"
        | "xls" | "xlsx" | "csv" | "ppt" | "pptx" | "nfo" | "log" | "html" | "json" | "xml"
        | "ods" => 5,
        "exe" | "msi" | "msix" | "msixbundle" | "appx" | "apk" | "apks" | "xapk" | "aab"
        | "xpi" | "crx" | "dmg" | "bat" | "cmd" | "ps1" | "sh" | "deb" | "rpm" | "appimage"
        | "dll" => 6,
        "iso" | "img" | "cso" | "xiso" | "bin" | "cue" | "mdf" | "nrg" | "chd" | "wim" | "vhd"
        | "vhdx" | "vmdk" | "rom" | "rvz" | "gcz" | "wbfs" | "nsp" | "xci" | "god" | "xex" => 7,
        "srt" | "vtt" | "sub" | "ssa" | "ass" | "idx" | "smi" | "sup" => 8,
        _ if (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
            || (s.len() == 3
                && s.starts_with(['r', 'z'])
                && s[1..].bytes().all(|b| b.is_ascii_digit())) =>
        {
            1
        }
        _ => 9,
    }
}
pub fn matches(token: &str, name: &str, host: &str, text: &str) -> bool {
    if let Some(exts) = token.strip_prefix("ext:") {
        return exts
            .split([',', '|'])
            .any(|e| ext(name).eq_ignore_ascii_case(e.trim_start_matches('.')));
    }
    if let Some(site) = token.strip_prefix("host:") {
        return host.eq_ignore_ascii_case(site) || host.to_ascii_lowercase().contains(site);
    }
    if let Some(deny) = token.strip_prefix('-') {
        return deny.is_empty() || !text.contains(deny);
    }
    text.contains(token)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_classes() {
        for (n, i) in [
            ("a.part02.RAR", 1),
            ("archive.7Z.001", 1),
            ("a.r05", 1),
            ("clip.mkv", 2),
            ("B.flac", 3),
            ("Test.webp", 4),
            ("Read.PDF", 5),
            ("start.msi", 6),
            ("test.ISO", 7),
            ("a.srt", 8),
            ("noextension", 9),
        ] {
            assert_eq!(category(n), i, "{n}")
        }
    }
    #[test]
    fn queries() {
        assert!(matches("ext:jpg,png", "file.PNG", "x", ""));
        assert!(matches("host:example", "n", "cdn.example.org", ""));
        assert!(!matches("-skip", "a", "b", "a skip b"));
    }
}
pub const LABELS: [&str; 10] = [
    "All file types",
    "Archives",
    "Video",
    "Audio",
    "Images",
    "Documents",
    "Programs",
    "Disk images",
    "Subtitles",
    "Other",
];
pub fn included(mask: i32, kind: i32) -> bool {
    mask == 0 || (1..=9).contains(&kind) && mask & (1 << (kind - 1)) != 0
}
pub fn toggle(mask: i32, kind: i32) -> i32 {
    if !(1..=9).contains(&kind) {
        return 0;
    }
    let next = mask ^ (1 << (kind - 1));
    if next == 511 {
        0
    } else {
        next
    }
}
use crate::{Desk, TypeChoice};
use slint::Model;
use std::collections::{BTreeMap, BTreeSet};
pub struct Filters {
    mask: i32,
    extensions: BTreeSet<String>,
    hosts: BTreeSet<String>,
    page: i32,
    counts: [usize; 10],
    options: BTreeMap<String, usize>,
}
fn extension(name: &str) -> String {
    let s = ext(name);
    if s.is_empty()
        || s.len() > 16
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        "(no standard extension)".into()
    } else {
        format!(".{}", s.to_ascii_lowercase())
    }
}
fn host_key(host: &str) -> String {
    let host = host.trim();
    if host.is_empty() || host.chars().any(char::is_control) {
        "(unknown host)".into()
    } else {
        host.to_lowercase()
    }
}
fn keys(s: &str) -> BTreeSet<String> {
    s.lines().map(str::to_owned).collect()
}
pub fn reset(w: &Desk) {
    w.set_type_filter(0);
    w.set_ext_filter("".into());
    w.set_host_filter("".into());
    w.set_section(0);
}
pub fn change(w: &Desk, i: i32) {
    let section = w.get_section();
    if i < 0 {
        reset(w);
        return;
    }
    if section == 0 {
        if i == 0 {
            w.set_ext_filter("".into());
        }
        w.set_type_filter(toggle(w.get_type_filter(), i));
        return;
    }
    let mut group = if section == 1 {
        keys(&w.get_ext_filter())
    } else {
        keys(&w.get_host_filter())
    };
    if i == 0 {
        group.clear()
    } else if let Some(item) = w.get_choices().row_data(i as usize) {
        let s = item.label.to_string();
        if !group.remove(&s) {
            group.insert(s);
        }
    }
    let v = group.into_iter().collect::<Vec<_>>().join("\n");
    if section == 1 {
        w.set_ext_filter(v.into())
    } else {
        w.set_host_filter(v.into())
    }
}
impl Filters {
    pub fn new(w: &Desk) -> Self {
        Self {
            mask: w.get_type_filter(),
            extensions: keys(&w.get_ext_filter()),
            hosts: keys(&w.get_host_filter()),
            page: if w.get_menu() == 1 || w.get_collecting() {
                w.get_section()
            } else {
                -1
            },
            counts: [0; 10],
            options: BTreeMap::new(),
        }
    }
    pub fn keep(&mut self, kind: i32, name: &str, host: &str) -> bool {
        let domain = (self.page == 2 || !self.hosts.is_empty()).then(|| host_key(host));
        let ext = (self.page == 1 || !self.extensions.is_empty()).then(|| extension(name));
        let host_ok = self.hosts.is_empty() || self.hosts.contains(domain.as_ref().unwrap());
        let category_ok = self.mask != 0 && included(self.mask, kind);
        let type_ok = category_ok
            || self.extensions.is_empty() && self.mask == 0
            || ext.as_ref().is_some_and(|s| self.extensions.contains(s));
        if self.page == 2 && type_ok {
            self.counts[0] += 1;
            *self.options.entry(domain.unwrap()).or_default() += 1;
        } else if host_ok && self.page == 1 {
            self.counts[0] += 1;
            *self.options.entry(ext.unwrap()).or_default() += 1;
        } else if host_ok && self.page == 0 {
            self.counts[0] += 1;
            self.counts[kind as usize] += 1;
        }
        type_ok && host_ok
    }
    pub fn show(mut self, w: &Desk) {
        let n = self.mask.count_ones() as usize + self.extensions.len();
        let label = match (n, self.hosts.len()) {
            (0, 0) => LABELS[0].to_owned(),
            (0, 1) => "1 host".into(),
            (0, h) => format!("{h} hosts"),
            (1, 0) if self.mask != 0 => LABELS[self.mask.trailing_zeros() as usize + 1].to_owned(),
            (1, 0) => self.extensions.first().unwrap().clone(),
            (_, 0) => format!("{n} file types"),
            (_, h) => format!(
                "{n} type{} · {h} host{}",
                if n > 1 { "s" } else { "" },
                if h > 1 { "s" } else { "" }
            ),
        };
        w.set_type_label(label.into());
        if self.page < 0 {
            return;
        }
        let choice = |label: &str, checked: bool, total: usize| TypeChoice {
            label: label.into(),
            checked,
            total: crate::library::count(total).into(),
        };
        let mut opts = vec![];
        if self.page == 0 {
            for (i, label) in LABELS.iter().enumerate() {
                opts.push(choice(
                    label,
                    if i == 0 {
                        n == 0
                    } else {
                        self.mask != 0 && included(self.mask, i as i32)
                    },
                    self.counts[i],
                ))
            }
        } else {
            let (selected, clear) = if self.page == 1 {
                (&self.extensions, "Clear extensions")
            } else {
                (&self.hosts, "All hosts")
            };
            opts.push(choice(clear, selected.is_empty(), self.counts[0]));
            for k in selected {
                self.options.entry(k.clone()).or_default();
            }
            for (s, count) in self.options {
                opts.push(choice(&s, selected.contains(&s), count));
            }
        }
        let old = w.get_choices();
        if old.row_count() != opts.len()
            || opts
                .iter()
                .enumerate()
                .any(|(i, item)| old.row_data(i).as_ref() != Some(item))
        {
            w.set_choices(std::rc::Rc::new(slint::VecModel::from(opts)).into());
        }
    }
}
#[test]
fn mixed_filters() {
    let mut f = Filters {
        mask: 2,
        extensions: keys(".jpg\n.flac"),
        hosts: keys("cdn.example\nmirror.example"),
        page: 1,
        counts: [0; 10],
        options: BTreeMap::new(),
    };
    assert!(f.keep(2, "video.avi", "CDN.Example"));
    assert!(f.keep(4, "art.JPG", "cdn.example"));
    assert!(f.keep(3, "audio.flac", "mirror.example"));
    assert!(!f.keep(2, "x.mp4", "other.example"));
    assert!(!f.keep(3, "audio.mp3", "cdn.example"));
    assert_eq!(f.options[".jpg"], 1);
    assert_eq!(f.counts[0], 4);
}
#[test]
fn checklist_match_any_and_reset() {
    let pair = toggle(toggle(0, 2), 4);
    assert!(included(pair, 4) && included(pair, 2) && !included(pair, 3));
    assert_eq!(toggle(toggle(pair, 4), 2), 0);
    assert_eq!(toggle(pair, 0), 0);
    assert_eq!((1..=9).fold(0, toggle), 0);
}
