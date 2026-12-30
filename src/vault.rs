use crate::library::Res;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
use zeroize::{Zeroize, Zeroizing};
fn crypt(data: &mut [u8], protect: bool) -> Res<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into().map_err(|_| "Queue too large")?,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err("Cannot access the Windows-protected JD Lean queue.".into());
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        if !protect {
            std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize).zeroize();
        }
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}
pub fn lock(p: &Path) -> Res<File> {
    std::fs::create_dir_all(p).map_err(|_| "Cannot create JD Lean local storage.")?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(p.join("active.lock"))
        .map_err(|_| "Queue in use. Switch to the other JD Lean window.".into())
}
pub fn save<T: serde::Serialize>(p: &Path, item: &T) -> Res<()> {
    save_with_limit(p, item, 32 * 1024 * 1024)
}
pub(super) fn save_with_limit<T: serde::Serialize>(p: &Path, item: &T, limit: usize) -> Res<()> {
    let mut data = Zeroizing::new(serde_json::to_vec(item).map_err(|_| "Cannot serialize state")?);
    if data.len() > limit {
        return Err("Queue would exceed its storage limit. Choose fewer links or remove finished records first.".into());
    }
    let out = crypt(&mut data, true)?;
    if out.len() > 32 * 1024 * 1024 {
        return Err("Queue too large to save".into());
    }
    let tmp = p.with_extension("pending");
    let write = || -> std::io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(&out)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(tmp, p)
    };
    write().map_err(|_| "Cannot save queue. Check free disk space and permissions.".into())
}
pub fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Res<T> {
    let mut data = Vec::new();
    File::open(p)
        .and_then(|f| f.take(32 * 1024 * 1024 + 1).read_to_end(&mut data))
        .map_err(|_| "Cannot read queue.")?;
    if data.len() > 32 * 1024 * 1024 {
        return Err("Queue too large".into());
    }
    serde_json::from_slice(&Zeroizing::new(crypt(&mut data, false)?))
        .map_err(|_| "Unrecognized queue. No data has been replaced.".into())
}
