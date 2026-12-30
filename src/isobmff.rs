//! Structural validation for clear, same-origin fragmented MP4.
//! Read only headers and small metadata boxes from the exclusive staging file.
//! Never pass remote manifests or URLs to a multimedia process.
use crate::library::Res;
use std::io::{Read, Seek, SeekFrom};
const BAD: &str = "The server returned an invalid or unsupported MP4 fragment.";
const LOCKED: &str = "Protected MP4 fragments cannot be processed.";
fn header(r: &mut (impl Read + Seek), remaining: u64) -> Res<([u8; 4], u64, u64)> {
    if remaining < 8 {
        return Err(BAD.into());
    }
    let mut buf = [0; 8];
    r.read_exact(&mut buf).map_err(|_| BAD)?;
    let kind = buf[4..8].try_into().unwrap();
    let mut n = u32::from_be_bytes(buf[0..4].try_into().unwrap()) as u64;
    let mut skip = 8;
    if n == 1 {
        if remaining < 16 {
            return Err(BAD.into());
        }
        r.read_exact(&mut buf).map_err(|_| BAD)?;
        n = u64::from_be_bytes(buf);
        skip = 16;
    }
    if n < skip || n > remaining {
        return Err(BAD.into());
    }
    Ok((kind, n, n - skip))
}
fn check_meta(r: &mut (impl Read + Seek), size: u64, init: bool) -> Res<()> {
    if size == 0 || size > 4 * 1024 * 1024 {
        return Err(BAD.into());
    }
    let mut content = vec![0; size as usize];
    r.read_exact(&mut content).map_err(|_| BAD)?;
    if content
        .windows(4)
        .any(|s| matches!(s, b"pssh" | b"encv" | b"enca" | b"sinf" | b"senc" | b"tenc"))
    {
        return Err(LOCKED.into());
    }
    let mut meta = std::io::Cursor::new(content);
    let mut tracks = false;
    let mut desc = false;
    for _ in 0..2048 {
        let here = meta.position();
        if here == size {
            break;
        }
        let (kind, n, payload) = header(&mut meta, size - here)?;
        if payload > 0 {
            match (&kind, init) {
                (b"trak", true) | (b"traf", false) => tracks = true,
                (b"mvex", true) | (b"mfhd", false) => desc = true,
                _ => {}
            }
        }
        meta.set_position(here + n);
    }
    if tracks && desc && meta.position() == size {
        Ok(())
    } else {
        Err(BAD.into())
    }
}
pub(crate) fn check(r: &mut (impl Read + Seek), start: u64, len: u64, init: bool) -> Res<()> {
    let end = start.checked_add(len).ok_or(BAD)?;
    let mut here = start;
    let mut ftyp = false;
    let mut movie = false;
    let mut fragment = false;
    let mut data = 0;
    for _ in 0..4096 {
        if here == end {
            break;
        }
        r.seek(SeekFrom::Start(here)).map_err(|_| BAD)?;
        let (kind, size, payload) = header(r, end - here)?;
        match (&kind, init) {
            (b"ftyp", true) if here == start && payload >= 8 => ftyp = true,
            (b"moov", true) if ftyp && !movie => {
                check_meta(r, payload, true)?;
                movie = true;
            }
            (b"styp" | b"sidx" | b"emsg" | b"prft", false) if !fragment => {}
            (b"moof", false) if !fragment => {
                check_meta(r, payload, false)?;
                fragment = true;
            }
            (b"mdat", false) if fragment && payload > 0 => {
                data += 1;
                fragment = false;
            }
            (b"free" | b"skip", _) => {}
            (b"pssh", _) => return Err(LOCKED.into()),
            _ => return Err(BAD.into()),
        }
        here += size;
    }
    if here != end || (init && !movie) || (!init && (fragment || data == 0)) {
        return Err(BAD.into());
    }
    if r.seek(SeekFrom::End(0)).map_err(|_| BAD)? != end {
        return Err(BAD.into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn atom(k: &[u8; 4], v: &[u8]) -> Vec<u8> {
        [&((v.len() + 8) as u32).to_be_bytes()[..], &k[..], v].concat()
    }
    fn valid(data: &[u8], init: bool) -> bool {
        check(&mut Cursor::new(data), 0, data.len() as u64, init).is_ok()
    }
    #[test]
    fn separates_init_and_payload_rejects_bad_boxes() {
        let init = [
            atom(b"ftyp", b"iso6iso6"),
            atom(
                b"moov",
                &[atom(b"trak", b"test"), atom(b"mvex", b"unit")].concat(),
            ),
        ]
        .concat();
        let fragment = atom(
            b"moof",
            &[atom(b"mfhd", b"head"), atom(b"traf", b"test")].concat(),
        );
        let data = [fragment.clone(), atom(b"mdat", b"body")].concat();
        assert!(valid(&init, true) && valid(&data, false));
        assert!(!valid(&data, true) && !valid(&init, false));
        assert!(!valid(&fragment, false) && !valid(&data[..data.len() - 1], false));
        assert!(!valid(
            &[init.clone(), atom(b"pssh", b"test")].concat(),
            true
        ));
        assert!(!valid(
            &[
                atom(b"ftyp", b"iso6iso6"),
                atom(
                    b"moov",
                    &[atom(b"trak", b"encv"), atom(b"mvex", b"unit")].concat()
                )
            ]
            .concat(),
            true
        ));
        for n in 0..data.len() {
            assert!(!valid(&data[..n], false));
        }
        let mut bad = data;
        bad[..4].copy_from_slice(&0u32.to_be_bytes());
        assert!(!valid(&bad, false));
        assert!(!valid(b"<html>not a movie</html>", false));
    }
}
