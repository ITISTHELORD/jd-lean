#![windows_subsystem = "windows"]
mod accounts;
mod actions;
mod album;
mod archive;
mod checks;
mod clipboard;
mod clips;
mod dash;
mod directory;
mod engine;
mod expand;
mod families;
mod filehosts;
mod filester;
mod galleries;
mod gofile;
mod hls;
mod hostlist;
mod hosts;
mod isobmff;
mod library;
mod list_input;
mod manifests;
mod megacloud;
mod names;
mod native;
mod pane;
mod panel;
mod pcloud;
mod pixeldrain;
mod plugins;
#[cfg(test)]
mod provider_fixture;
mod providers;
mod public;
mod public_pages;
mod queue;
mod repositories;
mod reveal;
mod rules;
mod services;
mod shares;
mod shortlinks;
mod site_index;
mod standalone;
mod storage;
mod support;
mod text_links;
mod transfer;
mod transport;
mod types;
mod vault;
mod web_listing;
mod youtube_list;
use library::{count, size, Library, Res};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode};
use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};
slint::include_modules!();

struct Results {
    data: Rc<Library>,
    ids: Vec<usize>,
}
impl Model for Results {
    type Data = Row;
    fn row_count(&self) -> usize {
        self.ids.len()
    }
    fn row_data(&self, i: usize) -> Option<Row> {
        let e = self.data.entries.get(*self.ids.get(i)?)?;
        let day = chrono::DateTime::from_timestamp_millis(e.created)
            .filter(|_| e.created > 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%d %b %Y")
                    .to_string()
            })
            .unwrap_or_default();
        let ext = e
            .name
            .rsplit_once('.')
            .map(|x| x.1)
            .filter(|s| {
                !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or("file")
            .to_ascii_uppercase();
        Some(Row {
            title: e.name.as_str().into(),
            group: self.data.groups[e.pkg].title.as_str().into(),
            host: e.host.as_str().into(),
            size: size(e.size).into(),
            state: e.label.as_str().into(),
            code: e.bucket() as i32,
            ext: ext.into(),
            day: day.into(),
        })
    }
    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
#[derive(Default)]
struct State {
    pane: pane::Pane,
    data: Rc<Library>,
    view: Option<Rc<Results>>,
    sort: i32,
    group: Option<usize>,
    choice: Option<usize>,
}
impl State {
    fn select(&mut self, w: &Desk, i: i32) {
        let key = self
            .view
            .as_ref()
            .and_then(|v| v.ids.get(i as usize))
            .copied();
        self.choice = key;
        w.set_selected(if key.is_some() { i } else { -1 });
        w.set_can_open(false);
        if let Some(ix) = key {
            let e = &self.data.entries[ix];
            let group = &self.data.groups[e.pkg];
            w.set_picked(e.name.as_str().into());
            let s = if e.kind == library::Kind::Partial {
                format!("{} of {}", size(e.done), size(e.size))
            } else {
                size(e.size)
            };
            let place = if engine::directory(&group.folder) {
                group.folder.as_str()
            } else {
                "JDownloader chooses the folder"
            };
            w.set_subtitle(
                format!(
                    "{}{}   ·   {}   ·   {} in package   ·   {}",
                    self.data
                        .routes
                        .get(ix)
                        .map(|r| format!("{} · {}   ·   ", r.service, r.mode.label()))
                        .unwrap_or_default(),
                    e.label,
                    s,
                    count(group.files),
                    place
                )
                .into(),
            );
            w.set_can_open(engine::directory(&group.folder));
        } else {
            w.set_picked("Select a file for details".into());
            w.set_subtitle("Select saved links to copy them to LinkGrabber or Downloads.".into());
        }
    }
    fn destination(&self) -> Res<reveal::Destination> {
        let view = self.view.as_ref().ok_or("Select a saved package first.")?;
        reveal::destination(self.pane.selection.iter().map(|&row| {
            let entry = &self.data.entries[view.ids[row]];
            (
                self.data.groups[entry.pkg].folder.as_str(),
                entry.name.as_str(),
                entry.kind == library::Kind::Done,
            )
        }))
    }
    fn details(&mut self, w: &Desk) {
        let n = self.pane.selection.len();
        let selected = self.pane.selection.iter().min().map_or(-1, |i| *i as i32);
        self.select(w, selected);
        if n > 1 {
            let bytes = self
                .view
                .iter()
                .flat_map(|v| {
                    self.pane
                        .selection
                        .iter()
                        .map(|i| self.data.entries[v.ids[*i]].size.max(0))
                })
                .fold(0i64, i64::saturating_add);
            w.set_picked(
                format!(
                    "{} files selected    ·    {} known size",
                    count(n),
                    size(bytes)
                )
                .into(),
            );
            w.set_subtitle(
                "Copy paused adds files to LinkGrabber or Downloads without starting them.".into(),
            );
            w.set_can_open(self.destination().is_ok());
        }
    }
    fn refresh(&mut self, w: &Desk) {
        let d = &self.data;
        let c = d.counts;
        w.set_everything(count(c[0]).into());
        w.set_success(count(c[1]).into());
        w.set_pending(count(c[2]).into());
        w.set_issues(count(c[3]).into());
        w.set_disabled_count(count(c[4]).into());
        w.set_caption(
            format!(
                "{} files   ·   {} packages   ·   Saved list",
                count(c[0]),
                count(d.groups.len())
            )
            .into(),
        );
        let stamp = d
            .modified
            .map(|m| {
                chrono::DateTime::<chrono::Local>::from(m)
                    .format("%d %b %Y, %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        w.set_snapshot(if d.local{format!("Protected local copy    ·    {stamp}    ·    Independent of JDownloader").into()}else if stamp.is_empty(){"No snapshot loaded".into()}else{format!("{}  {}    ·    Refresh to read saved changes. Transfer status may lag behind JDownloader.",if d.fallback{"Earlier snapshot"}else{"Saved"},stamp).into()});
        let mut ids = d.filter(&w.get_query(), w.get_current(), self.group, self.sort);
        w.set_sort_by(self.sort);
        let mut filters = types::Filters::new(w);
        ids.retain(|i| {
            let e = &d.entries[*i];
            filters.keep(e.category, &e.name, &e.host)
        });
        filters.show(w);
        let title = if let Some(g) = self.group {
            format!("{}   ·   {}", count(ids.len()), d.groups[g].title)
        } else {
            format!("File   /   Host     ·     {}", count(ids.len()))
        };
        w.set_result(title.into());
        w.set_grouped(self.group.is_some());
        let prior = self.view.as_ref().filter(|v| Rc::ptr_eq(&v.data, d));
        let opened = prior.and_then(|v| {
            self.pane.opened.and_then(|i| {
                self.pane
                    .groups
                    .get(i)?
                    .first()
                    .map(|&k| d.entries[v.ids[k]].pkg)
            })
        });
        let marked: std::collections::HashSet<_> = prior
            .into_iter()
            .flat_map(|v| {
                self.pane
                    .selection
                    .iter()
                    .filter_map(|&i| v.ids.get(i).copied())
            })
            .collect();
        let view = Rc::new(Results {
            data: d.clone(),
            ids,
        });
        w.set_rows(ModelRc::from(view.clone()));
        self.pane.reset(w);
        self.pane.rebuild(
            w,
            view.ids.iter().map(|&i| {
                let e = &d.entries[i];
                (
                    e.pkg,
                    d.groups[e.pkg].title.as_str(),
                    e.host.as_str(),
                    e.size,
                    e.bucket(),
                )
            }),
            true,
        );
        if let Some(pkg) = opened {
            let gi = self
                .pane
                .groups
                .iter()
                .position(|g| d.entries[view.ids[g[0]]].pkg == pkg);
            self.pane.open(w, gi);
        }
        self.pane.selection = view
            .ids
            .iter()
            .enumerate()
            .filter_map(|(i, k)| marked.contains(k).then_some(i))
            .collect();
        self.pane.paint(w);
        self.view = Some(view);
        w.invoke_top();
        self.details(w);
    }
    fn reset(&mut self, w: &Desk) {
        self.pane.reset(w);
        w.set_current(0);
        types::reset(w);
        w.set_query("".into());
        self.group = None;
        self.refresh(w);
    }
}
enum Msg {
    Copy(Res<(Vec<hosts::Seed>, usize)>, bool),
    Read(bool, bool, Res<Library>),
    Sent(Res<String>),
    Kept(Res<String>),
}
fn load(w: &Desk, cfg: PathBuf, grab: bool, fresh: bool, local: bool, tx: mpsc::Sender<Msg>) {
    if w.get_loading() {
        return;
    }
    w.set_loading(true);
    w.set_banner("Reading saved list…".into());
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| {
            let dir = library::local_dir(&cfg);
            if local {
                library::read_local(&dir, grab)
            } else {
                library::load(&cfg, grab)
                    .or_else(|e| library::read_local(&dir, grab).map_err(|_| e))
            }
        })
        .unwrap_or_else(|_| Err("Could not read the saved list.".into()));
        let _ = tx.send(Msg::Read(grab, fresh, result));
    });
}
fn report(w: &Desk, r: Res<String>) {
    let s = r.unwrap_or_else(|e| e);
    if w.get_adding() {
        w.set_add_info(s.into())
    } else {
        w.set_banner(s.into())
    }
}
fn timing(cfg: &Path) {
    let mut report = String::new();
    for grab in [false, true] {
        let start = Instant::now();
        let Ok(lib) = library::read_local(&library::local_dir(cfg), grab) else {
            panic!("No snapshot")
        };
        let load = start.elapsed().as_micros();
        let mut times = Vec::new();
        for i in 0..120 {
            let q = match i % 5 {
                0 => "zip",
                1 => "mp4",
                2 => "rar",
                3 => "zzzznomatch",
                _ => "",
            };
            let now = Instant::now();
            let view = lib.filter(q, 0, None, 0);
            std::hint::black_box(&view);
            times.push(now.elapsed().as_micros());
        }
        times.sort_unstable();
        report += &format!(
            "{grab},{},{},{},{},{},{},{},{},{},{}\n",
            lib.version,
            lib.counts[0],
            lib.groups.len(),
            lib.counts[1],
            lib.counts[2],
            lib.counts[3],
            lib.counts[4],
            load,
            times[60],
            times[113]
        );
    }
    fs::write("timing.csv", report).unwrap()
}
fn capture(w: &Desk) {
    let pic = w.window().take_snapshot().unwrap();
    let f = fs::File::create(if w.get_support_open() {
        if w.get_support_tab() == 4 {
            "Standalone checks.png"
        } else if w.get_support_tab() == 3 {
            "TorBox sites.png"
        } else if w.get_support_tab() == 0 {
            "Plugins.png"
        } else if w.get_support_tab() == 1 {
            "Plugin audit.png"
        } else {
            "Plugin review.png"
        }
    } else if w.get_collecting() && w.get_can_expand() {
        "Expand preview.png"
    } else if w.get_actions_open() {
        if !w.get_transfers() {
            "Saved menu.png"
        } else if w.get_split_mode() {
            "Split menu.png"
        } else {
            "File menu.png"
        }
    } else if w.get_split_mode() {
        "Split preview.png"
    } else if w.get_can_firefox() && !w.get_accounts() && w.get_quality_menu() == 0 {
        "Video controls preview.png"
    } else if w.get_quality_menu() != 0 {
        "Quality preview.png"
    } else if w.get_accounts() && w.get_provider() == 1 {
        "TorBox preview.png"
    } else if w.get_accounts() && w.get_provider() == 3 {
        "YouTube preview.png"
    } else if w.get_accounts() {
        "Accounts preview.png"
    } else if w.get_automation() {
        "Rules preview.png"
    } else if w.get_menu() == 1 && w.get_section() == 1 {
        "Extensions preview.png"
    } else if w.get_menu() == 1 {
        "File types preview.png"
    } else if w.get_menu() == 2 {
        "Sorting preview.png"
    } else if w.get_options() {
        "Settings preview.png"
    } else if !w.get_transfers() {
        "Library preview.png"
    } else if w.get_adding() {
        "Add links preview.png"
    } else if w.get_collecting() {
        "LinkGrabber preview.png"
    } else {
        "JD Lean preview.png"
    })
    .unwrap();
    let mut e = png::Encoder::new(f, pic.width(), pic.height());
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .unwrap()
        .write_image_data(pic.as_bytes())
        .unwrap();
}
fn drag(w: &Desk, x: f32, a: f32, b: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let button = PointerEventButton::Left;
    let position = slint::LogicalPosition::new(x, a);
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    for v in 1..=8 {
        w.window().dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(x, a + (b - a) * v as f32 / 8.),
        });
    }
    w.window().dispatch_event(WindowEvent::PointerReleased {
        position: slint::LogicalPosition::new(x, b),
        button,
    });
}
pub(crate) fn test_key(w: &Desk, text: &str) {
    use slint::platform::WindowEvent;
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    w.window()
        .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}
