//! Which sections of the agents panel are shown. A user preference, so it lives in the state dir (`sidebar.json`)
//! rather than in the daemon's workspace: it outlasts the daemon too. Read once at start, written only on a change.
//!
//! A hidden section does no work at all: no system sampling, no git polling, no notes or folder IO, no card animation.

use egui::{Popup, PopupCloseBehavior, RichText, Ui};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sections {
    /// working / need you / idle counts at the top.
    pub counters: bool,
    /// CPU graph, RAM, scuttle's memory, free disk.
    pub stats: bool,
    /// Claude session and subagent cards.
    pub agents: bool,
    /// Branch list and commit graph.
    pub git: bool,
    pub notes: bool,
    /// Folder tree of the project.
    pub files: bool,
}

const ALL: Sections = Sections { counters: true, stats: true, agents: true, git: true, notes: true, files: true };

fn path() -> std::path::PathBuf {
    crate::proto::base_dir().join("sidebar.json")
}

impl Sections {
    /// The saved choice; everything shown when there is none. Only hidden sections are stored, so a section added
    /// later starts out visible.
    pub fn load() -> Self {
        let v = std::fs::read_to_string(path()).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).unwrap_or_default();
        Self::from_hidden(v["hidden"].as_array().into_iter().flatten().filter_map(|h| h.as_str()))
    }

    fn from_hidden<'a>(hidden: impl Iterator<Item = &'a str>) -> Self {
        let mut s = ALL;
        for h in hidden {
            if let Some(b) = s.field(h) {
                *b = false;
            }
        }
        s
    }

    fn field(&mut self, name: &str) -> Option<&mut bool> {
        Some(match name {
            "counters" => &mut self.counters,
            "stats" => &mut self.stats,
            "agents" => &mut self.agents,
            "git" => &mut self.git,
            "notes" => &mut self.notes,
            "files" => &mut self.files,
            _ => return None,
        })
    }

    fn hidden(&self) -> Vec<&'static str> {
        [("counters", self.counters), ("stats", self.stats), ("agents", self.agents), ("git", self.git), ("notes", self.notes), ("files", self.files)]
            .into_iter()
            .filter(|(_, on)| !on)
            .map(|(n, _)| n)
            .collect()
    }

    fn save(&self) {
        let _ = std::fs::create_dir_all(crate::proto::base_dir());
        let _ = std::fs::write(path(), serde_json::json!({ "hidden": self.hidden() }).to_string());
    }

    /// Every section hidden: the panel would be empty but for notices.
    pub fn none(&self) -> bool {
        !(self.counters || self.stats || self.agents || self.git || self.notes || self.files)
    }

    /// One checkbox per section (the menu stays open, to flip several). Saves right away on a change.
    pub fn menu(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Show in the agents panel").weak().size(11.5));
        let before = *self;
        ui.checkbox(&mut self.counters, "Counts (working / need you / idle)");
        ui.checkbox(&mut self.stats, "System stats");
        ui.checkbox(&mut self.agents, "Agent cards");
        ui.checkbox(&mut self.git, "Git branches and graph");
        ui.checkbox(&mut self.files, "Files (folder tree)");
        ui.checkbox(&mut self.notes, "Notes");
        ui.separator();
        ui.label(RichText::new("Hidden sections do no work.\nRight-click the panel to get here.").weak().size(11.0));
        if *self != before {
            if before.notes && !self.notes {
                // The editor is gone: the terminal gets the keyboard back.
                ui.memory_mut(|m| m.surrender_focus(crate::notes::edit_id()));
            }
            self.save();
        }
    }

    /// The menu as a small "⋯" button. The popup machinery only runs while the menu is open (or opening).
    pub fn button(&mut self, ui: &mut Ui) {
        let r = ui.small_button("⋯").on_hover_ui(|ui| {
            ui.label("Choose what the agents panel shows");
        });
        if r.clicked() || Popup::is_id_open(ui.ctx(), Popup::default_response_id(&r)) {
            Popup::menu(&r).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| self.menu(ui));
        }
    }

    /// The menu on a right-click anywhere in `resp` (a container: its children keep their own clicks).
    pub fn context_menu(&mut self, resp: &egui::Response) {
        // Not when the click opened a child's own menu (a folder in the files section).
        let opening = resp.container_secondary_clicked() && !Popup::is_any_open(&resp.ctx);
        if !opening && !Popup::is_id_open(&resp.ctx, Popup::default_response_id(resp)) {
            return;
        }
        Popup::menu(resp)
            .open_memory(opening.then_some(egui::SetOpenCommand::Bool(true)))
            .at_pointer_fixed()
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.menu(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_names_round_trip() {
        assert_eq!(Sections::from_hidden(std::iter::empty()), ALL);
        let s = Sections::from_hidden(["stats", "git", "bogus"].into_iter());
        assert!(!s.stats && !s.git && s.counters && s.agents && s.notes);
        assert_eq!(s.hidden(), vec!["stats", "git"]);
        assert_eq!(Sections::from_hidden(s.hidden().into_iter()), s);
        assert!(Sections::from_hidden(["counters", "stats", "agents", "git", "notes", "files"].into_iter()).none());
    }
}
