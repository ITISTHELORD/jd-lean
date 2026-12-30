//! Capture only new clipboard changes while enabled. The queue receives links only.
//! A separate command handles an explicit Ctrl+V without enabling the watcher.
use crate::{hosts, transport, Desk};
use slint::ComponentHandle;
use std::{
    ptr::null_mut,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc,
    },
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{
        DataExchange::*,
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Threading::*,
    },
    UI::WindowsAndMessaging::*,
};

const MAX_UNITS: usize = 524_288;
const BATCH: usize = 500;

fn private_source(path: &str) -> bool {
    matches!(
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "1password.exe"
            | "keepass.exe"
            | "keepassxc.exe"
            | "bitwarden.exe"
            | "dashlane.exe"
            | "nordpass.exe"
            | "enpass.exe"
            | "proton pass.exe"
            | "keeperpasswordmanager.exe"
    )
}

fn scheme(s: &str) -> bool {
    s.get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        || s.get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
}

fn unwrapped(s: &str) -> &str {
    // Drop punctuation in prose. Count once so even a long suffix of
    // alternating unmatched brackets takes linear time to check.
    let mut extra = [0i32; 3];
    for c in s.bytes() {
        match c {
            b'(' => extra[0] -= 1,
            b')' => extra[0] += 1,
            b'[' => extra[1] -= 1,
            b']' => extra[1] += 1,
            b'{' => extra[2] -= 1,
            b'}' => extra[2] += 1,
            _ => {}
        }
    }
    let mut end = s.len();
    for c in s.bytes().rev() {
        let index = match c {
            b'.' | b',' | b';' | b':' | b'!' | b'?' => {
                end -= 1;
                continue;
            }
            b')' => 0,
            b']' => 1,
            b'}' => 2,
            _ => break,
        };
        if extra[index] <= 0 {
            break;
        }
        extra[index] -= 1;
        end -= 1;
    }
    &s[..end]
}

/// Text/markdown/URI-list extraction. Do not fetch a nested redirect or salvage
/// the public prefix of a rejected credential link. Never pass surrounding text on.
pub fn links(raw: &str) -> Vec<String> {
    links_bounded(raw, BATCH)
}
pub(crate) fn links_bounded(raw: &str, limit: usize) -> Vec<String> {
    let mut list = Vec::new();
    if raw.len() > 1_000_000 {
        return list;
    }
    let mut seen = std::collections::HashSet::new();
    let mut bytes = 0;
    for part in raw.split(|c: char| {
        c.is_whitespace() || matches!(c, '<' | '>' | '"' | '‘' | '’' | '“' | '”' | '`' | '|')
    }) {
        let mut start = None;
        for (i, c) in part
            .char_indices()
            .chain(std::iter::once((part.len(), '\0')))
        {
            if let Some(a) = start {
                if c == '\0' || (matches!(c, ',' | ';') && scheme(&part[i + 1..])) {
                    let token = &part[a..i];
                    if token.len() <= 8192 {
                        let clean = unwrapped(token.trim_end_matches('\''));
                        let split = if clean.contains("&amp;") {
                            clean.replace("&amp;", "&")
                        } else {
                            clean.to_string()
                        };
                        if let Some(url) = address(&split) {
                            if !seen.contains(&url) {
                                if bytes + url.len() + 1 > 1_000_000 {
                                    return list;
                                }
                                bytes += url.len() + 1;
                                seen.insert(url.clone());
                                list.push(url);
                                if list.len() == limit {
                                    return list;
                                }
                            }
                        }
                    }
                    start = None;
                }
            } else if (c == 'h' || c == 'H')
                && (i == 0
                    || matches!(
                        part.as_bytes()[i - 1],
                        b'(' | b'[' | b'{' | b'\'' | b',' | b';' | b':' | b'='
                    ))
                && scheme(&part[i..])
            {
                // In an assignment, accept href= but never parse an arbitrary secret=URL.
                if i == 0
                    || part.as_bytes()[i - 1] != b'='
                    || part[..i].eq_ignore_ascii_case("href=")
                {
                    start = Some(i);
                }
            }
        }
    }
    list
}

