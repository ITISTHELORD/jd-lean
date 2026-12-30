//! Reveal only. No file in a download directory is ever used as a command.
use crate::{engine, library::Res, Desk};
use slint::ComponentHandle;
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, PartialEq, Eq)]
pub struct Destination {
    folder: String,
    name: Option<String>,
}

fn safe_leaf(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.contains(['/', '\\', ':', '"', '|', '?', '*', '<', '>'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "PRN" | "NUL" | "AUX" | "CON" | "CONIN$" | "CONOUT$"
    ) && !((stem.starts_with("LPT") || stem.starts_with("COM"))
        && stem.chars().count() == 4
        && stem.ends_with([
            '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³',
        ]))
}

fn valid(folder: &str) -> bool {
    engine::directory(folder)
        && !folder.chars().any(char::is_control)
        && folder[3..]
            .split(['/', '\\'])
            .all(|s| s.is_empty() || safe_leaf(s))
}

fn same_folder(a: &str, b: &str) -> bool {
    a == b
        || a.trim_end_matches(['/', '\\'])
            .replace('/', "\\")
            .eq_ignore_ascii_case(&b.trim_end_matches(['/', '\\']).replace('/', "\\"))
}

// Only a single completed item may have a known final name. Never select an
// unrelated, same-name file while the real transfer is pending or incomplete.
pub fn destination<'a>(
    mut rows: impl Iterator<Item = (&'a str, &'a str, bool)>,
) -> Res<Destination> {
    let (folder, name, done) = rows.next().ok_or("Select a download first.")?;
    if !valid(folder) {
        return Err("No local destination is available for this item.".into());
    }
    let mut single = true;
    for (other, _, _) in rows {
        if !same_folder(folder, other) {
            return Err(
                "These downloads use different folders. Expand the package and choose a file."
                    .into(),
            );
        }
        single = false;
    }
    Ok(Destination {
        folder: folder.replace('/', "\\"),
        name: (single && done && safe_leaf(name)).then(|| name.to_owned()),
    })
}

impl Destination {
    fn resolve(&self) -> Res<(PathBuf, Option<PathBuf>)> {
        let dir = PathBuf::from(&self.folder);
        if !dir.is_dir() {
            return Err("The download folder is missing or its drive is offline.".into());
        }
        let selected = self
            .name
            .as_deref()
            .map(|n| dir.join(n))
            .filter(|f| f.is_file());
        Ok((dir, selected))
    }
}

// Only exact, hash-pinned companion releases are eligible. Do not look
// in PATH, the working directory, the saved list or a transfer destination.
fn companion(exe: &Path, expected: &str) -> Option<PathBuf> {
    preferred(
        exe,
        option_env!("JD_EXPLORER_082_SHA256").unwrap_or(""),
        expected,
    )
}

// Keep the previous trusted build available while the user's shell settings migrate.
fn preferred(exe: &Path, current: &str, previous: &str) -> Option<PathBuf> {
    companion_at(exe, "Explorer Native 0.8.2", current)
        .or_else(|| companion_at(exe, "Explorer Native 0.8.1", previous))
}

fn companion_at(exe: &Path, folder: &str, expected: &str) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    if expected.len() != 64 {
        return None;
    }
    let bin = exe
        .parent()?
        .parent()?
        .join(folder)
        .join("Explorer Native.exe");
    let meta = fs::symlink_metadata(&bin).ok()?;
    if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
        return None;
    }
    let sum = Sha256::digest(fs::read(&bin).ok()?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    sum.eq_ignore_ascii_case(expected).then_some(bin)
}

pub(crate) fn has_companion() -> bool {
    let expected = option_env!("JD_EXPLORER_SHA256").unwrap_or("");
    std::env::current_exe()
        .ok()
        .and_then(|p| companion(&p, expected))
        .is_some()
}
fn native_args(dir: &Path, file: Option<&Path>) -> Vec<std::ffi::OsString> {
    match file {
        Some(f) => vec!["--from-jd".into(), "--select".into(), f.as_os_str().into()],
        None => vec!["--from-jd".into(), dir.as_os_str().into()],
    }
}

fn reveal(target: Destination) -> Res<String> {
    let (dir, file) = target.resolve()?;
    let expected = option_env!("JD_EXPLORER_SHA256").unwrap_or("");
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| companion(&p, expected));
    if let Some(bin) = exe {
        if Command::new(&bin)
            .args(native_args(&dir, file.as_deref()))
            .current_dir(bin.parent().unwrap())
            .spawn()
            .is_ok()
        {
            return Ok(if file.is_some() {
                "Selected in Explorer Native."
            } else {
                "Opened the folder in Explorer Native."
            }
            .into());
        }
    }
    // Explorer expects the comma outside the quoted path. Inputs were
    // restricted to absolute drive paths without quotes or control characters.
    let windows = std::env::var_os("SystemRoot").ok_or("Windows could not be located.")?;
    if !Path::new(&windows).is_absolute() {
        return Err("Windows could not be located.".into());
    }
    let mut shell = Command::new(PathBuf::from(&windows).join("explorer.exe"));
    shell.current_dir(&windows);
    if let Some(p) = file {
        shell.raw_arg(format!("/select,\"{}\"", p.display()));
    } else {
        shell.arg(dir);
    }
    shell
        .spawn()
        .map_err(|_| "Could not open Windows Explorer.".to_string())?;
    Ok("Opened in Windows Explorer. The matching Native build was unavailable.".into())
}

