use crate::{library::Res, transfer, transport};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Write},
    path::{Component, Path, PathBuf},
};
fn relative(s: &str) -> Res<PathBuf> {
    let s = s.replace('\\', "/");
    let p = Path::new(&s);
    if p.is_absolute() || s.contains(':') || s.starts_with('/') || s.contains('\0') {
        return Err("Unsafe archive entry".into());
    }
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(v) => {
                let name = v.to_str().ok_or("Invalid archive path")?;
                if transport::clean(name) != name {
                    return Err("Unsafe filename in archive".into());
                }
                out.push(v);
            }
            _ => return Err("Unsafe archive path".into()),
        }
    }
    if out.as_os_str().is_empty() {
        return Err("Empty archive filename".into());
    }
    Ok(out)
}
pub fn supported(name: &str) -> bool {
    matches!(
        crate::types::ext(name).to_ascii_lowercase().as_str(),
        "zip" | "7z" | "rar" | "cbz" | "cbr"
    )
}
const MAX: u64 = 64 * 1024 * 1024 * 1024;
struct Output {
    root: PathBuf,
    total: u64,
    count: usize,
    files: usize,
}
struct Target {
    file: File,
    path: PathBuf,
    left: u64,
}
impl Write for Target {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() as u64 > self.left {
            return Err(std::io::Error::other("Invalid member length"));
        }
        let n = self.file.write(buf)?;
        self.left -= n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
impl Target {
    fn finish(self) -> Res<()> {
        if self.left != 0 {
            return Err("Truncated member".into());
        }
        drop(self.file);
        transfer::zone(&self.path)
    }
}
impl Output {
    fn begin(&mut self, name: &str, bytes: u64, dir: bool) -> Res<Option<Target>> {
        self.count += 1;
        self.total = self.total.saturating_add(bytes);
        if self.total > MAX || self.count > 100_000 {
            return Err("Archive exceeds the 64 GiB or 100,000-entry limit.".into());
        }
        let path = self.root.join(relative(name)?);
        if dir {
            fs::create_dir_all(&path).map_err(|_| "Cannot create subfolder.")?;
            return Ok(None);
        }
        transfer::room(&self.root, bytes)?;
        fs::create_dir_all(path.parent().ok_or("Missing parent")?)
            .map_err(|_| "Cannot create extraction path.")?;
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(|_| "Duplicate or unsupported file name.")?;
        self.files += 1;
        Ok(Some(Target {
            file,
            path,
            left: bytes,
        }))
    }
    fn copy(&mut self, name: &str, bytes: u64, dir: bool, r: &mut dyn Read) -> Res<()> {
        if let Some(mut out) = self.begin(name, bytes, dir)? {
            std::io::copy(r, &mut out)
                .map_err(|_| "Extraction failed. Check password, integrity and space.")?;
            out.finish()?;
        }
        Ok(())
    }
}
fn unpack(path: &Path, pw: &str, dst: &mut Output) -> Res<()> {
    let file = || File::open(path).map_err(|_| "Archive is missing or locked.");
    match path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "zip" | "cbz" => {
            let mut z =
                zip::ZipArchive::new(BufReader::new(file()?)).map_err(|_| "Cannot read ZIP.")?;
            if z.len() > 100_000 {
                return Err("Too many archive entries.".into());
            }
            for i in 0..z.len() {
                let mut e = if pw.is_empty() {
                    z.by_index(i)
                } else {
                    z.by_index_decrypt(i, pw.as_bytes())
                }
                .map_err(|_| "Unsupported ZIP or incorrect password.")?;
                if e.is_symlink() {
                    return Err("ZIP symbolic link refused.".into());
                }
                let entry_name = e
                    .name()
                    .map_err(|_| "Cannot read ZIP entry name.")?
                    .into_owned();
                dst.copy(&entry_name, e.size(), e.is_dir(), &mut e)?;
            }
        }
        "7z" => {
            use sevenz_rust2::{ArchiveReader, Password};
            let mut a = ArchiveReader::new_with_memory_limit(
                BufReader::new(file()?),
                Password::from(pw),
                131072,
            )
            .map_err(|_| "7z header, password or memory limit error.")?;
            a.set_thread_count(1);
            if a.archive().files.len() > 100_000 {
                return Err("Too many 7z entries.".into());
            }
            let mut fail = None;
            let result = a.for_each_entries(|e, r| {
                if e.is_anti_item || e.windows_attributes & 0x400 != 0 {
                    fail = Some("7z link or anti-item refused.".into());
                    return Ok(false);
                }
                if let Err(err) = dst.copy(&e.name, e.size, e.is_directory, r) {
                    fail = Some(err);
                    return Ok(false);
                }
                Ok(true)
            });
            if let Some(e) = fail {
                return Err(e);
            }
            result.map_err(|_| "7z extraction failed. Check password and archive.")?;
        }
        "rar" | "cbr" => {
            let mut a = if pw.is_empty() {
                rar_rs::ArchiveReader::open(path)
            } else {
                rar_rs::ArchiveReader::open_with_password(path, pw)
            }
            .map_err(|_| "Cannot open RAR. Check password and volumes.")?;
            if a.any_damaged() {
                return Err("Damaged RAR headers.".into());
            }
            let entries: Vec<_> = a
                .entries()
                .take(100001)
                .map(|e| (e.id(), e.name().to_owned(), e.size(), e.is_dir()))
                .collect();
            if entries.len() > 100000 {
                return Err("Too many RAR entries".into());
            }
            for (id, name, size, is_dir) in entries {
                if let Some(mut out) = dst.begin(&name, size, is_dir)? {
                    let opts = rar_rs::ExtractOptions {
                        max_unpacked_bytes: Some(size),
                        max_total_unpacked_bytes: Some(MAX),
                        threads: Some(1),
                        ..Default::default()
                    };
                    a.copy_entry_to_with_options(id, &mut out, opts)
                        .map_err(|_| "RAR extraction failed. Check the password and volumes.")?;
                    out.finish()?
                }
            }
        }
        _ => return Err("Choose a ZIP, 7z or RAR archive.".into()),
    }
    Ok(())
}
pub fn extract(path: &Path, password: &str) -> Res<String> {
    let parent = path.parent().ok_or("No destination")?;
    let mut key = [0; 12];
    getrandom::fill(&mut key).map_err(|_| "Cannot create staging directory")?;
    let suffix: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let staging = parent.join(format!(".jdlean-unzip-{suffix}"));
    fs::create_dir(&staging).map_err(|_| "Cannot create extraction directory.")?;
    let result = std::panic::catch_unwind(|| -> Res<String> {
        let mut dst = Output {
            root: staging.clone(),
            files: 0,
            total: 0,
            count: 0,
        };
        unpack(path, password, &mut dst)?;
        let files = dst.files;
        if files == 0 {
            return Err("Archive has no extractable files.".into());
        }
        let folder = transport::clean(&path.file_stem().unwrap_or_default().to_string_lossy());
        let name = transfer::finish_path(&staging, parent, &folder)?;
        Ok(format!("Extracted {files} files to {name}"))
    })
    .unwrap_or_else(|_| Err("Archive reader stopped.".into()));
    if result.is_err()
        && staging.parent() == Some(parent)
        && staging.file_name().unwrap_or_default() == format!(".jdlean-unzip-{suffix}").as_str()
        && !staging.is_symlink()
    {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        for bad in [
            "../bad",
            "foo/../x",
            "C:/abs",
            "\\\\host\\share",
            "aux.txt",
            "a:b",
            "../archive",
            "foo\\..\\x",
            "/root",
            "./a",
        ] {
            assert!(relative(bad).is_err(), "{bad}")
        }
        assert!(relative("files/movie.avi").is_ok());
    }
    #[test]
    fn archive_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "jdlean-codec-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.txt"), b"example").unwrap();
        let pass = "local test";
        let mut z = zip::ZipWriter::new(File::create(root.join("protected.zip")).unwrap());
        z.start_file(
            "note.txt",
            zip::write::SimpleFileOptions::default()
                .with_aes_encryption(zip::AesMode::Aes256, pass),
        )
        .unwrap();
        z.write_all(b"example").unwrap();
        z.finish().unwrap();
        let mut rar = rar_rs::ArchiveWriter::create(root.join("simple.rar")).unwrap();
        rar.add_bytes("note.txt", b"example", rar_rs::EntryWriteOptions::new())
            .unwrap();
        rar.finish().unwrap();
        sevenz_rust2::compress_encrypted(
            root.join("note.txt"),
            File::create(root.join("sample.7z")).unwrap(),
            pass.into(),
        )
        .unwrap();
        let mut evil = zip::ZipWriter::new(File::create(root.join("unsafe.zip")).unwrap());
        evil.start_file("../outside.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        evil.write_all(b"bad").unwrap();
        evil.finish().unwrap();
        assert!(extract(&root.join("unsafe.zip"), "").is_err());
        assert!(!root.join("outside.txt").exists());
        for file in ["protected.zip", "simple.rar", "sample.7z"] {
            let path = root.join(file);
            let target = root.join(path.file_stem().unwrap());
            let secret = if file.ends_with("rar") {
                ""
            } else {
                assert!(extract(&path, "incorrect").is_err());
                assert!(!target.exists());
                pass
            };
            extract(&path, secret).unwrap();
            assert_eq!(fs::read(target.join("note.txt")).unwrap(), b"example");
            fs::remove_file(target.join("note.txt")).unwrap();
            fs::remove_dir(target).unwrap();
            fs::remove_file(path).unwrap()
        }
        for n in ["unsafe.zip", "note.txt"] {
            fs::remove_file(root.join(n)).unwrap()
        }
        fs::remove_dir(root).unwrap()
    }

    #[test]
    fn safe_extract() {
        let root = std::env::temp_dir().join(format!(
            "jdlean-ziptest-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("album.zip");
        let mut z = zip::ZipWriter::new(File::create(&path).unwrap());
        z.start_file("disc/a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(b"ok").unwrap();
        z.finish().unwrap();
        extract(&path, "").unwrap();
        assert_eq!(fs::read(root.join("album/disc/a.txt")).unwrap(), b"ok");
        extract(&path, "").unwrap();
        assert_eq!(fs::read(root.join("album (1)/disc/a.txt")).unwrap(), b"ok");
        if root.parent() == Some(std::env::temp_dir().as_path())
            && !root.is_symlink()
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("jdlean-ziptest-")
        {
            fs::remove_dir_all(root).unwrap()
        }
    }
}