pub fn address(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() > 8192
        || s.contains(char::is_whitespace)
        || s.contains(char::is_control)
        || s.contains('\\')
        || !matches!(
            s.split_once("://")?.0.to_ascii_lowercase().as_str(),
            "http" | "https"
        )
    {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    // Only the exact pCloud public-link route is allowed to use a code.
    // Keep rejecting OAuth callbacks, extra labels and embedded credentials.
    if crate::pcloud::share(&u).is_some() {
        return Some(u.into());
    }
    let host = u.host_str()?.trim_end_matches('.');
    if transport::local(&u)
        || host == "jdlean.invalid"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query_pairs().any(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "key"
                    | "client_secret"
                    | "pass"
                    | "pwd"
                    | "sessionid"
                    | "session_id"
                    | "jwt"
                    | "sso"
                    | "oauth_token"
                    | "x-goog-signature"
                    | "x-auth-token"
                    | "ticket"
                    | "apikey"
                    | "api_key"
                    | "access_token"
                    | "id_token"
                    | "password"
                    | "auth"
                    | "authorization"
                    | "token"
                    | "session"
                    | "code"
                    | "secret"
                    | "refresh_token"
                    | "x-amz-credential"
                    | "x-amz-signature"
                    | "signature"
                    | "sig"
            )
        })
        || u.fragment().is_some_and(|s| {
            let s = percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .to_ascii_lowercase();
            ["token=", "password=", "secret=", "code=", "session="]
                .iter()
                .any(|k| s.contains(k))
        })
    {
        return None;
    }
    // Different share links to the same single video should not become
    // separate downloads. Retain playlist URLs for the album resolver.
    if !u.query_pairs().any(|(k, _)| k == "list") {
        if let Some(id) = hosts::video(&u) {
            return Some(format!("https://www.youtube.com/watch?v={id}"));
        }
    }
    let canonical = hosts::canonical(s)?;
    (canonical.len() <= 8192).then_some(canonical)
}
unsafe fn secret_owner() -> bool {
    let hwnd = GetClipboardOwner();
    if hwnd.is_null() {
        return false;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return false;
    }
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return false;
    }
    let mut buf = [0u16; 2048];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(h);
    ok != 0 && private_source(&String::from_utf16_lossy(&buf[..len as usize]))
}
struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}
unsafe fn registered(name: &str) -> u32 {
    let w: Vec<u16> = name.encode_utf16().chain([0]).collect();
    RegisterClipboardFormatW(w.as_ptr())
}
unsafe fn opted_out() -> bool {
    for name in [
        "ExcludeClipboardContentFromMonitorProcessing",
        "Clipboard Viewer Ignore",
        "application/x-keepassxc",
        "application/x-kde-passwordManagerHint",
        "org.nspasteboard.ConcealedType",
    ] {
        let id = registered(name);
        if id == 0 || IsClipboardFormatAvailable(id) != 0 {
            return true;
        }
    }
    let history = registered("CanIncludeInClipboardHistory");
    if history == 0 {
        return true;
    }
    if IsClipboardFormatAvailable(history) != 0 {
        let h = GetClipboardData(history);
        if h.is_null() || GlobalSize(h) < 4 {
            return true;
        }
        let data = GlobalLock(h) as *const u32;
        if data.is_null() {
            return true;
        }
        let private = data.read_unaligned() == 0;
        GlobalUnlock(h);
        if private {
            return true;
        }
    }
    secret_owner()
}
unsafe fn unicode(format: u32) -> Option<String> {
    if format == 0 || IsClipboardFormatAvailable(format) == 0 {
        return None;
    }
    let h = GetClipboardData(format);
    if h.is_null() {
        return None;
    }
    let n = GlobalSize(h) / 2;
    if !(9..=MAX_UNITS).contains(&n) {
        return None;
    }
    let ptr = GlobalLock(h) as *const u16;
    if ptr.is_null() {
        return None;
    }
    let data = std::slice::from_raw_parts(ptr, n);
    let s = data
        .iter()
        .position(|&x| x == 0)
        .and_then(|i| String::from_utf16(&data[..i]).ok());
    GlobalUnlock(h);
    s
}
unsafe fn changed() -> Option<String> {
    for attempt in 0..8 {
        if OpenClipboard(null_mut()) != 0 {
            let (plain, url, moz) = {
                let _guard = Open;
                if opted_out() {
                    return None;
                }
                (
                    unicode(13),
                    unicode(registered("UniformResourceLocatorW")),
                    unicode(registered("text/x-moz-url")),
                )
            };
            // Some browsers put the caption in plain text and the link in a
            // separate format. Never ingest a second URL from a page title.
            if let Some(raw) = plain.filter(|v| v.as_bytes().windows(3).any(|s| s == b"://")) {
                let urls = links(&raw);
                return (!urls.is_empty()).then(|| urls.join("\n"));
            }
            return url.or(moz).and_then(|v| v.lines().next().and_then(address));
        }
        if attempt < 7 {
            std::thread::sleep(std::time::Duration::from_millis(12 + attempt * 4));
        }
    }
    None
}

