use crate::library::Res;
use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    path::Path,
    process::Command,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
    },
    System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    },
};
pub fn process(root: &Path) -> Option<u32> {
    let id = fs::read_to_string(root.join("JDownloader.pid"))
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if h.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
    }
    let actual = String::from_utf16_lossy(&path[..len as usize]);
    if actual.eq_ignore_ascii_case(&root.join("JDownloader2.exe").to_string_lossy()) {
        Some(id)
    } else {
        None
    }
}
pub fn launch(root: &Path) -> Res<String> {
    let exe = root.join("JDownloader2.exe");
    if !exe.is_file() {
        return Err("JDownloader 2 was not found in Local AppData.".into());
    }
    if let Some(pid) = process(root) {
        use windows_sys::Win32::{
            Foundation::{HWND, LPARAM},
            UI::WindowsAndMessaging::*,
        };
        struct Target {
            pid: u32,
            found: bool,
        }
        unsafe extern "system" fn find(hwnd: HWND, p: LPARAM) -> i32 {
            let t = &mut *(p as *mut Target);
            let mut id = 0;
            GetWindowThreadProcessId(hwnd, &mut id);
            if id != t.pid || IsWindowVisible(hwnd) == 0 || GetWindowTextLengthW(hwnd) == 0 {
                return 1;
            }
            let mut caption = [0u16; 256];
            let n = GetWindowTextW(hwnd, caption.as_mut_ptr(), 256);
            if !String::from_utf16_lossy(&caption[..n as usize])
                .to_lowercase()
                .contains("jdownloader")
            {
                return 1;
            }
            if IsIconic(hwnd) != 0 {
                ShowWindowAsync(hwnd, SW_RESTORE);
            }
            t.found = SetForegroundWindow(hwnd) != 0;
            0
        }
        let mut t = Target { pid, found: false };
        unsafe {
            EnumWindows(Some(find), (&mut t as *mut Target) as isize);
        }
        return Ok(if t.found {
            "JDownloader is open."
        } else {
            "JDownloader is running. Use its taskbar or tray icon to show it."
        }
        .into());
    }
    Command::new(exe)
        .current_dir(root)
        .spawn()
        .map_err(|_| "Could not launch JDownloader.".to_owned())?;
    Ok("Starting JDownloader with your usual settings…".into())
}
pub fn directory(folder: &str) -> bool {
    let b = folder.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
        && !folder[2..].contains([':', '<', '>', '"', '*', '?', '|'])
        && !folder.split(['\\', '/']).any(|s| s == "..")
}
fn peer_ok(socket: &TcpStream, id: u32) -> bool {
    let Ok(local) = socket.local_addr() else {
        return false;
    };
    let Ok(peer) = socket.peer_addr() else {
        return false;
    };
    if peer.ip() != Ipv4Addr::LOCALHOST || local.ip() != Ipv4Addr::LOCALHOST || peer.port() != 9666
    {
        return false;
    }
    // Check that the exact opposite end of this loopback socket belongs to the installed engine.
    let mut size = 0;
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            2,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        );
        if !(4..=16_777_216).contains(&size) {
            return false;
        }
        let mut buf = vec![0u32; (size as usize).div_ceil(4)];
        if GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
            2,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        ) != 0
        {
            return false;
        }
        let n = buf[0] as usize;
        if n * std::mem::size_of::<MIB_TCPROW_OWNER_PID>() + 4 > buf.len() * 4 {
            return false;
        }
        let list =
            std::slice::from_raw_parts(buf.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(), n);
        list.iter().any(|r| {
            r.dwOwningPid == id
                && r.dwLocalAddr.to_ne_bytes() == [127, 0, 0, 1]
                && r.dwRemoteAddr.to_ne_bytes() == [127, 0, 0, 1]
                && u16::from_be(r.dwLocalPort as u16) == peer.port()
                && u16::from_be(r.dwRemotePort as u16) == local.port()
                && r.dwState == 5
        })
    }
}
fn encode(s: &str) -> Res<(String, usize)> {
    if s.len() > 131072 {
        return Err("Paste a smaller batch of links.".into());
    }
    let mut links = Vec::new();
    for s in s.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let u = url::Url::parse(s)
            .map_err(|_| "Enter one complete HTTP or HTTPS address per line.".to_owned())?;
        if !matches!(u.scheme(), "http" | "https")
            || !u.has_host()
            || !u.username().is_empty()
            || u.password().is_some()
            || s.contains(char::is_whitespace)
        {
            return Err("Use HTTP or HTTPS links without embedded login data.".into());
        }
        if !links.contains(&s) {
            links.push(s)
        }
        if links.len() > 100 {
            return Err("Send up to 100 links at a time.".into());
        }
    }
    if links.is_empty() {
        return Err("Paste at least one link first.".into());
    }
    let data = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("urls", &links.join("\r\n"))
        .finish();
    Ok((data, links.len()))
}
fn post(mut stream: TcpStream, body: &str) -> Res<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(12)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));
    let unclear = || "Response unclear. Check JDownloader before sending again.".to_string();
    write!(stream,"POST /flash/add HTTP/1.1\r\nHost: 127.0.0.1:9666\r\nContent-Type: application/x-www-form-urlencoded\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).map_err(|_|unclear())?;
    let mut bytes = Vec::new();
    stream
        .take(65_536)
        .read_to_end(&mut bytes)
        .map_err(|_| unclear())?;
    let text = String::from_utf8_lossy(&bytes);
    let (h, b) = text.split_once("\r\n\r\n").ok_or_else(unclear)?;
    if !h.starts_with("HTTP/1.")
        || h.split_whitespace().nth(1) != Some("200")
        || !b.lines().any(|s| s.trim().eq_ignore_ascii_case("success"))
    {
        return Err(unclear());
    }
    Ok(())
}
pub fn verified_connection(root: &Path) -> Res<TcpStream> {
    let id = process(root).ok_or("Open JDownloader first.")?;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9666);
    let stream = TcpStream::connect_timeout(&addr.into(), Duration::from_secs(2))
        .map_err(|_| "Click’n’Load is unavailable. Use Add Links in JDownloader.".to_owned())?;
    if !peer_ok(&stream, id) || process(root) != Some(id) {
        return Err("Could not verify the local JDownloader endpoint. No links sent.".into());
    }
    Ok(stream)
}
pub fn add(root: &Path, s: &str) -> Res<String> {
    let (body, n) = encode(s)?;
    post(verified_connection(root)?, &body)?;
    Ok(format!(
        "Sent {n} link(s). Check LinkGrabber in JDownloader."
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates() {
        assert!(encode("file:///C:/test").is_err());
        assert!(encode("https://a:b@host.invalid/").is_err());
        assert!(encode("garbage").is_err());
        let (b, n) =
            encode("https://unit.invalid/a?b=1&x=3\nhttps://unit.invalid/a?b=1&x=3").unwrap();
        assert_eq!(n, 1);
        assert!(b.contains("%26x%3D3"));
        assert!(!directory(r"\\server\share"));
        assert!(directory(r"C:\My downloads"));
    }
    #[test]
    fn local_protocol() {
        use std::net::TcpListener;
        for response in ["success", "failed"] {
            let srv = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = srv.local_addr().unwrap();
            let task = std::thread::spawn(move || {
                let (mut socket, _) = srv.accept().unwrap();
                let mut b = [0; 512];
                let mut n = 0;
                while !b[..n].ends_with(b"urls=test") {
                    let m = socket.read(&mut b[n..]).unwrap();
                    assert!(m > 0);
                    n += m;
                }
                assert!(b.starts_with(b"POST /flash/add HTTP/1.1"));
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{response}\r\n"
                )
                .unwrap()
            });
            assert_eq!(
                post(TcpStream::connect(addr).unwrap(), "urls=test").is_ok(),
                response == "success"
            );
            task.join().unwrap()
        }
    }
}

// Only a canonical watch link goes to the existing Nightly Lean profile.
// Firefox and Member Backup handle sign-in independently.
pub fn watch_url(s: &str) -> Option<String> {
    let u = crate::transport::parse(s).ok()?;
    let id = crate::hosts::video(&u)?;
    Some(format!("https://www.youtube.com/watch?v={id}"))
}
pub fn firefox_video(s: &str) -> Res<String> {
    let url = watch_url(s).ok_or("Select a single YouTube video.")?;
    let program = Path::new(r"C:\Program Files\Firefox Nightly\firefox.exe");
    let profile = std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or("Missing profile folder.")?,
    )
    .join("Nightly Lean")
    .join("Profile");
    if !profile.join("prefs.js").is_file() || !program.is_file() {
        return Err(
            "Nightly Lean unavailable. Open the video in your usual Firefox profile.".into(),
        );
    }
    let has_member = profile
        .join("extensions")
        .join("member-backup-personal@local.invalid.xpi")
        .is_file();
    Command::new(program)
        .current_dir(program.parent().unwrap())
        .arg("-profile")
        .arg(profile)
        .arg("-new-tab")
        .arg(url)
        .spawn()
        .map_err(|_| "Could not launch Firefox Nightly.")?;
    Ok(if has_member{"In Firefox, open Member Backup and select “Use this tab’s YouTube login”. The JD Lean record stays here."}else{"Opening the video in Nightly Lean. Check the Member Backup extension in Firefox."}.into())
}
#[test]
fn firefox_gets_only_the_video_id() {
    let url = "https://www.youtube.com/watch?v=YE7VzlLtp-4";
    for address in [
        "https://youtu.be/YE7VzlLtp-4?t=15&extra=omit",
        "https://www.youtube.com/watch?list=whatever&v=YE7VzlLtp-4&other=omit",
        "https://m.youtube.com/shorts/YE7VzlLtp-4#fragment",
    ] {
        assert_eq!(watch_url(address).as_deref(), Some(url))
    }
    for address in [
        "https://youtube.com.other.example/watch?v=YE7VzlLtp-4",
        "file:///example",
        "https://example.test/x.mp4",
        "https://www.youtube.com/playlist?list=abcde",
    ] {
        assert!(watch_url(address).is_none())
    }
}
