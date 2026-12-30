//! The menu describes the selection. Existing commands still own all side effects.
use crate::{ActionItem, Desk};
use slint::{ComponentHandle, VecModel};
use std::rc::Rc;

fn action(id: &str, label: &str, hint: &str, divider: bool) -> ActionItem {
    ActionItem {
        id: id.into(),
        label: label.into(),
        hint: hint.into(),
        divider,
    }
}
fn items(w: &Desk, group: i32) -> Vec<ActionItem> {
    if w.get_select_count() == 0 || w.get_loading() || w.get_closing() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if w.get_can_open() {
        out.push(action("folder", "Open folder", "Enter", false));
    }
    if group >= 0 {
        out.push(action(
            "toggle",
            if w.get_panel() == group {
                "Collapse package"
            } else {
                "Expand package"
            },
            "",
            false,
        ));
    }
    if w.get_transfers() {
        let mut section = !out.is_empty();
        if w.get_collecting() {
            if w.get_can_expand() || w.get_expanding() {
                out.push(action(
                    "expand",
                    if w.get_expanding() {
                        "Cancel expansion"
                    } else {
                        "Expand links"
                    },
                    "",
                    section,
                ));
                section = false;
            }
            if !w.get_needs_expand() && !w.get_expanding() {
                out.push(action("start-links", "Start downloads", "", section));
                out.push(action("move-links", "Move to Downloads paused", "", false));
            }
            section = false;
        } else if w.get_can_resume() {
            out.push(action("resume", "Resume / retry", "", section));
            section = false;
        }
        if w.get_can_return() {
            out.push(action("return-links", "Move to LinkGrabber", "", section));
            section = false;
        }
        if w.get_can_pause() {
            out.push(action("pause", "Pause", "", section));
            section = false;
        }
        if w.get_can_quality() {
            out.push(action("quality", "Video quality…", "", section));
            section = false;
        }
        if w.get_can_firefox() {
            out.push(action("firefox", "View on YouTube", "↗", section));
            section = false;
        }
        if w.get_can_name() {
            out.push(action("find-names", "Find filenames", "", section));
            section = false;
        }
        if w.get_can_torbox() {
            out.push(action("torbox-web", "Send to TorBox…", "", section));
            section = false;
        }
        if w.get_can_zip() {
            out.push(action("extract", "Extract…", "", section));
            section = false;
        }
        if w.get_editable() {
            out.push(action("edit", "Edit download…", "", section));
        }
        out.push(action("priority", "Priority and order…", "", true));
        out.push(action("package", "Package…", "", false));
        out.push(action("remove", "Remove from list…", "Del", true));
    } else {
        out.push(action("copy", "Copy selected links…", "", !out.is_empty()));
        if w.get_select_count() == 1 {
            out.push(action("fresh", "Add with new link…", "", false));
        }
        out.push(action(
            "group",
            if w.get_grouped() {
                "Show all packages"
            } else {
                "Show this package"
            },
            "",
            false,
        ));
        out.push(action("reload", "Refresh saved list", "", true));
    }
    out
}
pub fn bind(w: &Desk) {
    let weak = w.as_weak();
    w.on_action_items(move |group| {
        let Some(w) = weak.upgrade() else {
            return Default::default();
        };
        Rc::new(VecModel::from(items(&w, group))).into()
    });
}
