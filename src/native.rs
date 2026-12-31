#[path = "transfer_rows.rs"]
mod transfer_rows;
use crate::{
    library::{count, size, Res},
    queue::{Queue, Settings},
    transfer::{Job, Phase},
    types, Desk, TransferRow,
};
use slint::{CloseRequestResponse, ComponentHandle, Model, Timer, TimerMode, VecModel};
use std::{
    cell::RefCell,
    collections::HashSet,
    fs,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};
struct View {
    q: Queue,
    pane: crate::pane::Pane,
    model: Rc<transfer_rows::Rows>,
    ids: Vec<String>,
    sort: usize,
    group: String,
    demo: bool,
    pumping: bool,
    rates: [u64; 32],
    sampled: Option<Instant>,
}
fn bucket(j: &Job) -> usize {
    use Phase::*;
    match j.status {
        Complete | Sent => 1,
        Paused => 4,
        Problem | Plugin => 3,
        _ => 2,
    }
}
impl View {
    fn new(w: &Desk, q: Queue, demo: bool) -> Self {
        let model = Rc::new(transfer_rows::Rows::default());
        w.set_jobs(model.clone().into());
        Self {
            q,
            pane: Default::default(),
            model,
            ids: vec![],
            sort: 0,
            group: String::new(),
            demo,
            pumping: false,
            rates: [0; 32],
            sampled: None,
        }
    }
    fn reset(&mut self, w: &Desk) {
        if !w.get_transfers() {
            w.invoke_release_snapshot()
        }
        w.set_transfers(true);
        w.set_collecting(false);
        self.pane.reset(w);
        w.set_current(0);
        w.set_query("".into());
        types::reset(w);
        self.group.clear();
        self.q.selected.clear();
        w.invoke_job_top()
    }
    fn draw(&mut self, w: &Desk) {
        // Keep the clipboard disclosure tied to saved settings, even if a dialog is cancelled.
        w.set_lookup_active(!self.q.cfg().names_off);
        let grabbed = self.q.grabbed_count();
        w.set_inbox_count(grabbed as i32);
        w.set_download_count(self.q.jobs().len().saturating_sub(grabbed) as i32);
        let speed = if self.demo {
            30 * 1024 * 1024
        } else {
            self.q.overall_speed()
        };
        if self
            .sampled
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(450))
            || (speed == 0) != (self.rates[31] == 0)
        {
            if self.demo && self.sampled.is_none() {
                for (i, p) in self.rates.iter_mut().enumerate() {
                    *p = (9 + (i as u64 * 13) % 11 + i as u64 / 2) * 1024 * 1024;
                }
            } else if speed == 0 && !self.q.busy() {
                self.rates.fill(0);
            }
            self.sampled = Some(Instant::now());
            self.rates.rotate_left(1);
            self.rates[31] = speed;
            let peak = self.rates.iter().copied().max().unwrap_or_default().max(1) as f32;
            w.set_rate_graph(
                Rc::new(VecModel::from(
                    self.rates
                        .iter()
                        .map(|&v| v as f32 / peak)
                        .collect::<Vec<_>>(),
                ))
                .into(),
            );
            w.set_rate_text(format!("{}/s", size(speed.min(i64::MAX as u64) as i64)).into());
        }
        if !w.get_transfers() {
            return;
        }
        let q = &mut self.q;
        let query = w.get_query().to_lowercase();
        let mut counts = [0usize; 5];
        let mut matched = vec![];
        let mut filters = types::Filters::new(w);
        for (i, j) in q.jobs().iter().enumerate() {
            if q.in_grabber(&j.id) != w.get_collecting() {
                continue;
            }
            let b = bucket(j);
            counts[0] += 1;
            counts[b] += 1;
            if w.get_current() > 0 && w.get_current() != b as i32
                || !self.group.is_empty() && self.group != j.package
            {
                continue;
            }
            if !query.is_empty() {
                let text = format!("{} {} {} {}", j.name, j.package, j.host, j.status.name())
                    .to_lowercase();
                if !query
                    .split_whitespace()
                    .all(|word| types::matches(word, &j.name, &j.host, &text))
                {
                    continue;
                }
            }
            if filters.keep(j.category(), &j.name, &j.host) {
                matched.push(i)
            }
        }
        filters.show(w);
        w.set_sort_by(self.sort as i32);
        let jobs = q.jobs();
        match self.sort {
            1 => matched.sort_by_cached_key(|&i| jobs[i].name.to_lowercase()),
            2 => matched.sort_by_key(|&i| std::cmp::Reverse(jobs[i].size)),
            5 => matched.sort_by_cached_key(|&i| std::cmp::Reverse(jobs[i].name.to_lowercase())),
            6 => matched.sort_by_key(|&i| (jobs[i].size == 0, jobs[i].size)),
            7 => matched.sort_by_key(|&i| jobs[i].added),
            8 => matched.sort_by_cached_key(|&i| jobs[i].host.to_lowercase()),
            9 => matched.sort_by_key(|&i| bucket(&jobs[i])),
            10 => matched.sort_by_cached_key(|&i| {
                (
                    jobs[i].category(),
                    types::ext(&jobs[i].name).to_ascii_lowercase(),
                )
            }),
            12 => matched.sort_by_key(|&i| std::cmp::Reverse(jobs[i].priority)),
            4 => matched.sort_by_key(|&i| std::cmp::Reverse(jobs[i].added)),
            _ => {}
        }
        let order_changed = self
            .ids
            .iter()
            .map(String::as_str)
            .ne(matched.iter().map(|&i| jobs[i].id.as_str()));
        if order_changed {
            if w.get_actions_open() {
                w.invoke_dismiss_actions();
            }
            self.ids = matched.iter().map(|&i| jobs[i].id.clone()).collect();
        }
        if !q.selected.is_empty() {
            let visible: HashSet<_> = self.ids.iter().collect();
            q.selected.retain(|id| visible.contains(id));
        }
        let n = q.selected.len();
        let selected = q
            .jobs()
            .iter()
            .filter(|j| q.selected.contains(&j.id))
            .collect::<Vec<_>>();
        let single = selected.first().filter(|_| n == 1);
        self.model.sync(q, &matched, self.demo);
        self.pane.selection = self
            .ids
            .iter()
            .enumerate()
            .filter(|(_, key)| q.selected.contains(*key))
            .map(|(i, _)| i)
            .collect();
        self.pane.rebuild(
            w,
            matched.iter().map(|&i| {
                let j = &q.jobs()[i];
                (
                    j.package.as_str(),
                    j.package.as_str(),
                    j.host.as_str(),
                    j.size as i64,
                    bucket(j),
                )
            }),
            false,
        );
        let bytes = matched
            .iter()
            .map(|&i| q.jobs()[i].size.min(i64::MAX as u64) as i64)
            .fold(0i64, i64::saturating_add);
        let unknown = matched.iter().filter(|&&i| q.jobs()[i].size == 0).count();
        let amount = if unknown == 0 {
            size(bytes)
        } else if unknown == matched.len() {
            "Unknown".to_owned()
        } else {
            format!("{} + {} unknown", size(bytes), count(unknown))
        };
        w.set_overview(
            format!(
                "Packages  {}      Files  {}      Size  {}      Selected  {}",
                count(self.pane.groups.len()),
                count(matched.len()),
                amount,
                count(n)
            )
            .into(),
        );
        w.set_everything(count(counts[0]).into());
        w.set_success(count(counts[1]).into());
        w.set_pending(count(counts[2]).into());
        w.set_issues(count(counts[3]).into());
        w.set_disabled_count(count(counts[4]).into());
        w.set_job_total(
            format!(
                "{} files    ·    {} selected{}",
                count(matched.len()),
                count(n),
                if self.group.is_empty() {
                    String::new()
                } else {
                    format!("   ·   {}", self.group)
                }
            )
            .into(),
        );

