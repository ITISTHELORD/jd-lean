//! Render counts on the UI thread, read/decode saved lists only in a worker.
use crate::{
    library::count,
    support::{self, Audit, Mode},
    Desk, SupportRow,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn render(w: &Desk, saved: Option<&Audit>) {
    let all = w.get_support_tab() == 0;
    let review = w.get_support_tab() == 2;
    let catalog = if all {
        support::catalog()
    } else {
        Audit::default()
    };
    let data = if all {
        &catalog
    } else {
        saved.unwrap_or(&catalog)
    };
    let term = w.get_support_search().to_lowercase();
    let domain = if all {
        crate::site_index::label(term.trim())
    } else {
        None
    };
    let alias = domain.and_then(crate::site_index::family);
    let brand = if all {
        match term.trim().trim_start_matches("www.") {
            "gofile.io" => Some("GoFile"),
            "mega.nz" | "mega.co.nz" => Some("MEGA"),
            "youtube.com" | "youtu.be" => Some("YouTube"),
            "archive.org" => Some("Internet Archive"),
            "drive.google.com" => Some("Google Drive"),
            "torbox.app" => Some("TorBox"),
            "filester.me" => Some("Filester"),
            "pixeldrain.com" => Some("Pixeldrain"),
            "pcloud.link" | "u.pcloud.link" | "e.pcloud.link" => Some("pCloud"),
            "github.com" => Some("GitHub"),
            "gitlab.com" => Some("GitLab"),
            "huggingface.co" => Some("Hugging Face"),
            "filebin.net" => Some("Filebin"),
            "docs.google.com" => Some("Google Docs"),
            "onedrive.live.com" => Some("OneDrive"),
            v if crate::hosts::bunkr(v) => Some("Bunkr"),
            _ => None,
        }
    } else {
        None
    };
    let alias = brand.or(alias);
    let mut matched = data
        .rows
        .iter()
        .filter(|(r, _)| {
            (!review || matches!(r.mode, Mode::Review | Mode::Missing))
                && (term.is_empty()
                    || alias == Some(r.service)
                    || domain.is_some_and(|v| {
                        v.split_once('.')
                            .is_some_and(|(stem, _)| stem.eq_ignore_ascii_case(r.service))
                    })
                    || r.service.to_lowercase().contains(term.trim())
                    || r.mode.label().to_lowercase().contains(term.trim()))
        })
        .collect::<Vec<_>>();
    if matched.is_empty() && domain.is_some() {
        matched.extend(
            data.rows
                .iter()
                .filter(|(r, _)| r.service == "Reference sites"),
        );
    }
    if all {
        matched.sort_by_key(|(r, _)| r.service.to_ascii_lowercase())
    } else {
        matched.sort_by_key(|(_, n)| std::cmp::Reverse(n[0] + n[1]))
    }
    w.set_support_error(!all && data.read[0] != data.read[1]);
    let msg = if all {
        if domain.is_some() || brand.is_some() {
            "Local domain match only. The full link determines which actions are available.".into()
        } else {
            format!("{} methods   ·   {} domain names searchable offline   ·   Check saved lists to compare your copies.",matched.len(),count(crate::site_index::size()))
        }
    } else if saved.is_none() {
        String::from("No check yet. Your active download queue is excluded.")
    } else if !data.read[0] {
        format!(
            "Downloads copy unavailable. LinkGrabber only    ·    {}",
            count(data.rows.values().map(|n| n[1]).sum())
        )
    } else if !data.read[1] {
        format!(
            "LinkGrabber copy unavailable. Downloads only    ·    {}",
            count(data.rows.values().map(|n| n[0]).sum())
        )
    } else if review {
        format!(
            "{} entries need review. Add a fresh share or direct link for missing addresses.",
            count(matched.iter().map(|(_, n)| n[0] + n[1]).sum())
        )
    } else {
        data.summary()
    };
    w.set_support_stats(msg.into());
    let rows = matched
        .into_iter()
        .map(|(r, n)| SupportRow {
            query: r.filter().into(),
            service: r.service.into(),
            method: r.mode.label().into(),
            code: r.mode as i32,
            details: r.detail().into(),
            downloads: if data.read[0] {
                count(n[0]).into()
            } else {
                "—".into()
            },
            collected: if data.read[1] {
                count(n[1]).into()
            } else {
                "—".into()
            },
        })
        .collect::<Vec<_>>();
    w.set_support_rows(ModelRc::new(VecModel::from(rows)));
}
fn show_sites(w: &Desk, sites: &[crate::hostlist::Host]) {
    let term = w.get_support_search().to_lowercase();
    let mut available = 0usize;
    let rows = sites
        .iter()
        .filter(|h| h.hit(term.trim()))
        .map(|h| {
            available += usize::from(h.online);
            SupportRow {
                service: h.name.as_str().into(),
                method: if h.online { "Online" } else { "Offline" }.into(),
                code: if h.online { 0 } else { 4 },
                details: format!("{}   ·   {}", h.kind, h.domains).into(),
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    w.set_support_error(false);
    w.set_support_stats(if sites.is_empty() {
        "Click Get site list to check TorBox. Your links and search stay on this PC.".into()
    } else {
        format!(
            "{} shown   ·   {available} reported online   ·   Search by name, domain or status.",
            rows.len()
        )
        .into()
    });
    w.set_support_rows(ModelRc::new(VecModel::from(rows)));
}
fn show_checks(w: &Desk, status: Option<crate::standalone::Checks>) {
    let query = w.get_support_search().to_ascii_lowercase();
    let rows = status
        .into_iter()
        .flat_map(|s| s.rows())
        .filter(|(label, method, _, _)| {
            label.to_ascii_lowercase().contains(query.trim())
                || method.to_ascii_lowercase().contains(query.trim())
        })
        .map(|(label, method, details, ok)| SupportRow {
            service: label.into(),
            method: method.into(),
            code: if ok { 0 } else { 4 },
            details: details.into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    w.set_support_stats(status.map_or_else(
        || "Check installed files and bundled tools. No program is launched.".into(),
        |s| s.summary().into(),
    ));
    w.set_support_rows(ModelRc::new(VecModel::from(rows)));
    w.set_support_error(false);
}
pub(crate) fn bind(w: &Desk, dir: PathBuf, demo: bool) {
    let checks: Arc<Mutex<Option<crate::standalone::Checks>>> = Arc::default();
    let sites: Arc<Mutex<Vec<crate::hostlist::Host>>> = Arc::default();
    let state: Arc<Mutex<Option<Audit>>> = Arc::default();
    let weak = w.as_weak();
    w.on_plugin_action(move |action| {
        let Some(w) = weak.upgrade() else { return };
        if w.get_support_busy() {
            return;
        }
        match action.as_str() {
            "setup" => {
                w.set_support_tab(4);
                w.set_support_search("".into());
            }
            "check-tools" if w.get_support_tab() == 4 => {
                let check = checks.clone();
                let dir = dir.clone();
                let weak = w.as_weak();
                if demo {
                    let data = Some(crate::standalone::Checks::example());
                    *check.lock().unwrap() = data;
                    show_checks(&w, data);
                    return;
                }
                w.set_support_busy(true);
                w.set_support_error(false);
                w.set_support_stats("Checking media tools and local copies…".into());
                w.set_support_rows(Default::default());
                std::thread::spawn(move || {
                    let result =
                        std::panic::catch_unwind(|| crate::standalone::Checks::read(&dir)).ok();
                    let _ = weak.upgrade_in_event_loop(move |w| {
                        w.set_support_busy(false);
                        *check.lock().unwrap_or_else(|e| e.into_inner()) = result;
                        if let Some(data) = result {
                            show_checks(&w, Some(data));
                        } else {
                            w.set_support_error(true);
                            w.set_support_stats("Could not check the local installation.".into());
                        }
                    });
                });
                return;
            }
            "sites" => {
                w.set_support_tab(3);
                w.set_support_search("".into());
            }
            "fetch" if w.get_support_tab() == 3 => {
                let weak = w.as_weak();
                let sites = sites.clone();
                if demo {
                    let data = crate::hostlist::example();
                    show_sites(&w, &data);
                    *sites.lock().unwrap() = data;
                    return;
                }
                w.set_support_busy(true);
                w.set_support_error(false);
                w.set_support_stats("Requesting the public TorBox directory…".into());
                w.set_support_rows(Default::default());
                std::thread::spawn(move || {
                    let result = std::panic::catch_unwind(crate::hostlist::fetch)
                        .unwrap_or_else(|_| Err("The site list could not be loaded.".into()));
                    let _ = weak.upgrade_in_event_loop(move |w| {
                        w.set_support_busy(false);
                        let mut lock = sites.lock().unwrap_or_else(|e| e.into_inner());
                        match result {
                            Ok(data) => {
                                *lock = data;
                                show_sites(&w, &lock);
                            }
                            Err(e) => {
                                lock.clear();
                                w.set_support_error(true);
                                w.set_support_stats(e.into());
                                w.set_support_rows(Default::default());
                            }
                        }
                    });
                });
                return;
            }
            "audit" if !w.get_support_busy() => {
                let weak = w.as_weak();
                let state = state.clone();
                let dir = dir.clone();
                w.set_support_tab(1);
                w.set_support_search("".into());
                w.set_support_error(false);
                if demo {
                    let data = Audit::example();
                    render(&w, Some(&data));
                    *state.lock().unwrap() = Some(data);
                    w.set_support_ready(true);
                    return;
                }
                w.set_support_busy(true);
                w.set_support_stats("Checking saved copies locally…".into());
                w.set_support_rows(Default::default());
                std::thread::spawn(move || {
                    let result = std::panic::catch_unwind(|| support::audit(&dir))
                        .unwrap_or_else(|_| Err("Could not read the saved copies.".into()));
                    let _ = weak.upgrade_in_event_loop(move |w| {
                        w.set_support_busy(false);
                        let mut lock = state.lock().unwrap_or_else(|e| e.into_inner());
                        match result {
                            Ok(data) => {
                                *lock = Some(data);
                                w.set_support_ready(true);
                                render(&w, lock.as_ref());
                            }
                            Err(e) => {
                                *lock = None;
                                w.set_support_ready(false);
                                w.set_support_error(true);
                                w.set_support_stats(e.into());
                                w.set_support_rows(Default::default());
                            }
                        }
                    });
                });
                return;
            }
            "all" => w.set_support_tab(0),
            "saved" => w.set_support_tab(1),
            "review" => w.set_support_tab(2),
            _ => {}
        }
        if w.get_support_tab() == 4 {
            show_checks(&w, *checks.lock().unwrap_or_else(|e| e.into_inner()));
            return;
        }
        if w.get_support_tab() == 3 {
            let hosts = sites.lock().unwrap_or_else(|e| e.into_inner());
            show_sites(&w, &hosts);
            return;
        }
        let lock = state.lock().unwrap_or_else(|e| e.into_inner());
        render(&w, lock.as_ref());
    });
}