fn right_click(w: &Desk, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Right;
    w.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    w.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    w.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    let _ = w.window().take_snapshot();
}
fn double_click(w: &Desk, x: f32, y: f32) {
    drag(w, x, y, y);
    drag(w, x, y, y);
    let _ = w.window().take_snapshot();
}
fn context_check(w: &Desk) {
    assert!(w.get_transfers());
    let width = w.window().size().width as f32 / w.window().scale_factor();
    let _ = w.window().take_snapshot();
    // Queue has two selected children. Right-clicking one preserves both.
    right_click(w, 222., 211.);
    assert!(w.get_actions_open(), "inline file");
    assert_eq!(w.get_select_count(), 2);
    test_key(w, "\u{1b}");
    assert!(!w.get_actions_open());
    test_key(w, "\u{1b}");
    assert_eq!(w.get_select_count(), 0);
    w.invoke_gesture(0, 0, 0, 8);
    w.invoke_gesture(0, 0, 0, 8);
    assert!(w.get_all_marked());
    w.invoke_gesture(0, 0, 0, 9);
    assert_eq!(w.get_select_count(), 0);
    right_click(w, 22., 307.);
    assert!(w.get_actions_open(), "tree connector menu");
    test_key(w, "\u{1b}");
    right_click(w, 222., 307.);
    assert!(w.get_actions_open(), "other file");
    assert_eq!(w.get_select_count(), 1);
    assert!(w.get_can_resume());
    capture(w);
    test_key(
        w,
        slint::SharedString::from(slint::platform::Key::Home).as_str(),
    );
    test_key(
        w,
        slint::SharedString::from(slint::platform::Key::Return).as_str(),
    );
    assert!(!w.get_actions_open());
    assert!(w.get_reveal_note().contains("open the download folder"));
    double_click(w, 246., 275.);
    assert!(
        w.get_reveal_note().contains("select the completed file"),
        "finished reveal {:?}",
        w.get_reveal_note()
    );
    double_click(w, 246., 179.);
    assert_eq!(w.get_select_count(), 8);
    assert!(w.get_reveal_note().contains("open the download folder"));
    double_click(w, 53., 275.);
    assert!(w.get_reveal_note().is_empty(), "checkbox must not activate");
    right_click(w, width - 64., 179.);
    assert!(w.get_actions_open(), "package menu");
    assert_eq!(w.get_select_count(), 8);
    test_key(
        w,
        slint::SharedString::from(slint::platform::Key::End).as_str(),
    );
    test_key(
        w,
        slint::SharedString::from(slint::platform::Key::Return).as_str(),
    );
    assert_eq!(w.get_confirm(), "remove");
    test_key(w, "\u{1b}");
    assert!(w.get_confirm().is_empty());
    right_click(w, width - 64., 467.);
    assert!(w.get_actions_open(), "right edge");
    drag(w, 400., 113., 113.);
    assert!(!w.get_actions_open());
    w.invoke_gesture(1, 0, 1, 0);
    let _ = w.window().take_snapshot();
}
fn pointer_check(w: &Desk) {
    let width = w.window().size().width as f32 / w.window().scale_factor();
    let x = 10. + (width - 20.) * 0.41 + 160.;
    // The first package starts at y=163, its first inline file at y=195.
    drag(w, 240., 179., 243.);
    assert_eq!(w.get_select_count(), 8);
    drag(w, 240., 211., 275.);
    assert_eq!(w.get_select_count(), 3);
    drag(w, width - 60., 68., 68.);
    assert!(w.get_split_mode());
    let _ = w.window().take_snapshot();
    let click = |a: f32, b: f32| {
        drag(w, x, a, b);
        w.get_select_count()
    };
    double_click(w, x, 243.);
    assert!(
        w.get_reveal_note().contains("select the completed file"),
        "split reveal"
    );
    right_click(w, x, 243.);
    assert!(w.get_actions_open(), "split file");
    capture(w);
    test_key(w, "\u{1b}");
    let a = click(179., 243.);
    test_key(w, "\u{7f}");
    assert_eq!(w.get_confirm(), "remove");
    test_key(w, "\u{1b}");
    assert_eq!(w.get_confirm(), "");
    w.invoke_focus_search();
    test_key(w, "\u{7f}");
    assert_eq!(w.get_confirm(), "");
    let b = click(275., 211.);
    drag(w, 250., 211., 275.);
    let c = w.get_select_count();
    test_key(w, "\u{7f}");
    assert_eq!(w.get_confirm(), "remove");
    test_key(w, "\u{1b}");
    drag(w, 10. + (width - 20.) * 0.41 - 26., 179., 179.);
    let closed = w.get_panel();
    let _ = w.window().take_snapshot();
    drag(w, width - 36., 179., 179.);
    let opened = w.get_panel();
    let _ = w.window().take_snapshot();
    let _ = fs::write(
        "drag.txt",
        format!("{a} {b} {c} {closed} {opened} width {width}"),
    );
    assert_eq!((a, b, c, closed, opened), (3, 3, 3, -1, 0));
    w.invoke_gesture(1, 1, 3, 0);
    capture(w);
    drag(w, width - 170., 68., 68.);
    assert!(!w.get_split_mode());
    let _ = w.window().take_snapshot();
}
fn check_saved_lists(w: &Desk, state: &Rc<RefCell<State>>) {
    let before = w.get_rows().row_count();
    w.invoke_tick_type(2);
    w.invoke_tick_type(4);
    assert_eq!(w.get_type_filter(), 10);
    assert_eq!(
        w.get_rows().row_count(),
        state
            .borrow()
            .data
            .entries
            .iter()
            .filter(|v| matches!(v.category, 2 | 4))
            .count()
    );
    for idx in 0..=11 {
        w.set_sort_by(idx);
        w.invoke_event("sort".into());
        if idx == 1 {
            assert!(w
                .get_packs()
                .iter()
                .map(|p| p.title.to_lowercase())
                .is_sorted());
        }
        if idx == 3 {
            assert!(state
                .borrow()
                .pane
                .groups
                .iter()
                .map(|g| std::cmp::Reverse(g.len()))
                .is_sorted());
        }
    }
    w.invoke_tick_type(0);
    w.set_sort_by(0);
    w.invoke_event("sort".into());
    w.set_menu(1);
    for section in [1, 2] {
        w.set_section(section);
        w.invoke_search(w.get_query());
        let count = w
            .get_choices()
            .row_data(1)
            .unwrap()
            .total
            .replace(",", "")
            .parse::<usize>()
            .unwrap();
        w.invoke_tick_type(1);
        assert_eq!(w.get_rows().row_count(), count);
        w.invoke_tick_type(0);
    }
    w.set_section(0);
    w.set_menu(0);
    assert_eq!(w.get_rows().row_count(), before);
}
fn check_filters(w: &Desk) {
    let width = w.window().size().width as f32 / w.window().scale_factor();
    let height = w.window().size().height as f32 / w.window().scale_factor();
    let click = |x, y| {
        drag(w, x, y, y);
        let _ = w.window().take_snapshot();
    };
    let cnt = w.get_jobs().row_count();
    click(width - 460., height - 50.);
    assert_eq!(w.get_menu(), 1);
    click(width - 385., height - 430.);
    click(width - 385., height - 396.);
    assert_eq!(w.get_type_filter(), 3);
    assert!(w.get_jobs().row_count() >= 3 && w.get_jobs().row_count() < cnt);
    capture(w);
    click(width - 270., height - 108.);
    assert_eq!(w.get_menu(), 0);
    click(width - 269., height - 50.);
    assert_eq!(w.get_menu(), 2);
    click(width - 190., height - 467.);
    assert_eq!(w.get_sort_by(), 1);
    click(width - 269., height - 50.);
    capture(w);
    click(width - 190., height - 335.);
    assert_eq!(w.get_sort_by(), 5);
    assert_eq!(w.get_select_count(), 1);
    assert!(w.get_job_info().contains("photographs.zip"));
    let list = w.get_packs();
    assert!(list
        .iter()
        .map(|p| std::cmp::Reverse(p.title.to_lowercase()))
        .is_sorted());
    w.set_sort_by(0);
    w.invoke_event("sort".into());
    w.invoke_command("reset".into(), 0);
    assert_eq!(cnt, w.get_jobs().row_count());
    click(width - 460., height - 50.);
    click(width - 330., height - 505.);
    assert_eq!(w.get_section(), 1);
    let select_ext = |key: &str| {
        let i = w.get_choices().iter().position(|v| v.label == key).unwrap();
        w.invoke_tick_type(i as i32);
    };
    select_ext(".flac");
    select_ext(".mp4");
    assert!(w
        .get_jobs()
        .iter()
        .all(|j| j.title.ends_with(".flac") || j.title.ends_with(".mp4")));
    assert!(w.get_jobs().row_count() >= 2);
    capture(w);
    click(width - 221., height - 505.);
    assert_eq!(w.get_section(), 2);
    let first = w.get_choices().row_data(1).unwrap().label;
    w.invoke_tick_type(1);
    assert!(w
        .get_jobs()
        .iter()
        .all(|j| j.second.contains(first.as_str())));
    click(width - 410., height - 108.);
    assert_eq!(w.get_jobs().row_count(), cnt);
    click(width - 270., height - 108.);
    assert_eq!(w.get_menu(), 0);
    w.invoke_command("reset".into(), 0);
}
// Exercise the real Slint hit targets and the async result path on example data.
fn check_saved_buttons(w: &Desk, grab: bool) {
    w.invoke_show_support();
    w.invoke_plugin_action("review".into());
    w.set_support_search("metadata".into());
    w.invoke_plugin_action("filter".into());
    assert_eq!(w.get_support_rows().row_count(), 1);
    let _ = w.window().take_snapshot().unwrap();
    let size = w.window().size().to_logical(w.window().scale_factor());
    let x = size.width / 2. + if grab { 430. } else { 330. };
    let y = (size.height - 710.) / 2. + 221.;
    drag(w, x, y, y);
    assert!(
        !w.get_support_open() && w.get_loading() && w.get_grab() == grab,
        "Saved match button {grab} at {x},{y}"
    );
    let weak = w.as_weak();
    Timer::single_shot(Duration::from_millis(450), move || {
        let w = weak.unwrap();
        assert!(
            !w.get_loading() && !w.get_transfers() && w.get_local_lists() && w.get_grab() == grab
        );
        assert!(w.get_query().starts_with("plugin:missing"));
        assert_eq!(
            w.get_rows().row_count(),
            if grab { 1 } else { 2 },
            "Saved match count"
        );
        if !grab {
            check_saved_buttons(&w, true);
            return;
        }
        fs::write("row-ui.txt","PASS menu selection, keyboard, dismissal, confirmation, reveal, checkbox and drag in table, split and saved lists, both plugin count click targets and filtered results").unwrap();
        let _ = w.hide();
    });
}
fn main() -> Result<(), slint::PlatformError> {
    let root =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("JDownloader 2");
    let cfg = root.join("cfg");
    let t = Instant::now();
    let mode = std::env::args().nth(1).unwrap_or_default();
    let test = Path::new("bench.marker").is_file();
    if test && mode == "--profile-test" {
        std::panic::set_hook(Box::new(|e| {
            let _ = fs::write("preview-errors.txt", e.to_string());
        }));
        native::profile_trial().unwrap();
        return Ok(());
    }
    if test && matches!(mode.as_str(), "--transfer-test" | "--transfer-check") {
        let r = if mode == "--transfer-test" {
            native::trial()
        } else {
            checks::tests(
                &std::env::current_dir().unwrap(),
                std::env::args().nth(2).unwrap().parse().unwrap(),
            )
        };
        if let Err(e) = r {
            fs::write("error.txt", e).unwrap();
            std::process::exit(1)
        }
        return Ok(());
    }
    if test && mode == "--public-services" {
        let mut report = String::new();
        for service in 0..4 {
            let t = Instant::now();
            let r = services::probe(service);
            report.push_str(&format!(
                "{} | {} ms | {} | {}\n",
                accounts::NAMES[service],
                t.elapsed().as_millis(),
                if r.is_ok() { "OK" } else { "Incomplete" },
                r.unwrap_or_else(|e| e)
            ));
            fs::write("services.txt", &report).unwrap();
        }
        return Ok(());
    }
    if test && mode == "--retry-sample" {
        let id = std::env::args()
            .nth(2)
            .unwrap_or_else(|| "YE7VzlLtp-4".to_owned());
        let res = transfer::retry_sample(&id);
        fs::write("retry-check.txt", res.unwrap_or_else(|e| e)).unwrap();
        return Ok(());
    }
    if test && mode == "--quality-sample" {
        fs::write("quality-check.txt", hosts::quality_sample()).unwrap();
        return Ok(());
    }
    if test && mode == "--public-video-metadata" {
        let result = hosts::test_video();
        fs::write("video-check.txt", result.unwrap_or_else(|e| e)).unwrap();
        return Ok(());
    }
    if test && matches!(mode.as_str(), "--keep-lists" | "--verify-lists") {
        let r = if mode == "--keep-lists" {
            library::preserve_both(&cfg)
        } else {
            library::verify_both(&library::local_dir(&cfg))
        };
        let success = r.is_ok();
        fs::write(
            if mode == "--keep-lists" {
                "kept.txt"
            } else {
                "verified.txt"
            },
            r.unwrap_or_else(|e| e),
        )
        .unwrap();
        if !success {
            std::process::exit(1)
        }
        return Ok(());
    }
    if test && mode == "--check-tools" {
        let c = standalone::Checks::read(&library::local_dir(&cfg));
        let lines = c
            .rows()
            .into_iter()
            .map(|(name, state, _, _)| format!("{name} = {state}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write("tools.txt", lines).expect("Write local tool check");
        return Ok(());
    }
    if test && mode == "--plugin-audit" {
        match support::audit(&library::local_dir(&cfg)) {
            Ok(report) if report.read == [true, true] => {
                fs::write("service-counts.csv", report.csv()).expect("Write aggregate");
                fs::write("service-summary.txt", report.summary()).expect("Write totals");
            }
            _ => std::process::exit(2),
        }
        return Ok(());
    }
    if test && mode == "--offline-audit" {
        let lib = library::load(&cfg, true).expect("Saved list required");
        let records = lib
            .entries
            .iter()
            .map(|e| (e.slot, e.name.clone(), lib.groups[e.pkg].title.clone()))
            .collect();
        let (items, skip) =
            library::chosen(&cfg, true, lib.version, lib.modified, records).unwrap();
        let (mut b, mut g, mut y) = (0, 0, 0);
        for item in &items {
            let u = transport::parse(&item.url).unwrap();
            let host = u.host_str().unwrap_or_default();
            if host.starts_with("bunkr.") {
                b += 1
            } else if host == "gofile.io" {
                g += 1
            } else if host == "www.youtube.com" {
                y += 1
            }
        }
        fs::write(
            "audit.txt",
            format!(
                "total {} http {} skipped {} bunkr {} gofile {} youtube {}",
                lib.entries.len(),
                items.len(),
                skip,
                b,
                g,
                y
            ),
        )
        .unwrap();
        return Ok(());
    }
    if test && mode == "--check-engine" {
        let status = match engine::verified_connection(&root) {
            Ok(_) => "Matched JDownloader on loopback. No data sent.".to_owned(),
            Err(e) => e,
        };
        fs::write("connection.result", status).unwrap();
        return Ok(());
    }
    if test && mode == "--timing" {
        timing(&cfg);
        return Ok(());
    }
    let demo = mode == "--preview" && test;
    if demo {
        std::panic::set_hook(Box::new(|e| {
            let _ = fs::write("preview-errors.txt", e.to_string());
        }));
    }
    let measure = mode == "--measure" && test;
    let w = Desk::new()?;
    let compact = demo && test && Path::new("compact.marker").is_file();
    if compact {
        w.window().set_size(slint::LogicalSize::new(1100., 691.));
    }
    let has_jd = !demo && !measure && root.join("JDownloader2.exe").is_file();
    w.set_original_available(has_jd);
    w.set_readable_jd(!demo && !measure && cfg.is_dir());
    let state = Rc::new(RefCell::new(State::default()));
    let dropper = state.clone();
    let wh = w.as_weak();
    actions::bind(&w);
    panel::bind(&w, library::local_dir(&cfg), demo);
    w.on_release_snapshot(move || {
        if let (Some(w), Ok(mut s)) = (wh.upgrade(), dropper.try_borrow_mut()) {
            if !w.get_loading() {
                w.set_rows(Default::default());
                *s = State::default()
            }
        }
    });
    let import = native::install(
        &w,
        if measure || demo {
            Path::new("absent/JDownloader 2")
        } else {
            &root
        },
        demo,
        measure,
    );
    let (tx, rx) = mpsc::channel::<Msg>();
    let worker = Timer::default();
    let weak = w.as_weak();
    let app = state.clone();
    worker.start(TimerMode::Repeated, Duration::from_millis(95), move || {
        let Some(w) = weak.upgrade() else { return };
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Read(grab, fresh, r) => {
                    w.set_loading(false);
                    match r {
                        Ok(lib) => {
                            let mut s = app.borrow_mut();
                            s.data = Rc::new(lib);
                            s.group = None;
                            w.set_grab(grab);
                            w.set_local_lists(s.data.local);
                            w.set_banner(if s.data.fallback {
                                "Newest archive incomplete. Showing the previous readable version."
                                    .into()
                            } else {
                                "".into()
                            });
                            if fresh {
                                s.reset(&w)
                            } else {
                                s.refresh(&w)
                            }
                            if measure {
                                assert!(s.data.local);
                                let mut cap =
                                    format!("{} {}", s.data.counts[0], t.elapsed().as_millis());
                                if w.get_rows().row_count() == s.data.counts[0]
                                    && w.get_rows().row_data(0).is_some()
                                {
                                    cap.push_str(" ok");
                                }
                                let _ = fs::write("ready.marker", cap);
                            }
                        }
                        Err(e) => {
                            w.set_banner(format!("{e}. Use Refresh to try again.").into());
                        }
                    }
                }
                Msg::Copy(result, to_grabber) => {
                    w.set_loading(false);
                    match result {
                        Err(e) => w.set_banner(e.into()),
                        Ok((items, skipped)) => import(&w, items, skipped, to_grabber),
                    }
                }
                Msg::Kept(r) => {
                    w.set_loading(false);
                    w.set_keep_result(r.unwrap_or_else(|e| e).into());
                }
                Msg::Sent(r) => {
                    w.set_sending(false);
                    match r {
                        Ok(s) => {
                            w.set_links("".into());
                            w.set_adding(false);
                            w.set_banner(s.into())
                        }
                        Err(e) => w.set_add_info(e.into()),
                    }
                }
            }
        }
    });
    let a = state.clone();
    let weak = w.as_weak();
    w.on_choose(move |n| {
        if let Some(w) = weak.upgrade() {
            if !w.get_loading() {
                w.set_current(n);
                w.set_banner("".into());
                if w.get_transfers() {
                    w.invoke_command("filter".into(), 0);
                    return;
                }
                a.borrow_mut().refresh(&w)
            }
        }
    });
    let a = state.clone();
    let weak = w.as_weak();
    let tmenu = w.as_weak();
    w.on_tick_type(move |idx| {
        if let Some(w) = tmenu.upgrade() {
            types::change(&w, idx);
            w.invoke_search(w.get_query());
        }
    });
    w.on_search(move |_| {
        if let Some(w) = weak.upgrade() {
            if w.get_transfers() {
                w.invoke_command("filter".into(), 0);
                return;
            }
            a.borrow_mut().refresh(&w)
        }
    });
    let a = state.clone();
    let weak = w.as_weak();
    let ad = state.clone();
    let wh = w.as_weak();
    w.on_gesture(move |side, start, last, mode| {
        let Some(w) = wh.upgrade() else { return };
        if w.get_loading() || w.get_closing() {
            return;
        }
        w.set_reveal_note("".into());
        if w.get_transfers() {
            w.invoke_native_pick(side, start, last, mode);
            return;
        }
        let mut s = ad.borrow_mut();
        s.pane.gesture(&w, side, start, last, mode);
        s.details(&w);
    });
    w.on_select(move |i| {
        if let Some(w) = weak.upgrade() {
            a.borrow_mut().select(&w, i)
        }
    });
    let a = state.clone();
    let weak = w.as_weak();
    let path = root.clone();
    let sender = tx.clone();
    {
        let ctx = state.clone();
        let data_dir = root.join("cfg");
        let matches_tx = tx.clone();
        let desk = w.as_weak();
        w.on_open_matches(move |query, grab| {
            let Some(w) = desk.upgrade() else { return };
            if w.get_loading() || w.get_closing() || !w.get_support_open() {
                return;
            }
            if measure {
                return;
            }
            if !query.starts_with("plugin:") || query.len() > 128 {
                return;
            }
            let mut s = ctx.borrow_mut();
            w.invoke_hide_support();
            w.set_collecting(false);
            w.set_transfers(false);
            w.set_grab(grab);
            w.set_local_lists(true);
            s.data = Rc::new(Library::default());
            s.view = None;
            s.reset(&w);
            w.set_query(query);
            if demo {
                let mut lib = library::demo();
                lib.local = true;
                lib.routes = (0..lib.entries.len())
                    .map(|i| {
                        if i < if grab { 1 } else { 2 } {
                            support::classify("", None)
                        } else {
                            support::Route {
                                service: "HTTP / HTTPS",
                                mode: support::Mode::Direct,
                            }
                        }
                    })
                    .collect();
                w.set_loading(true);
                matches_tx.send(Msg::Read(grab, false, Ok(lib))).unwrap();
                return;
            }
            load(&w, data_dir.clone(), grab, false, true, matches_tx.clone());
        });
    }
    w.on_event(move |e| {
        let Some(w) = weak.upgrade() else { return };
        let mut s = a.borrow_mut();
        w.set_reveal_note("".into());
        if w.get_transfers() && matches!(e.as_str(), "reset" | "sort") {
            w.invoke_command(e, 0);
            return;
        }
        match e.as_str() {
            "fresh" if !demo && !measure && !w.get_transfers() && !w.get_loading() && s.pane.selection.len()==1=>{
                let Some(i)=s.choice else{return};
                let entry=&s.data.entries[i];
                let package=s.data.groups[entry.pkg].title.clone();
                let file=entry.name.clone();
                drop(s);
                w.invoke_command("new".into(),0);
                if w.get_adding(){
                    w.set_pkg(package.into());
                    if !matches!(file.as_str(),"(address hidden)"|"Untitled file"){w.set_fname(file.into());}
                    w.set_add_info("Paste a new link for this file. For a collection, clear the filename first. The saved copy stays unchanged.".into());
                }
            }
            "copy"|"copy-grabber" if !demo && !measure && !w.get_loading() && !w.get_transfers() => {
                let to_grabber=e=="copy-grabber";
                let Some(v) = s.view.as_ref() else { return };
                let mut records = vec![];
                for (i, &k) in v.ids.iter().enumerate() {
                    if s.pane.selection.contains(&i) {
                        let r = &s.data.entries[k];
                        records.push((r.slot, r.name.clone(), s.data.groups[r.pkg].title.clone()))
                    }
                }
                let limit=if s.data.local{library::SAVED_BATCH}else{plugins::MAX_FILES};
                if records.len() > limit || records.is_empty() {
                    w.set_banner(if s.data.local{"Select 1–25,000 saved files for one copy."}else{"Select 1–5,000 files for one copy."}.into());
                    return;
                }
                let port = sender.clone();
                let cfg = path.join("cfg");
                let local = s.data.local;
                let ver = s.data.version;
                let stamp = s.data.modified;
                let grab = w.get_grab();
                w.set_loading(true);
                w.set_banner("Reading selected records…".into());
                std::thread::spawn(move || {
                    let _ = port.send(Msg::Copy(if local {
                        library::local_selection(
                            &library::local_dir(&cfg),
                            grab,
                            ver,
                            stamp,
                            records,
                        )
                    } else {
                        library::chosen(&cfg, grab, ver, stamp, records)
                    },to_grabber));
                });
            }
            "keep" if !demo && !measure && !w.get_loading() => {
                w.set_loading(true);
                w.set_keep_result("Reading and verifying both lists…".into());
                let cfg = path.join("cfg");
                let port = sender.clone();
                std::thread::spawn(move || {
                    let res = std::panic::catch_unwind(|| library::preserve_both(&cfg))
                        .unwrap_or_else(|_| Err("Could not save both lists.".into()));
                    let _ = port.send(Msg::Kept(res));
                });
            }
            "reload" | "grab" | "downloads" | "local" | "stock" => {
                if demo || w.get_loading() {
                    return;
                }
                let grab = if matches!(e.as_str(), "reload" | "local" | "stock") {
                    w.get_grab()
                } else {
                    e == "grab"
                };
                let switching = w.get_transfers();
                w.set_collecting(false);
                w.set_transfers(false);
                if switching {
                    s.reset(&w);
                }
                if grab == w.get_grab()
                    && !matches!(e.as_str(), "reload" | "local" | "stock")
                    && !switching
                    && s.data.counts[0] > 0
                {
                    return;
                }
                load(
                    &w,
                    path.join("cfg"),
                    grab,
                    switching || grab != w.get_grab(),
                    e == "local" || (e != "stock" && w.get_local_lists()),
                    sender.clone(),
                );
            }
            "group" => {
                s.group = if s.group.is_some() {
                    None
                } else {
                    s.choice.map(|idx| s.data.entries[idx].pkg)
                };
                w.set_query("".into());
                w.set_current(0);
                s.refresh(&w)
            }
            "reset" => s.reset(&w),
            "sort" => {
                s.sort = w.get_sort_by().clamp(0, 11);
                s.refresh(&w)
            }
            "folder" if !w.get_loading() => {
                reveal::open(&w, s.destination(), demo || measure);
            }
            "open" if !demo => report(&w, engine::launch(&path)),
            "add" => {
                w.invoke_command("new".into(), 0);
            }
            "send" if !demo && !w.get_sending() => {
                let links = w.get_links().to_string();
                let path = path.clone();
                let tx = sender.clone();
                w.set_sending(true);
                w.set_add_info("Waiting for JDownloader…".into());
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::Sent(engine::add(&path, &links)));
                });
            }
            _ => {}
        }
    });
    if mode == "--youtube" {
        w.invoke_command("view".into(), 0);
        w.invoke_account("show".into(), 3);
    }
    if mode == "--accounts" {
        w.invoke_command("view".into(), 0);
        w.invoke_account("show".into(), 0);
    }
    let monitor = Timer::default();
    let weak = w.as_weak();
    w.set_running(has_jd && engine::process(&root).is_some());
    if has_jd {
        monitor.start(TimerMode::Repeated, Duration::from_secs(5), move || {
            if let Some(w) = weak.upgrade() {
                w.set_running(engine::process(&root).is_some())
            }
        });
    }
    let timer = Timer::default();
    let weak = w.as_weak();
    if demo {
        w.invoke_command("view".into(), 0);
        w.invoke_gesture(0, 0, 0, 2);
        w.invoke_gesture(1, 0, 1, 0);
        let preview = state.clone();
        w.set_snapshot("Design preview   ·   Example files only".into());
        timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(800),
            move || {
                let w = weak.unwrap();
                if compact {
                    capture(&w);
                    w.invoke_show_support();
                    capture(&w);
                    w.invoke_plugin_action("audit".into());
                    capture(&w);
                    w.invoke_hide_support();
                    w.invoke_event("add".into());
                    capture(&w);
                    fs::write("compact-ok.txt", "passed").unwrap();
                    w.hide().unwrap();
                    return;
                }
                context_check(&w);
                pointer_check(&w);
                capture(&w);
                check_filters(&w);
                w.invoke_show_support();
                assert!(w.get_support_open() && w.get_support_rows().row_count() >= 40);
                capture(&w);
                w.invoke_plugin_action("audit".into());
                assert!(w.get_support_ready() && w.get_support_rows().row_count() == 9);
                capture(&w);
                w.invoke_plugin_action("review".into());
                assert_eq!(w.get_support_rows().row_count(), 2);
                capture(&w);
                w.set_support_search("metadata".into());
                w.invoke_plugin_action("filter".into());
                assert_eq!(w.get_support_rows().row_count(), 1);
                w.invoke_plugin_action("sites".into());
                assert_eq!(w.get_support_rows().row_count(), 0);
                w.invoke_plugin_action("fetch".into());
                assert_eq!(w.get_support_rows().row_count(), 2);
                capture(&w);
                w.set_support_search("offline".into());
                w.invoke_plugin_action("filter".into());
                assert_eq!(w.get_support_rows().row_count(), 1);
                w.invoke_plugin_action("setup".into());
                assert_eq!(w.get_support_rows().row_count(), 0);
                w.invoke_plugin_action("check-tools".into());
                assert_eq!(w.get_support_rows().row_count(), 8);
                capture(&w);
                w.set_support_search("ffmpeg".into());
                w.invoke_plugin_action("filter".into());
                assert_eq!(w.get_support_rows().row_count(), 1);
                w.invoke_hide_support();
                w.invoke_account("show".into(), 0);
                assert!(w.get_accounts());
                capture(&w);
                w.invoke_account("show".into(), 1);
                assert_eq!(w.get_provider(), 1);
                w.invoke_account("show".into(), 3);
                assert_eq!(w.get_provider(), 3);
                capture(&w);
                w.invoke_account("close".into(), 0);
                assert!(!w.get_accounts());
                w.invoke_command("rules".into(), 0);
                w.set_pattern("zip,7z,rar".into());
                w.set_rule_pkg("Archive downloads".into());
                w.invoke_command("append".into(), 0);
                w.set_pattern("sample".into());
                w.invoke_command("append".into(), 21);
                assert!(w.get_rules().contains("name sample => exclude"));
                w.set_add_info("".into());
                capture(&w);
                w.set_automation(false);
                w.invoke_event("add".into());
                let wk = w.as_weak();
                let preview = preview.clone();
                Timer::single_shot(Duration::from_millis(330), move || {
                    let Some(w) = wk.upgrade() else { return };
                    capture(&w);
                    w.set_adding(false);
                    w.invoke_command("settings".into(), 0);
                    let wk = w.as_weak();
                    Timer::single_shot(Duration::from_millis(330), move || {
                        let Some(w) = wk.upgrade() else { return };
                        capture(&w);
                        w.set_quality_menu(2);
                        capture(&w);
                        w.set_quality_menu(0);
                        w.set_options(false);
                        w.invoke_command("all".into(), 0);
                        assert!(w.get_all_marked());
                        w.set_type_filter(1);
                        w.invoke_search(w.get_query());
                        assert!(w.get_jobs().row_count() >= 3);
                        w.invoke_command("reset".into(), 0);
                        assert!(!w.get_has_mark());
                        assert!(w.get_jobs().row_count() >= 8);
                        w.invoke_command("pick".into(), 6);
                        assert!(w.get_can_zip());
                        w.set_transfers(false);
                        let mut a = preview.borrow_mut();
                        a.data = Rc::new(library::demo());
                        a.reset(&w);
                        a.select(&w, 0);
                        drop(a);
                        w.invoke_gesture(0, 0, 0, 2);
                        w.invoke_gesture(1, 0, 1, 0);
                        let wk = w.as_weak();
                        Timer::single_shot(Duration::from_millis(330), move || {
                            let w = wk.unwrap();
                            capture(&w);
                            right_click(&w, 220., 211.);
                            assert!(w.get_actions_open());
                            capture(&w);
                            test_key(&w, "\u{1b}");
                            double_click(&w, 230., 211.);
                            assert!(w.get_reveal_note().starts_with("Preview"), "saved list");
                            check_saved_buttons(&w, false);
                        });
                    });
                });
            },
        );
    } else if measure {
        state.borrow_mut().refresh(&w);
        load(&w, cfg, false, true, true, tx);
        if measure {
            let a = state.clone();
            let mut grab_started = false;
            timer.start(TimerMode::Repeated, Duration::from_millis(200), move || {
                let Some(w) = weak.upgrade() else { return };
                if Path::new("end.marker").exists() || t.elapsed().as_secs() > 60 {
                    if grab_started {
                        if w.get_loading() && t.elapsed().as_secs() < 60 {
                            return;
                        }
                        assert!(w.get_grab() && w.get_rows().row_count() > 0);
                        assert!(w.get_rows().row_data(0).is_some());
                        assert!(w.get_packs().row_count() > 0);
                        w.invoke_gesture(0, 0, 0, 2);
                        assert!(w.get_members().row_count() > 0);
                        w.invoke_gesture(1, 0, 1, 0);
                        assert!(w.get_select_count() > 0);
                        check_saved_lists(&w, &a);
                        let _ = fs::write("ui.marker", "passed");
                        let _ = w.hide();
                        return;
                    }
                    if !w.get_loading() && w.get_rows().row_count() > 0 {
                        w.invoke_gesture(0, 0, 0, 2);
                        assert!(w.get_members().row_count() > 0);
                        w.invoke_gesture(0, 0, 2, 0);
                        assert!(w.get_select_count() >= 3);
                        w.invoke_select(0);
                        assert!(!w.get_picked().is_empty());
                        w.invoke_event("group".into());
                        assert!(w.get_grouped());
                        w.invoke_event("reset".into());
                        w.set_query("zzzznomatch".into());
                        w.invoke_search(w.get_query());
                        assert_eq!(w.get_rows().row_count(), 0);
                        w.invoke_event("reset".into());
                        for typ in 1..=9 {
                            w.set_type_filter(1 << (typ - 1));
                            w.invoke_search(w.get_query());
                            assert_eq!(
                                w.get_rows().row_count(),
                                a.borrow()
                                    .data
                                    .entries
                                    .iter()
                                    .filter(|v| v.category == typ)
                                    .count()
                            );
                        }
                        w.invoke_event("reset".into());
                        check_saved_lists(&w, &a);
                        w.invoke_choose(1);
                        assert_eq!(w.get_rows().row_count(), a.borrow().data.counts[1]);
                        w.invoke_event("sort".into());
                        w.invoke_event("add".into());
                        assert!(w.get_adding());
                        w.set_adding(false);
                        grab_started = true;
                        w.invoke_event("grab".into());
                        return;
                    }
                    let _ = w.hide();
                }
            });
        }
    } else {
        w.invoke_command("view".into(), 0);
        w.invoke_focus_queue();
    }
    w.run()
}