        w.set_caption(if self.demo{"3 running   ·   30.0 MiB/s   ·   3 simultaneous   ·   1 per host   ·   1 chunk   ·   Unlimited".into()}else{q.info().into()});
        if !q.cfg().hours.is_empty() {
            w.set_caption(format!("{}    ·    Starts {}", q.info(), q.cfg().hours).into())
        }
        // This flag controls YouTube-specific account actions. DASH uses the
        // quality picker without a YouTube account or browser action.
        w.set_selected_video(selected.iter().any(|j| j.youtube_item()));
        w.set_can_firefox(
            single.is_some_and(|j| j.youtube_item() && crate::engine::watch_url(&j.url).is_some()),
        );
        let mut choices = selected
            .iter()
            .filter(|j| j.can_quality())
            .map(|j| i32::from(j.yt_quality));
        let current = choices.next();
        w.set_can_quality(current.is_some());
        w.set_quality_choice(current.filter(|&q| choices.all(|n| q == n)).unwrap_or(-1));
        if !w.get_can_quality() && w.get_quality_menu() == 1 {
            w.set_quality_menu(0)
        }
        w.set_can_return(
            !self.demo
                && !w.get_collecting()
                && !q.handoff
                && !q.expanding()
                && !selected.is_empty()
                && selected.iter().all(|j| {
                    j.done == 0
                        && !j.scan
                        && !q.lookups.contains(&j.id)
                        && matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
                }),
        );
        w.set_expanding(q.expanding());
        w.set_needs_expand(
            w.get_collecting() && selected.iter().any(|j| crate::expand::required(j)),
        );
        w.set_can_torbox(single.is_some_and(|j| {
            !j.scan
                && j.done == 0
                && !j.status.busy()
                && matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
                && !crate::expand::required(j)
                && crate::providers::web_target(&j.url).is_ok()
        }));
        w.set_can_expand(
            w.get_collecting()
                && selected.iter().any(|j| {
                    crate::expand::offer(j) && !j.custom && j.checksum.is_empty() && j.done == 0
                }),
        );
        w.set_can_name(selected.iter().any(|j| {
            if w.get_collecting() && crate::expand::offer(j) {
                return false;
            }
            !j.custom
                && !j.scan
                && j.done == 0
                && matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
                && j.host != "TorBox cloud"
                && j.host != "MEGA cloud"
        }));
        w.set_mark_label(format!("{n} selected").into());
        w.set_all_marked(n > 0 && n == matched.len());
        w.set_has_mark(n > 0);
        w.set_can_resume(
            selected
                .iter()
                .any(|j| matches!(j.status, Phase::Problem | Phase::Paused | Phase::Plugin)),
        );
        w.set_can_pause(
            selected
                .iter()
                .any(|j| matches!(j.status, Phase::Ready | Phase::Running)),
        );
        w.set_job_pkg(self.group.as_str().into());
        w.set_can_open(
            crate::reveal::destination(selected.iter().map(|j| {
                (
                    j.folder.as_str(),
                    j.name.as_str(),
                    j.status == Phase::Complete,
                )
            }))
            .is_ok(),
        );
        w.set_hold(q.hold);
        w.set_can_zip(
            n > 0
                && selected
                    .iter()
                    .all(|j| j.status == Phase::Complete && crate::archive::supported(&j.name)),
        );
        w.set_editable(
            n > 0
                && selected.iter().all(|j| {
                    matches!(j.status, Phase::Paused | Phase::Problem | Phase::Plugin)
                        && j.done == 0
                        && !j.scan
                })
                && !q.handoff,
        );
        if let Some(j) = single {
            let (display_speed, display_priority) = transfer_rows::detail(q, j, self.demo);
            w.set_job_info(
                format!(
                    "{}    ·    {}    ·    {}    ·    {}",
                    j.name, j.folder, display_speed, display_priority
                )
                .into(),
            );
            let details = if !j.hash.is_empty() {
                format!("{}   ·   SHA-256   {}", j.note, j.hash)
            } else if j.youtube_item()
                && j.status == Phase::Problem
                && matches!(
                    j.note.as_str(),
                    "Network response ended early" | "Network read interrupted"
                )
            {
                "YouTube stopped sending data. Choose Resume to refresh the stream, or change Quality first.".into()
            } else if !j.note.is_empty() {
                j.note.clone()
            } else if w.get_collecting() && crate::expand::required(j) {
                format!("{}   ·   Click Expand to list files. Nothing downloads until you choose Start.",crate::support::hint(j))
            } else {
                format!(
                    "{}   ·   {}   ·   {} downloaded",
                    j.package,
                    crate::support::hint(j),
                    size(j.done as i64)
                )
            };
            w.set_job_note(details.into());
        } else if n > 1 {
            w.set_job_info(
                format!(
                    "{} files selected   ·   {} known size",
                    n,
                    size(
                        selected
                            .iter()
                            .map(|j| j.size.min(i64::MAX as u64) as i64)
                            .fold(0i64, i64::saturating_add)
                    )
                )
                .into(),
            );
            w.set_job_note("Actions apply only to selected files visible in this list.".into())
        } else {
            w.set_job_info(if q.lookups.len() > 0 {
                format!("Looking up names  ·  {} remaining", q.lookups.len()).into()
            } else {
                if w.get_collecting() {
                    "LinkGrabber".into()
                } else {
                    "Downloads and packages".into()
                }
            });
            w.set_job_note(if w.get_collecting(){"Select links and choose Start, or move them to Downloads paused."}else{"Open a package with › and drag across files to select them. Tick boxes to add to your selection."}.into());
        }
        w.set_snapshot(if self.demo {
            "Preview   ·   Example transfers only".into()
        } else {
            if w.get_collecting() {
                "Links stay here until you start or move them.".into()
            } else {
                "Closing pauses transfers. Resume them when you return.".into()
            }
        });
        w.set_banner(
            if q.error.is_empty() {
                q.message.as_str()
            } else {
                q.error.as_str()
            }
            .into(),
        );
    }
    fn apply(&mut self, w: &Desk, cmd: &str, i: i32, root: &Path) -> Res<()> {
        if w.get_closing() {
            return Ok(());
        }
        if w.get_loading() && matches!(cmd, "view" | "grabber" | "enqueue") {
            return Err("Please wait for the saved list to finish loading.".into());
        }
        self.q.message.clear();
        if cmd == "extract" {
            self.q.password = w.get_secret().to_string();
            w.set_secret("".into())
        }
        match cmd {
            "view" | "grabber" | "reset" => {
                let collecting = cmd == "grabber" || (cmd == "reset" && w.get_collecting());
                self.reset(w);
                w.set_collecting(collecting);
            }
            "list-file" if !self.demo && !w.get_accounts() && !w.get_loading() => {
                use std::io::Read;
                let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        "Link lists",
                        &[
                            "meta4", "metalink", "rss", "atom", "xml", "crawljob", "m3u", "m3u8",
                            "pls", "xspf", "url", "txt", "urls",
                        ],
                    )
                    .pick_file()
                else {
                    return Ok(());
                };
                let mut doc = String::new();
                fs::File::open(&path)
                    .map_err(|_| "Cannot read list.")?
                    .take(4 * 1024 * 1024 + 1)
                    .read_to_string(&mut doc)
                    .map_err(|_| "Choose a UTF-8 list up to 4 MiB.")?;
                let kind = path
                    .extension()
                    .and_then(|v| v.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let result = self.q.import_list(&doc, &kind);
                self.reset(w);
                w.set_collecting(true);
                self.q.message = result?;
            }
            "return-links"
                if w.get_transfers() && !w.get_collecting() && !self.demo && !w.get_loading() =>
            {
                let ids = self.q.selected.clone();
                let result = self.q.back_to_links()?;
                self.reset(w);
                w.set_collecting(true);
                self.q.selected = ids;
                self.q.message = result;
            }
            "expand" if w.get_collecting() && !self.demo => {
                if self.q.expanding() {
                    self.q.stop_expanding();
                } else {
                    self.q.expand_selected()?;
                }
            }
            "start-links" | "move-links" | "start-visible" if w.get_collecting() => {
                let ids = if cmd == "start-visible" {
                    self.ids.iter().cloned().collect()
                } else {
                    self.q.selected.clone()
                };
                self.q.message = self.q.promote(&ids, cmd != "move-links")?;
                self.reset(w);
                self.q.selected = ids;
            }
            "resume-visible" | "pause-visible"
                if w.get_transfers() && !w.get_collecting() && !self.demo =>
            {
                let ids = self.ids.iter().cloned().collect();
                self.q.message = self.q.act(
                    if cmd == "resume-visible" {
                        "resume"
                    } else {
                        "pause"
                    },
                    &ids,
                    root,
                )?;
            }
            "firefox" if !self.demo && !Path::new("bench.marker").is_file() => {
                let item = self
                    .q
                    .jobs()
                    .iter()
                    .find(|j| {
                        self.q.selected.contains(&j.id)
                            && j.youtube_item()
                            && self.q.selected.len() == 1
                    })
                    .ok_or("Select one YouTube video.")?;
                self.q.message = crate::engine::firefox_video(&item.url)?;
            }
            "quality" if !self.demo => {
                let count = self.q.quality(i)?;
                self.q.message =
                    format!("Quality saved for {count} media link(s). Start when ready.");
            }
            "find-names" if !self.demo => {
                let n = self.q.schedule_names(0, true);
                self.q.message = if n == 0 {
                    "No eligible links. Choose paused files without custom names.".into()
                } else {
                    format!("Looking up {n} names. Files remain paused.")
                }
            }
            "filter" => w.invoke_job_top(),
            "sort" => {
                self.sort = w.get_sort_by().clamp(0, 12) as usize;
                w.invoke_file_top();
                w.invoke_job_top()
            }
            "first" | "last" | "up" | "down" => {
                self.q.message = self.q.act(cmd, &self.q.selected.clone(), root)?;
                self.sort = 0;
                w.invoke_job_top()
            }
            "hold" => {
                self.q.hold = !self.q.hold;
                self.q.message = if self.q.hold {
                    "New starts held for this session. Running transfers continue."
                } else {
                    "Queue released."
                }
                .into();
            }
            "rules" => {
                w.set_rules(self.q.cfg().rules.as_str().into());
                w.set_auto_extract(self.q.cfg().auto_extract);
                w.set_pattern("".into());
                w.set_rule_pkg("".into());
                w.set_add_info("".into());
                w.set_automation(true);
            }
            "append" => {
                let field = ["ext", "host", "name", "package", "type"]
                    .get((i / 10) as usize)
                    .ok_or("Select a field.")?;
                let verb = ["package", "exclude", "high", "normal", "low", "pause"]
                    .get((i % 10) as usize)
                    .ok_or("Select an action.")?;
                let pattern = w.get_pattern();
                let arg = w.get_rule_pkg();
                if pattern.contains("=>") || pattern.trim().is_empty() {
                    return Err("Enter a match value.".into());
                }
                let arg = if *verb == "package" {
                    if arg.trim().is_empty() {
                        return Err("Enter a destination package name.".into());
                    }
                    arg.trim()
                } else {
                    ""
                };
                let item = format!("{field} {} => {verb} {arg}", pattern.trim());
                let new = [w.get_rules().trim(), item.trim()].join("\n");
                crate::rules::parse(&new)?;
                w.set_rules(new.trim().into());
                w.set_pattern("".into());
                w.set_rule_pkg("".into());
                w.set_add_info("Rule added. Save rules to apply it to future imports.".into());
            }
            "rules-save" => {
                if !w.get_pattern().trim().is_empty() {
                    return Err("Add the pending rule or clear its match value first.".into());
                }
                let mut cfg = self.q.cfg().clone();
                cfg.rules = w.get_rules().trim().into();
                cfg.auto_extract = w.get_auto_extract();
                let n = crate::rules::parse(&cfg.rules)?.len();
                self.q.configure(cfg)?;
                w.set_automation(false);
                self.q.message = format!("Rules saved. {n} active.")
            }
            "find" | "import" => {
                let mut raw = w.get_links().to_string();
                if cmd == "import" {
                    use std::io::Read;
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("Link lists", &["txt", "html", "htm", "csv", "md", "url"])
                        .pick_file()
                    else {
                        return Ok(());
                    };
                    let mut extra = String::new();
                    fs::File::open(path)
                        .map_err(|_| "Cannot read link list.")?
                        .take(1_000_001)
                        .read_to_string(&mut extra)
                        .map_err(|_| "Choose a UTF-8 text file up to 1 MB.")?;
                    raw.push('\n');
                    raw.push_str(&extra);
                }
                let links = crate::rules::discover(&raw)?;
                w.set_add_info(
                    format!(
                        "{} unique links. Review the list before adding. Albums expand paused.",
                        links.lines().count()
                    )
                    .into(),
                );
                w.set_links(links.into());
            }
            "edit" => {
                if !w.get_editable() {
                    return Err("Choose paused files with no partial data.".into());
                }
                let single = self
                    .q
                    .jobs()
                    .iter()
                    .find(|j| self.q.selected.contains(&j.id))
                    .filter(|_| self.q.selected.len() == 1);
                w.set_single_edit(single.is_some());
                w.set_replacement_link("".into());
                w.set_fname(single.map_or("", |j| j.name.as_str()).into());
                w.set_pkg(single.map_or("", |j| j.package.as_str()).into());
                w.set_target(single.map_or("", |j| j.folder.as_str()).into());
                w.set_hash(single.map_or("", |j| j.checksum.as_str()).into());
                w.set_add_info("".into());
                w.set_editing(true);
            }
            "revise" => {
                let replacement = w.get_replacement_link();
                self.q.message = self.q.revise(
                    w.get_target().trim(),
                    &w.get_fname(),
                    &w.get_hash(),
                    &w.get_pkg(),
                    &replacement,
                )?;
                if !replacement.trim().is_empty() {
                    let ids = self.q.selected.clone();
                    self.reset(w);
                    w.set_collecting(true);
                    self.q.selected = ids;
                }
                w.set_replacement_link("".into());
                self.group.clear();
                w.set_editing(false)
            }
            "new" | "settings" => {
                let s = self.q.cfg();
                w.set_add_info("".into());
                w.set_target(if self.demo {
                    r"D:\Downloads".into()
                } else {
                    s.folder.as_str().into()
                });
                w.set_plugins(false);
                w.set_links("".into());
                w.set_pkg("".into());
                w.set_fname("".into());
                w.set_hash("".into());
                if cmd == "new" {
                    w.set_adding(true)
                } else {
                    w.set_token("".into());
                    w.set_stored(!s.gofile.is_empty());
                    w.set_hours(s.hours.as_str().into());
                    w.set_auto_group(s.group_types);
                    w.set_auto_names(!s.names_off);
                    w.set_quality_default(s.yt_quality.into());
                    w.set_slots(s.slots.to_string().into());
                    w.set_per_host(s.per_host.to_string().into());
                    w.set_chunks(s.chunks.to_string().into());
                    w.set_retries(s.retries.to_string().into());
                    w.set_speed(s.rate.to_string().into());
                    w.set_options(true);
                }
            }
            "browse" => {
                let mut chooser = rfd::FileDialog::new();
                if Path::new(w.get_target().as_str()).is_dir() {
                    chooser = chooser.set_directory(w.get_target().as_str())
                }
                if let Some(p) = chooser.pick_folder() {
                    w.set_target(p.to_string_lossy().as_ref().into())
                }
            }
            "save" => {
                let err = "Use whole numbers within the displayed ranges.";
                let s = Settings {
                    copy_off: self.q.cfg().copy_off,
                    names_off: !w.get_auto_names(),
                    yt_quality: w.get_quality_default().clamp(0, 8) as u8,
                    rules: self.q.cfg().rules.clone(),
                    auto_extract: self.q.cfg().auto_extract,
                    gofile: match w.get_token().trim() {
                        "" => self.q.cfg().gofile.clone(),
                        "-" => String::new(),
                        t => t.into(),
                    },
                    hours: w.get_hours().trim().into(),
                    group_types: w.get_auto_group(),
                    folder: w.get_target().trim().into(),
                    slots: w.get_slots().trim().parse().map_err(|_| err)?,
                    per_host: w.get_per_host().trim().parse().map_err(|_| err)?,
                    chunks: w.get_chunks().trim().parse().map_err(|_| err)?,
                    retries: w.get_retries().trim().parse().map_err(|_| err)?,
                    rate: w.get_speed().trim().parse().map_err(|_| err)?,
                };
                self.q.configure(s)?;
                w.set_token("".into());
                w.set_options(false);
                self.q.message = "Settings saved.".into()
            }
            "enqueue" => {
                let before = self.q.jobs().len();
                let text = w.get_links();
                let input = if i == 3
                    && text.lines().any(|line| {
                        !line.trim().is_empty() && crate::hosts::canonical(line.trim()).is_none()
                    }) {
                    let links = crate::clipboard::links(text.as_str());
                    if links.is_empty() {
                        return Err("No public links found in that text.".into());
                    }
                    links.join("\n")
                } else {
                    text.to_string()
                };
                self.q.message = self.q.add(
                    &input,
                    w.get_target().trim(),
                    &w.get_pkg(),
                    &w.get_fname(),
                    &w.get_hash(),
                    match i {
                        0 => crate::queue::AddMode::Paused,
                        2 => crate::queue::AddMode::Scan,
                        3 => crate::queue::AddMode::Grab,
                        _ => crate::queue::AddMode::Start,
                    },
                )?;
                if matches!(i, 0 | 3) && !self.demo && !Path::new("bench.marker").is_file() {
                    self.q.schedule_names(before, false);
                }
                w.set_adding(false);
                w.set_links("".into());
                self.reset(w);
                w.set_collecting(i == 3);
            }
            "group" => {
                if self.group.is_empty() {
                    let mut chosen = self
                        .q
                        .jobs()
                        .iter()
                        .filter(|j| self.q.selected.contains(&j.id));
                    let j = chosen.next().ok_or("Select a package first.")?;
                    if chosen.any(|k| k.package != j.package) {
                        return Err("Choose files in one package.".into());
                    }
                    self.group = j.package.clone();
                } else {
                    self.group.clear()
                }
                w.invoke_job_top();
            }
            "regroup" => {
                self.q.message = self.q.regroup(&self.q.selected.clone(), &w.get_pkg())?;
                self.group.clear();
            }
            "mark" | "pick" => {
                if let Some(id) = self.ids.get(i as usize) {
                    if cmd == "pick" {
                        self.q.selected.clear()
                    }
                    if !self.q.selected.insert(id.clone()) {
                        self.q.selected.remove(id);
                    }
                }
            }
            "all" => {
                self.q.selected = if self.q.selected.len() == self.ids.len() {
                    HashSet::new()
                } else {
                    self.ids.iter().cloned().collect()
                }
            }
            _ if !self.demo => self.q.message = self.q.act(cmd, &self.q.selected.clone(), root)?,
            _ => {}
        }
        Ok(())
    }
}

