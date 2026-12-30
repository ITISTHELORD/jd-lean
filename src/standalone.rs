//! Standalone readiness checks. This file never opens a saved link or a
//! browser profile and never launches a tool. Hashing stays off the UI thread.
use crate::{hosts, reveal, transfer};
use std::path::Path;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Checks {
    pub(crate) media: bool,
    pub(crate) ffmpeg: bool,
    pub(crate) node: bool,
    pub(crate) explorer: bool,
    downloads: bool,
    links: bool,
}
impl Checks {
    pub(crate) fn read(dir: &Path) -> Self {
        let present = |name: &str| {
            dir.join(name)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
        };
        Self {
            media: hosts::video_command().is_ok(),
            ffmpeg: transfer::verified_mux().is_ok(),
            node: Path::new(hosts::NODE).is_file(),
            explorer: reveal::has_companion(),
            downloads: present("downloads.dat"),
            links: present("collected.dat"),
        }
    }
    pub(crate) fn example() -> Self {
        Self {
            media: true,
            ffmpeg: true,
            node: true,
            explorer: true,
            downloads: true,
            links: true,
        }
    }
    pub(crate) fn rows(&self) -> [(&'static str, &'static str, &'static str, bool); 8] {
        let state = |ok| if ok { "Verified" } else { "Check files" };
        let present = |ok| if ok { "Found" } else { "Missing" };
        [
            ("Rust engine","Built in","HTTP transfers, LinkGrabber and the native handlers run without Java.",true),
            ("Video helper",state(self.media),if self.media{"The bundled yt-dlp file matches this build. YouTube and other media links can use it."}else{"Keep the matching media-tools folder next to JD Lean.exe for YouTube and other media sites."},self.media),
            ("FFmpeg",state(self.ffmpeg),if self.ffmpeg{"The installed file matches. Separate video and audio tracks can be combined."}else{r"Some formats need this build’s matching C:\ffmpeg\bin\ffmpeg.exe. Choose a combined track otherwise."},self.ffmpeg),
            ("Node.js",present(self.node),if self.node{"The configured Node.js executable is present. The video helper can use it."}else{"Optional JavaScript runtime missing. Some public video formats may be unavailable."},self.node),
            ("Open folder",if self.explorer{"Native"}else{"Windows"},if self.explorer{"Verified Explorer Native. Windows Explorer is the fallback."}else{"Using Windows Explorer. The optional Explorer Native companion was missing or changed."},true),
            ("Saved downloads",present(self.downloads),"Protected Downloads copy. Use Saved lists to check readability and count the links.",self.downloads),
            ("Saved links",present(self.links),"Protected LinkGrabber copy. These entries are separate from newly copied links.",self.links),
            ("Accounts","Manual","Sign in through Accounts per provider. JDownloader profiles and plugin settings are separate.",false),
        ]
    }
    pub(crate) fn summary(&self) -> String {
        let tools = usize::from(self.media) + usize::from(self.ffmpeg) + usize::from(self.node);
        let lists = usize::from(self.downloads) + usize::from(self.links);
        format!("{tools}/3 media tools detected   ·   {lists}/2 local copies present   ·   Accounts and live site access unchecked")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_missing_optional_component_is_never_displayed_as_verified() {
        let mut c = Checks::example();
        c.explorer = false;
        c.media = false;
        c.links = false;
        assert_eq!(c.rows()[1].1, "Check files");
        assert_eq!(c.rows()[4].1, "Windows");
        assert_eq!(c.rows()[6].1, "Missing");
        assert!(c.summary().contains("2/3") && c.summary().contains("1/2"));
        assert!(!c.rows()[7].3);
    }
}