pub fn paste(w: &Desk) {
    let weak = w.as_weak();
    let _ = std::thread::Builder::new()
        .name("Paste links".into())
        .spawn(move || {
            let text = unsafe { changed() }.unwrap_or_default();
            let _ = weak.upgrade_in_event_loop(move |w| w.invoke_pasted(text.as_str().into()));
        });
}
// Generation guard prevents an already queued event from surviving Off -> On or account entry.
#[derive(Clone, Default)]
pub struct Switch(Arc<AtomicU64>);
impl Switch {
    pub fn set(&self, on: bool) {
        let _ = self
            .0
            .try_update(SeqCst, SeqCst, |old| Some(((old + 2) & !1) | u64::from(on)));
    }
    pub fn start(&self, w: &Desk) -> bool {
        let weak = w.as_weak();
        let state = self.0.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        if std::thread::Builder::new()
            .name("LinkGrabber events".into())
            .spawn(move || unsafe {
                let class: Vec<_> = "STATIC\0".encode_utf16().collect();
                let hwnd = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    null_mut(),
                    null_mut(),
                    std::ptr::null(),
                );
                if hwnd.is_null() || AddClipboardFormatListener(hwnd) == 0 {
                    let _ = tx.send(false);
                    return;
                }
                let mut last = GetClipboardSequenceNumber();
                if tx.send(true).is_err() {
                    return;
                }
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    if msg.message == WM_CLIPBOARDUPDATE {
                        let seq = GetClipboardSequenceNumber();
                        if seq != 0 && seq == last {
                            continue;
                        }
                        last = seq;
                        let stamp = state.load(SeqCst);
                        if stamp & 1 == 0 {
                            continue;
                        }
                        if let Some(url) = changed() {
                            let guard = state.clone();
                            if weak
                                .upgrade_in_event_loop(move |w| {
                                    if guard.load(SeqCst) == stamp {
                                        w.invoke_collected(url.as_str().into());
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    } else {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                RemoveClipboardFormatListener(hwnd);
                DestroyWindow(hwnd);
            })
            .is_err()
        {
            return false;
        }
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(false)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copied_link_sets_are_bounded_and_deduplicated() {
        let txt="à [File](https://example.test/a_(b)) and <https://example.test/x>. https://example.test/x\nHTTP://example.test/y,https://example.test/z";
        assert_eq!(
            links(txt),
            [
                "https://example.test/a_(b)",
                "https://example.test/x",
                "http://example.test/y",
                "https://example.test/z"
            ]
        );
        let big = (0..650)
            .map(|k| format!("https://example.test/{k}\n"))
            .collect::<String>();
        assert_eq!(links(&big).len(), BATCH);
        assert!(links(&"a".repeat(1_000_001)).is_empty());
    }
    #[test]
    fn share_urls_coalesce_and_tricky_tails_are_bounded() {
        assert_eq!(
            links("https://youtu.be/YE7VzlLtp-4?si=abc https://youtube.com/watch?v=YE7VzlLtp-4"),
            ["https://www.youtube.com/watch?v=YE7VzlLtp-4"]
        );
        assert_eq!(
            unwrapped(&format!("https://files.test/v(a){}", ")]}".repeat(2200))),
            "https://files.test/v(a)"
        );
    }
    #[test]
    fn collect_only_eligible_addresses() {
        assert!(private_source(r"C:\Program Files\KeePassXC.exe"));
        assert!(!private_source("notepad.exe") && !private_source("firefox.exe"));
        let txt="https://site.test/a?token=redacted&x=https://other.test/x\nhttps://127.0.0.1/a\nhttps://site.test/#code=fake\nhttps://me:auth@foo.test/f\nhttps://foo.test/b?quality=hd&amp;id=4";
        assert_eq!(links(txt), ["https://foo.test/b?quality=hd&id=4"]);
        assert!(links("unrelated private text").is_empty());
        assert_eq!(
            links("https://mega.nz/file/AbC#x_y-z"),
            ["https://mega.nz/file/AbC#x_y-z"]
        );
    }
    #[test]
    fn untrusted_copies() {
        for s in [
            "hello",
            "text https://site.test/a",
            "https://site.test/x\nhttps://site.test/y",
            "file:///c:/abc",
            "javascript:alert(0)",
            "https://a:b@gofile.io/",
            "http://127.0.0.1/",
            "http://[::1]/",
            "https://jdlean.invalid/tor/1",
            "https://test.site/?%74oken=abc",
            "https://test.site/#access_token=x",
            "https://test.site/?code=abc",
        ] {
            assert!(address(s).is_none())
        }
        assert_eq!(
            address("https://mega.nz/file/a#b").unwrap(),
            "https://mega.nz/file/a#b"
        );
        assert_eq!(
            address("https://gofile.io/#file=abcdef").unwrap(),
            "https://gofile.io/d/abcdef"
        );
        assert_eq!(
            address(" https://test.site/a.zip#xyz ").unwrap(),
            "https://test.site/a.zip"
        );
    }
}