pub fn open(w: &Desk, target: Res<Destination>, preview: bool) {
    if w.get_revealing() {
        return;
    }
    let target = match target {
        Ok(t) => t,
        Err(e) => {
            w.set_reveal_note(e.into());
            return;
        }
    };
    if preview {
        w.set_reveal_note(
            if target.name.is_some() {
                "Preview · Would select the completed file."
            } else {
                "Preview · Would open the download folder."
            }
            .into(),
        );
        return;
    }
    w.set_revealing(true);
    w.set_reveal_note("Opening the download folder…".into());
    let weak = w.as_weak();
    let started = std::thread::Builder::new()
        .name("Reveal download".into())
        .spawn(move || {
            let message = reveal(target).unwrap_or_else(|e| e);
            let _ = weak.upgrade_in_event_loop(move |w| {
                w.set_revealing(false);
                w.set_reveal_note(message.into());
            });
        });
    if started.is_err() {
        w.set_revealing(false);
        w.set_reveal_note("Unable to start folder lookup.".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_only_and_packages_share_a_folder() {
        let d = r"D:\Downloads";
        for done in [false, true] {
            let one = destination([(d, "My game, 4K #1.mkv", done)].into_iter()).unwrap();
            assert_eq!(one.name.is_some(), done);
        }
        let many = destination([(d, "a", true), ("d:/Downloads/", "b", true)].into_iter()).unwrap();
        assert!(many.name.is_none());
        assert!(destination([(d, "a", true), ("E:/Downloads", "b", true)].into_iter()).is_err());
        assert!(destination(std::iter::empty()).is_err());
    }
    #[test]
    fn slash_styles_and_unicode_destinations_are_equivalent() {
        let d =
            destination([(r"D:/Media\Series/mañana", "Episode 1.mp4", true)].into_iter()).unwrap();
        assert_eq!(d.folder, r"D:\Media\Series\mañana");
        assert!(same_folder(&d.folder, "d:/Media/Series/mañana/"));
        assert!(valid("E:/"));
        assert!(!valid("E:/a:NUL"));
    }
    #[test]
    fn file_name_never_changes_destination() {
        for s in [
            "",
            ".",
            "..",
            "x:secret",
            "../a",
            "D:/run.exe",
            r"\share",
            "CON.txt",
            "COM1",
            "lpt².dat",
            "a\nx",
            "x\"y",
            "a.",
        ] {
            let d = destination([(r"C:\a", s, true)].into_iter()).unwrap();
            assert_eq!(d.name, None, "{s}");
        }
        for s in [
            "",
            "..",
            r"C:tmp",
            r"\\server\temp",
            "C:/a/../b",
            "D:/x\" /e",
            "D:/a\nx",
            "D:/NUL/",
        ] {
            assert!(destination([(s, "", false)].into_iter()).is_err());
        }
    }
    #[test]
    fn resolve_covers_offline_folder_missing_and_existing_file() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("Empty test, 1.exe");
        let d = destination([(t.path().to_str().unwrap(), "Empty test, 1.exe", true)].into_iter())
            .unwrap();
        assert_eq!(d.resolve().unwrap().1, None);
        fs::write(&path, []).unwrap();
        let (dir, file) = d.resolve().unwrap();
        assert_eq!(file.as_ref(), Some(&path));
        assert_eq!(
            native_args(&dir, file.as_deref()),
            vec![
                std::ffi::OsString::from("--from-jd"),
                std::ffi::OsString::from("--select"),
                path.into_os_string()
            ]
        );
        assert_eq!(
            native_args(&dir, None),
            [std::ffi::OsStr::new("--from-jd"), dir.as_os_str()]
        );
        drop(t);
        assert!(d.resolve().is_err());
    }
    #[test]
    fn companion_prefers_newest_verified_release_only() {
        use sha2::{Digest, Sha256};
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("JD Lean 0.10.2").join("JD Lean.exe");
        let p = |v: &str| {
            let folder = t.path().join(v);
            fs::create_dir(&folder).unwrap();
            folder.join("Explorer Native.exe")
        };
        let latest = p("Explorer Native 0.8.2");
        let previous = p("Explorer Native 0.8.1");
        let newer = Sha256::digest(b"right")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let older = Sha256::digest(b"previous")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let find = || preferred(&app, &newer, &older);
        assert!(find().is_none());
        fs::write(&previous, b"previous").unwrap();
        assert_eq!(find().as_ref(), Some(&previous));
        fs::write(&latest, b"previous").unwrap();
        assert_eq!(find().as_ref(), Some(&previous));
        fs::write(&latest, b"right").unwrap();
        assert_eq!(find().as_ref(), Some(&latest));
        fs::write(&latest, b"unknown").unwrap();
        fs::write(&previous, b"right").unwrap();
        assert!(find().is_none());
        assert!(preferred(&app, "", "").is_none());
    }

    #[test]
    fn companion_requires_an_exact_build() {
        use sha2::{Digest, Sha256};
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("JD Lean 0.10.2").join("JD Lean.exe");
        let folder = t.path().join("Explorer Native 0.8.1");
        fs::create_dir(&folder).unwrap();
        let candidate = folder.join("Explorer Native.exe");
        let want = Sha256::digest(b"fixture")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert!(companion(&app, &want).is_none());
        fs::write(&candidate, b"fixture").unwrap();
        assert_eq!(companion(&app, &want).as_ref(), Some(&candidate));
        fs::write(&candidate, b"changed").unwrap();
        assert!(companion(&app, &want).is_none());
        assert!(companion(&app, "").is_none());
    }
}