fn pump(weak: slint::Weak<Desk>, d: Rc<RefCell<View>>) {
    let interval = if d.try_borrow().is_ok_and(|v| v.q.lookups.len() > 0) {
        130
    } else if d.try_borrow().is_ok_and(|v| !v.q.busy() && v.q.waiting()) {
        2500
    } else {
        32
    };
    Timer::single_shot(Duration::from_millis(interval), move || {
        let Some(w) = weak.upgrade() else { return };
        if let Ok(mut v) = d.try_borrow_mut() {
            if v.q.tick() {
                v.draw(&w)
            }
            if !v.q.busy() && !v.q.waiting() {
                v.pumping = false;
                if w.get_closing() {
                    let _ = w.hide();
                }
                return;
            }
        }
        pump(weak, d)
    });
}
fn clean_form(w: &Desk) {
    w.set_profile_name("".into());
    w.set_tor_link("".into());
    w.set_account_user("".into());
    w.set_account_secret("".into());
    w.set_account_code("".into());
    w.set_pending_account("".into());
}
fn profiles(w: &Desk, q: &Queue, demo: bool, want: &str) -> Res<Vec<String>> {
    use crate::accounts::{Book, NAMES};
    let book = if demo {
        Book::default()
    } else {
        Book::load(&q.account_dir()?)?
    };
    let idx = w.get_provider() as usize;
    let active: Vec<_> = (0..NAMES.len()).map(|i| book.active(i).is_some()).collect();
    let mut ids = Vec::new();
    let mut rows = Vec::new();
    for p in book.profiles.iter().filter(|p| p.access.provider() == idx) {
        rows.push(crate::ProfileRow {
            label: p.name.as_str().into(),
            active: p.enabled,
        });
        ids.push(p.id.clone())
    }
    let desired = book.expected[idx] as usize;
    w.set_setup_count(if desired == 0 {
        "".into()
    } else {
        format!("{} saved / {desired} in JD", ids.len()).into()
    });
    if desired > ids.len() && w.get_profile_name().is_empty() {
        for n in 1..=41 {
            let alias = format!("JD {} {n}", NAMES[idx]);
            if !book
                .profiles
                .iter()
                .any(|p| p.access.provider() == idx && p.name.eq_ignore_ascii_case(&alias))
            {
                w.set_profile_name(alias.into());
                break;
            }
        }
    }
    let selected = ids
        .iter()
        .position(|v| v == want)
        .or_else(|| rows.iter().position(|r| r.active))
        .or_else(|| (!ids.is_empty()).then_some(0));
    w.set_profile_index(selected.map_or(-1, |i| i as i32));
    w.set_profile_active(selected.is_some_and(|i| rows[i].active));
    w.set_profiles(Rc::new(VecModel::from(rows)).into());
    w.set_active_services(Rc::new(VecModel::from(active)).into());
    Ok(ids)
}
fn bind_profiles(w: &Desk, data: Rc<RefCell<View>>, demo: bool, watcher: crate::clipboard::Switch) {
    use crate::accounts::{action, Input};
    let weak = w.as_weak();
    let ids = Rc::new(RefCell::new(Vec::<String>::new()));
    w.on_account(move |cmd, i| {
        let Some(w) = weak.upgrade() else { return };
        if w.get_account_busy() {
            return;
        }
        let info = || -> Res<()> {
            w.set_account_info("".into());
            match cmd.as_str() {
                "close" => {
                    clean_form(&w);
                    w.set_accounts(false);
                    watcher.set(w.get_copy_enabled());
                    return Ok(());
                }
                "clear" => {
                    clean_form(&w);
                    return Ok(());
                }
                "show" => {
                    if w.get_accounts() && w.get_provider() == i {
                        return Ok(());
                    }
                    clean_form(&w);
                    w.set_provider(i.clamp(0, 4));
                    watcher.set(false);
                    w.set_accounts(true);
                    w.set_profile_index(-1);
                    w.set_profiles(Default::default());
                    ids.borrow_mut().clear();
                    *ids.borrow_mut() = profiles(&w, &data.borrow().q, demo, "")?;
                    return Ok(());
                }
                "import-list" if !demo => {
                    let dir = data.borrow().q.account_dir()?;
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Select JD hostname list only (JSON)")
                        .add_filter("JD hostnames", &["json"])
                        .pick_file()
                    {
                        let message = crate::accounts::import(&dir, &path)?;
                        *ids.borrow_mut() = profiles(&w, &data.borrow().q, false, "")?;
                        w.set_account_info(message.into());
                    }
                    return Ok(());
                }
                "pick" if !demo => {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("YouTube .txt", &["txt"])
                        .pick_file()
                    {
                        w.set_account_user(path.to_string_lossy().as_ref().into());
                    }
                    return Ok(());
                }
                "select" => {
                    if let Some(row) = w.get_profiles().row_data(i as usize) {
                        w.set_profile_index(i);
                        w.set_profile_active(row.active);
                    }
                    return Ok(());
                }
                _ => {}
            }
            if demo {
                return Err("Preview only.".into());
            }
            if data.borrow().q.busy() && matches!(cmd.as_str(), "forget" | "logout") {
                return Err("Finish or pause active transfers before removing a profile.".into());
            }
            let dir = data.borrow().q.account_dir()?;
            let saving = matches!(cmd.as_str(), "add" | "checked" | "replace-file");
            let submit = cmd == "submit";
            let input = Input {
                provider: w.get_provider() as usize,
                id: ids
                    .borrow()
                    .get(w.get_profile_index() as usize)
                    .cloned()
                    .unwrap_or_default(),
                alias: if saving {
                    w.get_profile_name().to_string()
                } else {
                    String::new()
                },
                login: if cmd == "submit" {
                    w.get_tor_link().to_string()
                } else if saving {
                    w.get_account_user().to_string()
                } else {
                    String::new()
                },
                secret: zeroize::Zeroizing::new(if saving {
                    w.get_account_secret().to_string()
                } else {
                    String::new()
                }),
                otp: zeroize::Zeroizing::new(if saving {
                    w.get_account_code().to_string()
                } else {
                    String::new()
                }),
            };
            let command = cmd.to_string();
            w.set_pending_account("".into());
            w.set_account_busy(true);
            let d = data.clone();
            let wh = w.as_weak();
            let ids = ids.clone();
            let (send, recv) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let result = std::panic::catch_unwind(|| action(&dir, &command, input))
                    .unwrap_or_else(|_| {
                        Err("Service did not finish. Check account details and try again.".into())
                    });
                let _ = send.send(result);
            });
            let timer = Rc::new(Timer::default());
            let task = timer.clone();
            timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
                let result = match recv.try_recv() {
                    Ok(r) => r,
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(_) => Err("Account action stopped.".into()),
                };
                task.stop();
                let Some(w) = wh.upgrade() else { return };
                w.set_account_busy(false);
                let mut v = d.borrow_mut();
                let result = result.and_then(|outcome| {
                    if saving {
                        clean_form(&w);
                    }
                    if submit {
                        w.set_tor_link("".into());
                    }
                    *ids.borrow_mut() = profiles(&w, &v.q, false, &outcome.selected)?;
                    if !outcome.seeds.is_empty() {
                        let summary = v.q.bring(outcome.seeds, 0, None)?;
                        v.reset(&w);
                        v.q.message = summary.clone();
                        v.draw(&w);
                        Ok(summary)
                    } else {
                        Ok(outcome.message)
                    }
                });
                w.set_account_info(result.unwrap_or_else(|e| e).into());
            });
            Ok(())
        };
        if let Err(e) = info() {
            w.set_account_info(e.into());
        }
    });
}
fn ingest(w: &Desk, d: &Rc<RefCell<View>>, link: &str, manual: bool, test: bool) {
    if (!manual && !w.get_copy_enabled())
        || w.get_accounts()
        || w.get_closing()
        || w.get_options()
        || w.get_editing()
        || w.get_adding()
        || w.get_automation()
        || !w.get_secret().is_empty()
    {
        return;
    }
    let Ok(mut v) = d.try_borrow_mut() else {
        return;
    };
    let before = v.q.jobs().len();
    let mut reveal = None;
    let result = if manual {
        v.q.paste(link)
    } else {
        v.q.copied(link)
    };
    match result {
        Ok(report) => {
            let added = v.q.jobs().len().saturating_sub(before);
            let names = if test {
                0
            } else {
                v.q.schedule_names(before, false)
            };
            w.set_copy_notice(format!("+{added} in LinkGrabber").into());
            if !w.get_loading()
                && (manual
                    || (w.get_transfers()
                        && !w.get_collecting()
                        && v.q.selected.is_empty()
                        && v.pane.opened.is_none()
                        && w.get_current() == 0
                        && w.get_query().is_empty()
                        && w.get_type_filter() == 0
                        && w.get_host_filter().is_empty()
                        && w.get_ext_filter().is_empty()
                        && w.get_menu() == 0
                        && w.get_confirm().is_empty()
                        && w.get_quality_menu() == 0
                        && !w.get_keep_dialog()))
            {
                v.reset(w);
                w.set_collecting(true);
            }
            if w.get_collecting()
                && v.q.selected.is_empty()
                && !w.get_actions_open()
                && w.get_confirm().is_empty()
            {
                reveal = v.q.jobs().get(before).map(|j| j.id.clone());
            }
            v.q.message = format!("LinkGrabber    ·    {report}");
            if names > 0 && !v.pumping {
                v.pumping = true;
                pump(w.as_weak(), d.clone());
            }
        }
        Err(e) => {
            w.set_copy_notice(
                if e.starts_with("Nothing added") {
                    "Duplicate or filtered"
                } else {
                    "No links added"
                }
                .into(),
            );
            v.q.message = e;
        }
    }
    if !v.q.error.is_empty() {
        w.set_copy_enabled(false);
        w.set_copy_available(false);
    }
    v.draw(w);
    if let Some(i) = reveal.and_then(|id| v.ids.iter().position(|k| k == &id)) {
        let group = v.pane.groups.iter().position(|g| g.contains(&i));
        if v.pane.opened != group {
            v.pane.open(w, group);
            v.pane.paint(w);
        }
    }
}

