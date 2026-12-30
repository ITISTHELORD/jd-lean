//! Synchronous Windows HTTP/TLS only. Queueing, ranges, validation, storage and checksums are Rust.
use crate::library::Res;
use std::{
    ffi::c_void,
    io::{self, Read},
    net::IpAddr,
    ptr::{null, null_mut},
};
use url::{Position, Url};
use windows_sys::Win32::Networking::WinHttp::*;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
struct Handle(*mut c_void);
impl Handle {
    fn new(p: *mut c_void) -> Res<Self> {
        if p.is_null() {
            Err(winerr())
        } else {
            Ok(Self(p))
        }
    }
    fn option(&self, key: u32, value: u32) -> Res<()> {
        ok(unsafe { WinHttpSetOption(self.0, key, (&value as *const u32).cast(), 4) })
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            #[cfg(test)]
            if self.0.is_null() {
                return;
            }
            WinHttpCloseHandle(self.0);
        }
    }
}
fn winerr() -> String {
    format!(
        "Network error {}",
        io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or_default()
    )
}
fn ok(n: i32) -> Res<()> {
    if n == 0 {
        Err(winerr())
    } else {
        Ok(())
    }
}
pub struct Response {
    #[cfg(test)]
    simulated: Option<(io::Cursor<Vec<u8>>, &'static str)>,
    request: Handle,
    _connection: Handle,
    _session: Handle,
    pub code: u16,
    pub url: Url,
}
impl Response {
    pub fn field(&self, name: &str) -> Option<String> {
        #[cfg(test)]
        if let Some((_, kind)) = &self.simulated {
            return name
                .eq_ignore_ascii_case("Content-Type")
                .then(|| kind.to_string());
        }
        let key = wide(name);
        let mut v = [0u16; 8192];
        let mut len = (v.len() * 2) as u32;
        let k = if name == ":status" {
            WINHTTP_QUERY_STATUS_CODE
        } else {
            WINHTTP_QUERY_CUSTOM
        };
        if unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                k,
                if name == ":status" {
                    null()
                } else {
                    key.as_ptr()
                },
                v.as_mut_ptr().cast(),
                &mut len,
                null_mut(),
            )
        } == 0
        {
            return None;
        }
        String::from_utf16(&v[..len as usize / 2])
            .ok()
            .map(|s| s.trim_matches('\0').trim().to_owned())
    }
}
impl Read for Response {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        #[cfg(test)]
        if let Some((data, _)) = &mut self.simulated {
            return data.read(b);
        }
        let mut n = 0;
        if unsafe {
            WinHttpReadData(
                self.request.0,
                b.as_mut_ptr().cast(),
                b.len().min(u32::MAX as usize) as u32,
                &mut n,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(n as usize)
    }
}
pub fn parse(s: &str) -> Res<Url> {
    validated(s).map(normalize)
}
pub(crate) fn validated(s: &str) -> Res<Url> {
    if s.len() > 8192 || s.contains(char::is_whitespace) || s.chars().any(|c| c.is_control()) {
        return Err("Use one valid HTTP(S) URL per line.".into());
    }
    let u = Url::parse(s).map_err(|_| "Invalid address.".to_string())?;
    if !matches!(u.scheme(), "http" | "https")
        || !u.has_host()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Err("Use HTTP(S) links without embedded login data.".into());
    }
    Ok(u)
}
pub(crate) fn normalize(mut u: Url) -> Url {
    if !crate::megacloud::is_share(u.host_str().unwrap_or_default())
        && !crate::pixeldrain::list_view(&u)
    {
        u.set_fragment(None);
    }
    u
}
pub fn local(u: &Url) -> bool {
    let h = u
        .host_str()
        .unwrap_or("")
        .trim_matches(['[', ']'])
        .trim_end_matches('.');
    match h.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => {
            a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified()
        }
        Ok(IpAddr::V6(a)) => {
            a.is_loopback()
                || a.is_unicast_link_local()
                || a.is_unique_local()
                || a.is_unspecified()
                || a.to_ipv4_mapped().is_some()
        }
        Err(_) => h.ends_with(".local") || h.ends_with(".localhost") || !h.contains('.'),
    }
}
pub fn get(s: &str, range: Option<(u64, Option<u64>)>, etag: Option<&str>) -> Res<Response> {
    request(s, range, etag, None)
}
pub fn api_get(s: &str, token: &str) -> Res<Response> {
    if token.is_empty()
        || token.len() > 512
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~=".contains(&b))
    {
        return Err("Invalid API token format.".into());
    }
    request(s, None, None, Some(Auth::Go(token)))
}
pub enum Auth<'a> {
    Go(&'a str),
    Tor(&'a str),
    TorLink,
    Identity(&'a str, &'a str),
    YouTube(&'a str),
    Archive(&'a str, &'a str),
}
pub fn check_get(s: &str, auth: Auth) -> Res<Response> {
    request(s, None, None, Some(auth))
}
pub fn tor_get(s: &str, auth: Auth) -> Res<Response> {
    request(s, None, None, Some(auth))
}
pub fn file(
    j: &crate::transfer::Job,
    range: Option<(u64, Option<u64>)>,
    etag: Option<&str>,
) -> Res<Response> {
    let auth = match &j.archive_auth {
        Some(crate::accounts::Access::Archive(k, s)) => Some(Auth::Archive(k, s)),
        _ => None,
    };
    request(&j.url, range, etag, auth)
}
fn scoped(u: &Url, auth: &Auth) -> Res<String> {
    use crate::accounts::key;
    if u.scheme() != "https"
        || u.port_or_known_default() != Some(443)
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Err("Expected HTTPS provider endpoint.".into());
    }
    let h = u.host_str().unwrap_or_default();
    let p = u.path();
    match auth {
        Auth::Go(t) if h == "api.gofile.io" && p.starts_with("/contents/") && key(t) => {
            Ok(format!("Authorization: Bearer {t}\r\n"))
        }
        Auth::Identity(k, s)
            if u.as_str() == "https://archive.org/services/user.php?op=whoami"
                && key(k)
                && key(s) =>
        {
            Ok(format!("Authorization: LOW {k}:{s}\r\n"))
        }
        Auth::YouTube(cookie)
            if u.as_str() == "https://www.youtube.com/"
                && !cookie.is_empty()
                && cookie.len() <= 16384
                && cookie.bytes().all(|b| (32..127).contains(&b)) =>
        {
            Ok(format!("Cookie: {cookie}\r\n"))
        }
        Auth::Tor(t)
            if h == "api.torbox.app"
                && matches!(
                    p,
                    "/v1/api/user/me"
                        | "/v1/api/webdl/mylist"
                        | "/v1/api/torrents/mylist"
                        | "/v1/api/usenet/mylist"
                )
                && key(t) =>
        {
            Ok(format!("Authorization: Bearer {t}\r\n"))
        }
        Auth::TorLink
            if h == "api.torbox.app"
                && matches!(
                    p,
                    "/v1/api/webdl/requestdl"
                        | "/v1/api/torrents/requestdl"
                        | "/v1/api/usenet/requestdl"
                ) =>
        {
            Ok(String::new())
        }
        Auth::Archive(k, s)
            if h == "s3.us.archive.org"
                && key(k)
                && key(s)
                && u.query().is_none()
                && p.split('/').count() >= 3 =>
        {
            Ok(format!("Authorization: LOW {k}:{s}\r\n"))
        }
        _ => Err("Unexpected provider destination. Authentication withheld.".into()),
    }
}
#[test]
fn no_cross_site_headers() {
    let auth = Auth::Archive("example", "testsecret");
    for url in [
        "https://archive.org/download/id/name",
        "http://s3.us.archive.org/abc/def",
        "https://s3.us.archive.org.evil.test/id/a",
        "https://s3.us.archive.org:8080/id/name",
        "https://s3.us.archive.org/id/name?x=2",
    ] {
        assert!(scoped(&Url::parse(url).unwrap(), &auth).is_err())
    }
    let url = Url::parse("https://s3.us.archive.org/id/file").unwrap();
    assert!(scoped(&url, &auth).is_ok());
    assert!(scoped(&url, &Auth::Tor("fake-key")).is_err());
    let url = Url::parse("https://api.torbox.app/v1/api/webdl/mylist").unwrap();
    assert!(scoped(&url, &Auth::Tor("bad\r\nX: injected")).is_err());
}
fn request(
    s: &str,
    range: Option<(u64, Option<u64>)>,
    etag: Option<&str>,
    mut auth: Option<Auth>,
) -> Res<Response> {
    let mut u = parse(s)?;
    for _ in 0..8 {
        let host = u.host_str().unwrap().trim_matches(['[', ']']);
        let loops = host == "127.0.0.1" || host == "::1" || host == "localhost";
        let port = u.port_or_known_default().ok_or("Missing port")?;
        let mut hdr = String::from("Accept-Encoding: identity\r\n");
        if let Some(a) = &auth {
            hdr.push_str(&scoped(&u, a)?)
        }
        #[cfg(test)]
        if let Some((body, kind)) =
            crate::provider_fixture::take(&u, None, matches!(&auth, Some(Auth::Go(_))))
        {
            assert!(range.is_none() && etag.is_none());
            return Ok(Response {
                simulated: Some((io::Cursor::new(body.into_bytes()), kind)),
                request: Handle(null_mut()),
                _connection: Handle(null_mut()),
                _session: Handle(null_mut()),
                code: 200,
                url: u,
            });
        }
        if let Some((start, end)) = range {
            hdr.push_str(&format!(
                "Range: bytes={start}-{}\r\n",
                end.map(|v| v.to_string()).unwrap_or_default()
            ));
            if let Some(tag) = etag {
                if tag.chars().any(|c| c.is_control()) || tag.len() > 1024 {
                    return Err("Invalid server validator".into());
                }
                hdr.push_str(&format!("If-Range: {tag}\r\n"));
            }
        }
        let mut r = unsafe {
            let session = Handle::new(WinHttpOpen(
                wide(concat!("JDLean/", env!("CARGO_PKG_VERSION"))).as_ptr(),
                if loops {
                    WINHTTP_ACCESS_TYPE_NO_PROXY
                } else {
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
                },
                null(),
                null(),
                0,
            ))?;
            ok(WinHttpSetTimeouts(session.0, 10000, 15000, 15000, 20000))?;
            let conn = Handle::new(WinHttpConnect(session.0, wide(host).as_ptr(), port, 0))?;
            let flags = WINHTTP_FLAG_ESCAPE_DISABLE
                | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY
                | if u.scheme() == "https" {
                    WINHTTP_FLAG_SECURE
                } else {
                    0
                };
            let req = Handle::new(WinHttpOpenRequest(
                conn.0,
                wide("GET").as_ptr(),
                wide(&u[Position::BeforePath..Position::AfterQuery]).as_ptr(),
                null(),
                null(),
                null(),
                flags,
            ))?;
            req.option(
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_AUTHENTICATION
                    | WINHTTP_DISABLE_COOKIES
                    | WINHTTP_DISABLE_REDIRECTS,
            )?;
            req.option(
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
            )?;
            let hw = wide(&hdr);
            ok(WinHttpSendRequest(
                req.0,
                hw.as_ptr(),
                (hw.len() - 1) as u32,
                null(),
                0,
                0,
                0,
            ))?;
            ok(WinHttpReceiveResponse(req.0, null_mut()))?;
            Response {
                #[cfg(test)]
                simulated: None,
                request: req,
                _connection: conn,
                _session: session,
                code: 0,
                url: u.clone(),
            }
        };
        r.code = r
            .field(":status")
            .and_then(|v| v.parse().ok())
            .ok_or("Invalid HTTP status")?;
        if !matches!(r.code, 301 | 302 | 303 | 307 | 308) {
            return Ok(r);
        }
        if auth.is_some() && !matches!(auth, Some(Auth::Archive(..))) {
            return Err("Provider API redirect refused.".into());
        }
        auth = None;
        let next = u
            .join(
                &r.field("Location")
                    .ok_or("Redirect missing a destination")?,
            )
            .map_err(|_| "Bad redirect".to_string())?;
        let next = parse(next.as_str()).map_err(|_| "Unsafe redirect refused".to_string())?;
        if (u.scheme() == "https" && next.scheme() != "https")
            || (local(&next) && u.host_str() != next.host_str())
        {
            return Err("Unsafe redirect refused".into());
        }
        u = next;
    }
    Err("Too many redirects".into())
}
pub fn disposition(s: &str) -> Option<String> {
    for k in ["filename*", "filename"] {
        for pair in s.split(';').skip(1) {
            if let Some((name, v)) = pair.split_once('=') {
                if !name.trim().eq_ignore_ascii_case(k) {
                    continue;
                }
                let mut val = v.trim().trim_matches('"').to_owned();
                if k.ends_with('*') {
                    let Some((_, tail)) = val.split_once("''") else {
                        continue;
                    };
                    val = percent_encoding::percent_decode_str(tail)
                        .decode_utf8_lossy()
                        .to_string();
                }
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}
pub fn clean(s: &str) -> String {
    let tail = s.rsplit(['\\', '/']).next().unwrap_or("");
    let mut name = tail
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .map(|c| if ":<>\"|?*".contains(c) { '_' } else { c })
        .collect::<String>()
        .trim_matches([' ', '.'])
        .to_string();
    if name.is_empty() {
        name = "download.bin".into()
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "NUL" | "AUX" | "CONIN$" | "CONOUT$"
    ) || (["COM", "LPT"]
        .iter()
        .any(|p| stem.starts_with(p) && stem.chars().count() == 4))
    {
        name.insert(0, '_')
    }
    if name.encode_utf16().count() > 190 {
        let ext = name
            .rsplit_once('.')
            .filter(|x| x.1.len() < 14)
            .map(|x| format!(".{}", x.1))
            .unwrap_or_default();
        name = format!("{}{}", name.chars().take(85).collect::<String>(), ext)
    }
    name
}
pub fn guess(u: &Url) -> String {
    let s = u
        .path_segments()
        .and_then(|mut p| p.next_back())
        .unwrap_or("");
    clean(&percent_encoding::percent_decode_str(s).decode_utf8_lossy())
}
pub fn range_value(r: &str) -> Option<(u64, u64, u64)> {
    let (r, t) = r.strip_prefix("bytes ")?.split_once('/')?;
    let (a, b) = r.split_once('-')?;
    let (a, b, t) = (a.parse().ok()?, b.parse().ok()?, t.parse().ok()?);
    if b >= a && b < t {
        Some((a, b, t))
    } else {
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_rules() {
        assert_eq!(clean("../nul.txt"), "_nul.txt");
        assert_eq!(clean("abc:xyz.exe"), "abc_xyz.exe");
        assert_eq!(clean(".."), "download.bin");
        assert_eq!(
            disposition("attachment; filename*=UTF-8''This%20file.iso").unwrap(),
            "This file.iso"
        );
        assert!(parse("file:///C:/test").is_err());
        assert!(parse("https://foo:secret@host.test/").is_err());
        assert_eq!(range_value("bytes 1-3/4"), Some((1, 3, 4)));
        assert!(range_value("bytes 1-4/4").is_none());
    }
}
#[test]
fn checking_never_widens_routes() {
    let test = |s: &str, a: Auth| scoped(&Url::parse(s).unwrap(), &a).is_ok();
    let ia = || Auth::Identity("dummy", "example");
    let yt = || Auth::YouTube("synthetic=field");
    assert!(test(
        "https://archive.org/services/user.php?op=whoami",
        ia()
    ));
    assert!(test("https://www.youtube.com/", yt()));
    assert!(test(
        "https://api.torbox.app/v1/api/user/me",
        Auth::Tor("example")
    ));
    for s in [
        "https://archive.org/services/user.php?op=other",
        "https://www.youtube.com/account",
        "https://www.youtube.com.evil.example/",
        "http://www.youtube.com/",
        "https://api.torbox.app.example/v1/api/user/me",
    ] {
        assert!(!test(s, ia()));
        assert!(!test(s, yt()));
        assert!(!test(s, Auth::Tor("example")));
    }
    assert!(!test(
        "https://www.youtube.com/",
        Auth::YouTube("k=x\r\nAuthorization: x")
    ));
}