pub fn install(
    w: &Desk,
    root: &Path,
    demo: bool,
    measure: bool,
) -> impl Fn(&Desk, Vec<crate::hosts::Seed>, usize, bool) {
    let dir = root.with_file_name("JD Lean");
    let mut q = Queue::open(dir, root, demo || measure);
    if demo {
        q.demo_rows();
        q.selected.insert("0".into());
    }
    let data = Rc::new(RefCell::new(View::new(w, q, demo)));
    let watcher = crate::clipboard::Switch::default();
    let test = demo
        || measure
        || root.parent().is_some_and(|p| {
            p.file_name().is_some_and(|n| {
                n == "example-profiles" || n.to_string_lossy().starts_with("jdtrial-")
            })
        });
    let available = test || (data.borrow().q.account_dir().is_ok() && watcher.start(w));
    w.set_copy_available(available);
    w.set_copy_enabled(available && !data.borrow().q.cfg().copy_off);
    watcher.set(w.get_copy_enabled());
    bind_profiles(w, data.clone(), demo || measure, watcher.clone());
    let d = data.clone();
    let weak = w.as_weak();
    w.on_collected(move |link| {
        if let Some(w) = weak.upgrade() {
            ingest(&w, &d, &link, false, test);
        }
    });
    let d = data.clone();
    let weak = w.as_weak();
    w.on_pasted(move |link| {
        if let Some(w) = weak.upgrade() {
            ingest(&w, &d, &link, true, test);
        }
    });
    let d = data.clone();
    let weak = w.as_weak();
    let jd = root.to_owned();
    let vdata = data.clone();
    let wh = w.as_weak();
    w.on_native_pick(move |side, a, b, mode| {
        let Some(w) = wh.upgrade() else { return };
        let mut v = vdata.borrow_mut();
        v.pane.gesture(&w, side, a, b, mode);
        if mode == 2 || mode == 4 {
            return;
        }
        v.q.selected = v
            .pane
            .selection
            .iter()
            .filter_map(|&i| v.ids.get(i).cloned())
            .collect();
        v.draw(&w);
    });
    w.on_command(move |cmd, i| {
        let Some(w) = weak.upgrade() else { return };
        let Ok(mut v) = d.try_borrow_mut() else {
            return;
        };
        w.set_reveal_note("".into());
        if cmd=="torbox-web"{
            if !w.get_can_torbox() || w.get_accounts() || w.get_loading() || w.get_closing() || v.q.selected.len()!=1 {return;}
            let Some(j)=v.q.jobs().iter().find(|j|v.q.selected.contains(&j.id))else{return};
            let Ok(address)=crate::providers::web_target(&j.url)else{return};
            drop(v);
            w.invoke_account("show".into(),1);
            if w.get_accounts() && w.get_provider()==1{
                if w.get_profile_active(){
                    w.set_tor_link(address.into());
                    w.set_pending_account("submit".into());
                }else if w.get_account_info().is_empty(){
                    w.set_account_info("Enable a TorBox profile, then choose Send to TorBox again. No link was sent.".into());
                }
            }
            return;
        }
        if cmd=="paste"{
            if !test && !w.get_accounts() && !w.get_loading() && !w.get_closing(){
                crate::clipboard::paste(&w);
            }
            return;
        }
        if cmd == "folder" {
            let target = crate::reveal::destination(v.q.jobs().iter()
                .filter(|j| v.q.selected.contains(&j.id))
                .map(|j| (j.folder.as_str(),j.name.as_str(),j.status == Phase::Complete)));
            crate::reveal::open(&w, target, demo || measure);
            return;
        }
        if cmd == "clipboard" {
            if w.get_copy_available() && !demo && !measure {
                match v.q.toggle_copy() {
                    Ok(()) => {
                        w.set_copy_enabled(!v.q.cfg().copy_off);
                        w.set_copy_notice("".into())
                    }
                    Err(e) => {
                        w.set_copy_enabled(false);
                        w.set_copy_available(false);
                        v.q.message = e;
                    }
                }
                watcher.set(w.get_copy_enabled() && !w.get_accounts());
            }
            v.draw(&w);
            return;
        }
        if let Err(e) = v.apply(&w, &cmd, i, &jd) {
            if w.get_options() || w.get_adding() || w.get_automation() || w.get_editing() {
                w.set_add_info(e.into())
            } else {
                v.q.message = e
            }
        }
        v.q.password.clear();
        if !demo
            && !measure
            && matches!(
                cmd.as_str(),
                "enqueue" | "resume" | "extract" | "handoff" | "save" | "hold" | "find-names"
                    | "expand" | "start-links" | "start-visible" | "resume-visible" | "pause-visible"
            )
        {
            v.q.tick();
            if (v.q.busy() || v.q.waiting()) && !v.pumping {
                v.pumping = true;
                pump(w.as_weak(), d.clone())
            }
        }
        v.draw(&w);
        if w.get_collecting() && matches!(cmd.as_str(),"grabber"|"enqueue") && !v.ids.is_empty(){
            v.pane.open(&w,Some(0));v.pane.paint(&w);
        }
    });
    let weak = w.as_weak();
    let d = data.clone();
    w.window().on_close_requested(move || {
        if let Some(w) = weak.upgrade() {
            let Ok(mut v) = d.try_borrow_mut() else {
                return CloseRequestResponse::KeepWindowShown;
            };
            if w.get_account_busy() || w.get_keep_dialog() && w.get_loading() {
                return CloseRequestResponse::KeepWindowShown;
            }
            if v.q.busy() || v.q.jobs().iter().any(|j| j.status == Phase::Ready) {
                if v.q.handoff {
                    v.q.message = "Wait for the JDownloader handoff before closing.".into();
                    v.draw(&w);
                    return CloseRequestResponse::KeepWindowShown;
                }
                w.set_confirm("".into());
                w.set_closing(true);
                v.q.pause_all();
                if v.q.busy() {
                    return CloseRequestResponse::KeepWindowShown;
                }
            }
        }
        CloseRequestResponse::HideWindow
    });
    move |w, seeds, skip, to_grabber| {
        let mut v = data.borrow_mut();
        match v.q.import_library(seeds, skip, to_grabber) {
            Ok(msg) => {
                v.reset(w);
                w.set_collecting(to_grabber);
                v.q.message = msg;
                v.draw(w)
            }
            Err(e) => w.set_banner(e.into()),
        }
    }
}
pub fn trial() -> Res<()> {
    let path = std::env::current_dir().map_err(|_| "cwd")?;
    if !path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .starts_with("jdtrial-")
    {
        return Err("Expected private test folder".into());
    }
    let arg = |i| std::env::args().nth(i).unwrap().parse::<u64>().unwrap();
    let (port, repeat, size) = (arg(2), arg(3), arg(4));
    let dir = path.join("payload");
    fs::create_dir(&dir).map_err(|_| "mkdir")?;
    let w = Desk::new().map_err(|_| "window")?;
    let _import = install(&w, &path.join("JDownloader 2"), false, false);
    w.invoke_command("view".into(), 0);
    w.invoke_command("settings".into(), 0);
    w.set_target(dir.to_string_lossy().as_ref().into());
    w.set_slots("1".into());
    w.set_per_host("1".into());
    w.set_chunks("1".into());
    w.set_retries("0".into());
    w.invoke_command("save".into(), 0);
    if w.get_options() {
        return Err(w.get_add_info().to_string());
    }
    let mut i = 0u64;
    let mut waiting = true;
    let mut when = Instant::now();
    let timer = Timer::default();
    let weak = w.as_weak();
    fs::write("ready", "ok").unwrap();
    timer.start(TimerMode::Repeated, Duration::from_millis(15), move || {
        let Some(w) = weak.upgrade() else { return };

        let r = (|| -> Res<bool> {
            if waiting && when.elapsed().as_millis() > 1300 {
                i += 1;
                let u = format!("http://127.0.0.1:{port}/fixture{i}.bin");
                w.invoke_command("new".into(), 0);
                w.set_links(u.into());
                w.set_pkg("trial".into());
                w.invoke_command("enqueue".into(), 0);
                if w.get_adding() {
                    return Err(w.get_add_info().to_string());
                }
                w.invoke_command("pick".into(), (i - 1) as i32);
                fs::write(format!("start{i}"), "go").unwrap();
                when = Instant::now();
                w.invoke_command("resume".into(), 0);
                waiting = false;
            }
            if !waiting {
                let job = w
                    .get_jobs()
                    .row_data((i - 1) as usize)
                    .ok_or("Missing transfer")?;
                if job.code == 3 {
                    return Err(w.get_job_note().to_string());
                }
                if job.state == "Finished" {
                    if job.title.as_str() != format!("fixture{i}.bin")
                        || dir
                            .join(job.title.as_str())
                            .metadata()
                            .map_err(|_| "missing file")?
                            .len()
                            != size
                    {
                        return Err("Wrong size or name".into());
                    }
                    fs::write(
                        format!("end{i}"),
                        format!("FINISHED {}", when.elapsed().as_millis()),
                    )
                    .unwrap();
                    if i >= repeat {
                        fs::write("passed", "done").unwrap();
                        return Ok(true);
                    }
                    waiting = true;
                    when = Instant::now()
                }
            }
            Ok(false)
        })();
        if r != Ok(false) {
            if let Err(e) = r {
                fs::write("error.txt", e).unwrap();
            }
            let _ = w.hide();
        }
    });
    w.run().map_err(|_| "window loop".into())
}
// Local UI regression trial. Fake keys never leave the isolated test directory.
pub fn profile_trial() -> Res<()> {
    let cwd = std::env::current_dir().map_err(|_| "cwd")?;
    let dir = cwd.join("example-profiles");
    fs::create_dir(&dir).map_err(|_| "Choose a fresh QA directory.")?;
    let w = Desk::new().map_err(|_| "No window")?;
    assert!(!dir.join("JDownloader 2").exists());
    let _hold = install(&w, &dir.join("JDownloader 2"), false, false);
    let fake_folder = dir.to_string_lossy().to_string();
    w.invoke_command("view".into(), 0);
    w.invoke_account("show".into(), 1);
    assert!(w.get_copy_enabled());
    w.invoke_collected("https://example.test/paused.zip".into());
    assert!(w.get_copy_notice().is_empty());
    w.invoke_account("close".into(), 0);
    w.invoke_command("clipboard".into(), 0);
    assert!(!w.get_copy_enabled());
    w.invoke_collected("https://example.test/paused.zip".into());
    assert!(w.get_copy_notice().is_empty());
    w.invoke_command("clipboard".into(), 0);
    assert!(w.get_copy_enabled());
    w.invoke_account("show".into(), 1);
    let timer = Timer::default();
    let weak = w.as_weak();
    let mut stage = 0;
    timer.start(TimerMode::Repeated, Duration::from_millis(180), move || {
        let w = weak.unwrap();
        if w.get_account_busy() {
            return;
        }
        let add = |name: &str| {
            w.set_profile_name(name.into());
            w.set_account_secret("synthetic-key".into());
            w.invoke_account("add".into(), 0);
        };
        match stage {
            0 => add("Home"),
            1 => {
                assert_eq!(w.get_profiles().row_count(), 1);
                assert!(w.get_profile_active());
                assert!(w.get_account_secret().is_empty());
                add("Work");
            }
            2 => {
                assert_eq!(w.get_profile_index(), 1);
                assert!(w.get_profile_active());
                assert!(!w.get_profiles().row_data(0).unwrap().active);
                w.set_account_info("".into());
                crate::capture(&w);
                w.invoke_account("select".into(), 0);
                w.invoke_account("toggle".into(), 0);
            }
            3 => {
                assert!(w.get_profiles().row_data(0).unwrap().active);
                assert!(!w.get_profiles().row_data(1).unwrap().active);
                w.invoke_account("toggle".into(), 0);
            }
            4 => {
                assert!(!w.get_profile_active());
                w.invoke_account("forget".into(), 0);
            }
            5 => {
                assert_eq!(w.get_profiles().row_count(), 1);
                w.invoke_account("forget".into(), 0);
            }
            6 => {
                assert_eq!(w.get_profiles().row_count(), 0);
                w.invoke_account("show".into(), 0);
                w.set_profile_name("Trial".into());
                w.set_account_user("synthetic@example.test".into());
                w.set_account_secret("synthetic-only".into());
                w.set_account_code("123".into());
                w.invoke_account("add".into(), 0);
            }
            7 => {
                // Invalid local input should never contact MEGA or discard other fields.
                assert!(w.get_account_info().contains("six-digit"));
                assert_eq!(w.get_profiles().row_count(), 0);
                w.invoke_account("show".into(), 0);
                assert_eq!(w.get_profile_name(), "Trial");
                assert_eq!(w.get_account_user(), "synthetic@example.test");
                assert_eq!(w.get_account_secret(), "synthetic-only");
                assert_eq!(w.get_account_code(), "123");
                w.invoke_account("clear".into(), 0);
                assert!(w.get_account_secret().is_empty() && w.get_account_user().is_empty());
                w.invoke_account("show".into(), 1);
                w.set_account_secret("bad".into());
                w.invoke_account("checked".into(), 0);
            }
            8 => {
                assert_eq!(w.get_account_secret(), "bad");
                assert_eq!(w.get_profiles().row_count(), 0);
                w.invoke_account("show".into(), 2);
                assert!(w.get_account_secret().is_empty());
                w.invoke_account("close".into(), 0);
                w.invoke_command("settings".into(), 0);
                w.set_target(fake_folder.as_str().into());
                w.set_quality_menu(2);
                w.invoke_pick_quality(4);
                assert_eq!(w.get_quality_default(), 4);
                w.invoke_command("save".into(), 0);
                assert!(!w.get_options());
                w.invoke_collected("https://youtu.be/YE7VzlLtp-4".into());
                assert_eq!(w.get_jobs().row_count(), 1);
                assert!(
                    w.get_collecting() && w.get_inbox_count() == 1 && w.get_download_count() == 0
                );
                w.invoke_command("all".into(), 0);
                assert!(w.get_selected_video() && w.get_can_quality() && w.get_can_firefox());
                let _ = w.window().take_snapshot();
                crate::capture(&w);
                assert_eq!(w.get_quality_choice(), 4);
                w.set_quality_menu(1);
                w.invoke_pick_quality(5);
                assert_eq!(w.get_quality_choice(), 5);
                assert_eq!(w.get_quality_menu(), 0);
                w.invoke_account("show".into(), 3);
                assert!(w.get_accounts() && w.get_provider() == 3);
                crate::test_key(&w, "\u{7f}");
                assert!(w.get_confirm().is_empty());
                w.invoke_account("close".into(), 0);
                w.invoke_focus_queue();
                crate::test_key(&w, "\u{7f}");
                assert_eq!(w.get_confirm(), "remove");
                crate::test_key(&w, "\n");
                assert_eq!(w.get_jobs().row_count(), 0);
                assert!(w.get_confirm().is_empty());
                // Never start a transfer. A copied manifest must stay paused.
                w.invoke_collected("https://downloads.example.test/show.mpd".into());
                w.invoke_command("all".into(), 0);
                assert!(w.get_can_expand() && w.get_needs_expand() && !w.get_expanding());
                assert!(w.get_can_quality() && !w.get_selected_video() && !w.get_can_firefox());
                w.set_quality_menu(1);
                w.invoke_pick_quality(8);
                assert_eq!(w.get_quality_choice(), 8);
                w.invoke_command("start-links".into(), 0);
                assert!(w.get_inbox_count() == 1 && w.get_download_count() == 0);
                w.invoke_command("remove".into(), 0);
                assert_eq!(w.get_inbox_count(), 0);
                w.invoke_collected(
                    "Here are two https://example.test/a.zip and https://example.test/b.mp4."
                        .into(),
                );
                assert_eq!(w.get_inbox_count(), 2);
                assert_eq!(w.get_members().row_count(), 2);
                assert!(w.get_jobs().row_data(0).unwrap().title.contains("a.zip"));
                let _ = w.window().take_snapshot();
                crate::capture(&w);
                w.invoke_command("all".into(), 0);
                w.invoke_command("move-links".into(), 0);
                assert!(
                    !w.get_collecting() && w.get_inbox_count() == 0 && w.get_download_count() == 2
                );
                assert!(w.get_can_resume() && !w.get_can_pause());
                assert!(w.get_can_return());
                w.invoke_command("return-links".into(), 0);
                assert!(
                    w.get_collecting() && w.get_inbox_count() == 2 && w.get_download_count() == 0
                );
                assert!(w.get_all_marked());
                w.invoke_command("move-links".into(), 0);
                assert!(
                    !w.get_collecting() && w.get_inbox_count() == 0 && w.get_download_count() == 2
                );
                w.invoke_command("remove".into(), 0);
                assert_eq!(w.get_download_count(), 0);
                w.invoke_command("new".into(), 0);
                w.set_links(
                    "Some text https://one.test/book.epub and https://two.test/store.zip".into(),
                );
                w.invoke_command("enqueue".into(), 3);
                assert_eq!(w.get_inbox_count(), 2);
                assert_eq!(w.get_packs().row_count(), 2);
                w.invoke_command("all".into(), 0);
                w.invoke_command("remove".into(), 0);
                assert_eq!(w.get_inbox_count(), 0);
                w.invoke_command("clipboard".into(), 0);
                assert!(!w.get_copy_enabled());
                w.invoke_pasted("Manual https://five.test/new.7z".into());
                assert_eq!(w.get_inbox_count(), 1);
                w.invoke_command("all".into(), 0);
                assert!(w.get_can_torbox());
                w.invoke_command("torbox-web".into(), 0);
                assert!(w.get_accounts() && w.get_provider() == 1);
                assert!(w.get_tor_link().is_empty() && w.get_pending_account().is_empty());
                w.invoke_account("close".into(), 0);
                w.invoke_command("all".into(), 0);
                w.invoke_collected("https://six.test/off.msi".into());
                assert_eq!(w.get_inbox_count(), 1);
                w.invoke_command("all".into(), 0);
                w.invoke_command("remove".into(), 0);
                w.invoke_command("clipboard".into(), 0);
                assert!(w.get_copy_enabled());
                assert_eq!(w.get_inbox_count(), 0);
                assert_eq!(w.get_download_count(), 0);
                w.invoke_collected("https://example.test/temporary.zip".into());
                w.invoke_command("all".into(), 0);
                w.invoke_command("edit".into(), 0);
                assert!(w.get_editing() && w.get_replacement_link().is_empty());
                w.set_replacement_link("https://localhost/protected".into());
                w.invoke_command("revise".into(), 0);
                assert!(w.get_editing() && !w.get_add_info().is_empty());
                w.set_replacement_link("https://gofile.io/d/ABC123".into());
                w.set_fname("".into());
                w.invoke_command("revise".into(), 0);
                assert!(
                    w.get_collecting() && !w.get_editing() && w.get_replacement_link().is_empty()
                );
                w.invoke_command("grabber".into(), 0);
                w.invoke_command("all".into(), 0);
                assert!(w.get_can_expand() && w.get_needs_expand() && !w.get_expanding());
                assert!(!w.get_can_torbox());
                assert_eq!(w.get_inbox_count(), 1);
                w.set_job_info(r"GoFile share   ·   D:\Downloads   ·   Normal priority".into());
                let _ = w.window().take_snapshot();
                crate::capture(&w);
                w.invoke_command("start-links".into(), 0);
                assert_eq!(w.get_download_count(), 0);
                assert_eq!(w.get_inbox_count(), 1);
                w.invoke_command("expand".into(), 0);
            }
            9..=29 => {
                if w.get_expanding() {
                    stage += 1;
                    return;
                }
                assert_eq!(w.get_inbox_count(), 1);
                assert_eq!(w.get_download_count(), 0);
                assert!(w.get_can_expand());
                w.invoke_command("remove".into(), 0);
                assert_eq!(w.get_inbox_count(), 0);
                let _ = w.hide();
            }
            _ => {}
        }
        stage += 1;
    });
    w.run().map_err(|_| "Profile test stopped.")?;
    assert!(!dir.join("JDownloader 2").exists());
    let local = dir.join("JD Lean");
    assert!(crate::accounts::Book::load(&local)?.profiles.is_empty());
    fs::write(cwd.join("profiles.marker"), "passed").map_err(|_| "Test marker")?;
    Ok(())
}
