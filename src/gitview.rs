//! Git history for the project the focused Claude session works in: a branch overview plus a lane graph.
//!
//! A background thread polls `git` (never blocking the UI, never opening a console window) and the UI only
//! paints the result. Everything the UI needs per row (lanes, colors, emphasis, ref chips) is computed here,
//! once per change, by pure code (`build`, `layout`) that is unit-tested.

use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Most commits read into the graph.
const MAX_COMMITS: usize = 150;
/// Most local branches read (newest first); the rest are only counted as "more".
const MAX_BRANCHES: usize = 30;
/// Branch names that form the trunk: they claim history first, so they keep their color all the way down.
const TRUNKS: [&str; 5] = ["main", "master", "trunk", "develop", "dev"];
/// Color of history that belongs to no current branch (e.g. a merged branch that was deleted).
pub const ANON: u8 = 255;
/// Color of a detached HEAD.
pub const DETACHED: u8 = 254;
/// Ref chips shown per commit before collapsing the rest into "+N".
const MAX_CHIPS: usize = 3;

#[derive(Clone, Debug, Default)]
pub struct Commit {
    pub hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub age: String,
    pub refs: Vec<String>,
    pub subject: String,
    /// "3d · author", ready to paint.
    pub meta: String,
    /// Color of the branch this commit belongs to (first-parent ownership, trunks first).
    pub owner: u8,
    /// 2: on HEAD's first-parent line, 1: otherwise reachable from HEAD, 0: not part of HEAD.
    pub reach: u8,
    pub chips: Vec<Chip>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipKind {
    /// The checked-out branch.
    Head,
    /// HEAD pointing straight at a commit.
    Detached,
    Local,
    Remote,
    Tag,
    /// "+N" for refs that did not fit.
    More,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub text: String,
    pub color: u8,
    pub kind: ChipKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Branch {
    pub name: String,
    /// Short hash of the tip.
    pub tip: String,
    pub color: u8,
    pub current: bool,
    /// Upstream, e.g. `origin/main` (empty when none).
    pub upstream: String,
    pub up_ahead: u32,
    pub up_behind: u32,
    pub up_gone: bool,
    /// Commits only in this branch / only in HEAD (`None` when git could not tell).
    pub vs_head: Option<(u32, u32)>,
    pub age: String,
    pub subject: String,
    /// Ready-to-paint labels: upstream state ("✔", "↑2↓1", "gone"), and commits ahead/behind HEAD ("+3", "−5").
    pub up_label: String,
    pub ahead_label: String,
    pub behind_label: String,
}

impl Branch {
    fn make_labels(&mut self) {
        self.up_label = if self.upstream.is_empty() {
            String::new()
        } else if self.up_gone {
            "gone".into()
        } else if self.up_ahead == 0 && self.up_behind == 0 {
            "✔".into()
        } else {
            let mut s = String::new();
            if self.up_ahead > 0 {
                s.push_str(&format!("↑{}", self.up_ahead));
            }
            if self.up_behind > 0 {
                s.push_str(&format!("↓{}", self.up_behind));
            }
            s
        };
        (self.ahead_label, self.behind_label) = match self.vs_head {
            Some((0, 0)) => (String::new(), "same".into()),
            Some((0, _)) => (String::new(), "merged".into()),
            Some((a, b)) => (format!("+{a}"), format!("−{b}")),
            None => (String::new(), String::new()),
        };
    }
}

#[derive(Clone, Debug, Default)]
pub struct GitState {
    /// The directory this state was fetched for.
    pub dir: String,
    /// Repository root; `None` when the directory is not inside a git repository.
    pub root: Option<String>,
    /// Checked-out branch; empty when HEAD is detached.
    pub branch: String,
    /// Short hash of HEAD (empty before the first commit).
    pub head: String,
    pub detached: bool,
    pub dirty: usize,
    /// Current branch first, then trunks, then newest first.
    pub branches: Vec<Branch>,
    /// "5 branches ·" for the header (empty for a single branch).
    pub branches_label: String,
    pub commits: Vec<Commit>,
    pub rows: Vec<GraphRow>,
    /// Widest the graph gets, in lanes.
    pub lanes: usize,
}

impl GitState {
    pub fn branch_by_color(&self, color: u8) -> Option<&Branch> {
        self.branches.iter().find(|b| b.color == color)
    }
}

/// One line piece in a row: the lane it sits in, its color and its emphasis (0 dim, 1 normal, 2 HEAD's line).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Seg {
    pub lane: u8,
    pub color: u8,
    pub emph: u8,
}

/// Geometry of one commit row. Lanes ("slots") keep a stable column for as long as they live.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphRow {
    pub node: usize,
    pub color: u8,
    pub emph: u8,
    /// The node's own lane coming in from above (`None` for a branch tip).
    pub top: Option<Seg>,
    /// Other lanes ending in this commit: children on other branches forked here.
    pub joins: Vec<Seg>,
    /// Lanes that simply pass through this row.
    pub pass: Vec<Seg>,
    /// Lanes the commit's parents continue in (edges from the node downwards); more than one = merge.
    pub parents: Vec<Seg>,
}

impl GraphRow {
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
    pub fn is_fork(&self) -> bool {
        !self.joins.is_empty()
    }
}

#[derive(Clone)]
struct Lane {
    hash: String,
    color: u8,
    emph: u8,
}

/// Lane layout. A branch keeps its own lane down to the commit it forked from, where the lanes converge
/// (so fork points show at the real fork commit); a merge's other parents open lanes of the merged branch's color.
pub fn layout(commits: &[Commit]) -> (Vec<GraphRow>, usize) {
    let index: HashMap<&str, usize> = commits.iter().enumerate().map(|(i, c)| (c.hash.as_str(), i)).collect();
    let mut lanes: Vec<Option<Lane>> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    let mut widest = 0;
    let seg = |lanes: &[Option<Lane>], i: usize| {
        let l = lanes[i].as_ref().expect("live lane");
        Seg { lane: i.min(255) as u8, color: l.color, emph: l.emph }
    };
    for c in commits {
        let matching: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.as_ref().is_some_and(|l| l.hash == c.hash))
            .map(|(i, _)| i)
            .collect();
        // Converging lanes collapse into the leftmost one, which keeps the graph narrow.
        let node = matching.first().copied();
        let top = node.map(|n| seg(&lanes, n));
        let joins: Vec<Seg> = matching.iter().filter(|&&i| Some(i) != node).map(|&i| seg(&lanes, i)).collect();
        let pass: Vec<Seg> = (0..lanes.len()).filter(|i| lanes[*i].is_some() && !matching.contains(i)).map(|i| seg(&lanes, i)).collect();
        for &i in &matching {
            lanes[i] = None;
        }
        // A free slot, not one that just ended in this row (that would draw as a kink through the node).
        let free = |lanes: &mut Vec<Option<Lane>>| match (0..lanes.len()).find(|i| lanes[*i].is_none() && !matching.contains(i)) {
            Some(i) => i,
            None => {
                lanes.push(None);
                lanes.len() - 1
            }
        };
        let node = node.unwrap_or_else(|| free(&mut lanes));
        let mut parents = Vec::with_capacity(c.parents.len());
        for (k, p) in c.parents.iter().enumerate() {
            if k == 0 {
                lanes[node] = Some(Lane { hash: p.clone(), color: c.owner, emph: c.reach });
                parents.push(seg(&lanes, node));
            } else if let Some(j) = lanes.iter().position(|l| l.as_ref().is_some_and(|l| l.hash == *p)) {
                // merged-in parent already has a lane: the edge joins it, emphasized as the merge itself
                parents.push(Seg { emph: c.reach.min(1), ..seg(&lanes, j) });
            } else {
                let j = free(&mut lanes);
                let color = index.get(p.as_str()).map_or(c.owner, |&i| commits[i].owner);
                lanes[j] = Some(Lane { hash: p.clone(), color, emph: c.reach.min(1) });
                parents.push(seg(&lanes, j));
            }
        }
        widest = widest.max(lanes.len()).max(node + 1);
        while lanes.last().is_some_and(|l| l.is_none()) {
            lanes.pop();
        }
        rows.push(GraphRow { node, color: c.owner, emph: c.reach, top, joins, pass, parents });
    }
    (rows, widest.max(1))
}

/// Colors branches (trunks, then the current branch, then newest first) and orders them for display
/// (current first). Returns the number of trunk branches.
fn color_branches(branches: &mut Vec<Branch>) -> usize {
    // branches arrive newest first, and ties keep that order
    sort_by_u32(branches, |b| match TRUNKS.iter().position(|t| *t == b.name) {
        Some(r) => r as u32,
        None if b.current => 100,
        None => 200,
    });
    for (rank, b) in branches.iter_mut().enumerate() {
        b.color = rank.min(250) as u8;
    }
    let trunks = branches.iter().filter(|b| TRUNKS.contains(&b.name.as_str())).count();
    sort_by_u32(branches, |b| ((!b.current as u32) << 8) | b.color as u32);
    trunks
}

/// Stable sort by a `u32` key. All sorts here share this one small instantiation (binary size).
fn sort_by_u32<T>(v: &mut Vec<T>, key: impl Fn(&T) -> u32) {
    let mut keys: Vec<(u32, usize)> = v.iter().enumerate().map(|(i, x)| (key(x), i)).collect();
    keys.sort_unstable();
    let mut slots: Vec<Option<T>> = v.drain(..).map(Some).collect();
    v.extend(keys.iter().filter_map(|&(_, i)| slots[i].take()));
}

/// Everything derived from the raw log and branch list: colors, ownership, reachability, chips and lanes.
/// `head` is HEAD's full hash ("" before the first commit).
pub fn build(mut commits: Vec<Commit>, branches: &mut Vec<Branch>, head: &str, detached: bool) -> (Vec<Commit>, Vec<GraphRow>, usize) {
    let trunks = color_branches(branches);
    let bs: &[Branch] = branches;
    let local: HashMap<&str, usize> = bs.iter().enumerate().map(|(i, b)| (b.name.as_str(), i)).collect();
    let upstream: HashMap<&str, usize> = bs.iter().enumerate().filter(|(_, b)| !b.upstream.is_empty()).map(|(i, b)| (b.upstream.as_str(), i)).collect();
    let index: HashMap<&str, usize> = commits.iter().enumerate().map(|(i, c)| (c.hash.as_str(), i)).collect();

    // Ownership: each tip claims its unclaimed first-parent chain, in priority order
    // (key: priority << 8 | color; trunks, then a detached HEAD, then the other branches, then upstreams).
    let mut tips: Vec<(u32, usize)> = Vec::new();
    for (i, c) in commits.iter().enumerate() {
        for r in &c.refs {
            let key = |prio: u32, color: u8| (prio << 8 | color as u32, i);
            if r == "HEAD" {
                tips.push(key(trunks as u32 * 2, DETACHED));
            } else if let Some(&b) = local.get(ref_name(r)) {
                tips.push(key(bs[b].color as u32 * 2 + 1, bs[b].color));
            } else if let Some(&b) = upstream.get(r.as_str()) {
                tips.push(key(1000 + bs[b].color as u32, bs[b].color));
            }
        }
    }
    tips.sort_unstable();
    let mut owner: Vec<Option<u8>> = vec![None; commits.len()];
    let claim = |owner: &mut Vec<Option<u8>>, mut i: usize, color: u8| {
        while owner[i].is_none() {
            owner[i] = Some(color);
            match commits[i].parents.first().and_then(|p| index.get(p.as_str())) {
                Some(&j) => i = j,
                None => break,
            }
        }
    };
    for &(key, i) in &tips {
        claim(&mut owner, i, key as u8);
    }
    for i in 0..commits.len() {
        claim(&mut owner, i, ANON);
    }

    // Reachability from HEAD: its first-parent line, then everything else it contains.
    let mut reach = vec![0u8; commits.len()];
    match index.get(head) {
        Some(&h) => {
            let mut i = h;
            loop {
                reach[i] = 2;
                match commits[i].parents.first().and_then(|p| index.get(p.as_str())) {
                    Some(&j) if reach[j] == 0 => i = j,
                    _ => break,
                }
            }
            let mut stack: Vec<usize> = (0..commits.len()).filter(|&i| reach[i] == 2).collect();
            while let Some(i) = stack.pop() {
                for p in &commits[i].parents {
                    if let Some(&j) = index.get(p.as_str()) {
                        if reach[j] == 0 {
                            reach[j] = 1;
                            stack.push(j);
                        }
                    }
                }
            }
        }
        // HEAD outside the window read (or unborn): dim nothing.
        None => reach.fill(1),
    }

    let chips: Vec<Vec<Chip>> = commits.iter().map(|c| chips_for(&c.refs, bs, &local, &upstream, detached)).collect();
    for b in branches.iter_mut() {
        b.make_labels();
    }
    for (i, (c, ch)) in commits.iter_mut().zip(chips).enumerate() {
        c.meta = format!("{} · {}", c.age, crate::events::trunc(&c.author, 12));
        c.owner = owner[i].unwrap_or(ANON);
        c.reach = reach[i];
        c.chips = ch;
    }
    let (rows, lanes) = layout(&commits);
    (commits, rows, lanes)
}

/// Ref name without the `HEAD -> ` prefix.
fn ref_name(r: &str) -> &str {
    r.strip_prefix("HEAD -> ").unwrap_or(r)
}

fn chips_for(refs: &[String], bs: &[Branch], local: &HashMap<&str, usize>, upstream: &HashMap<&str, usize>, detached: bool) -> Vec<Chip> {
    let mut out: Vec<Chip> = Vec::new();
    for r in refs {
        let chip = if let Some(b) = r.strip_prefix("HEAD -> ") {
            Chip { text: b.into(), color: local.get(b).map_or(ANON, |&b| bs[b].color), kind: ChipKind::Head }
        } else if r == "HEAD" {
            if !detached {
                continue;
            }
            Chip { text: "HEAD".into(), color: DETACHED, kind: ChipKind::Detached }
        } else if let Some(t) = r.strip_prefix("tag: ") {
            Chip { text: format!("🏷 {t}"), color: ANON, kind: ChipKind::Tag }
        } else if let Some(&b) = local.get(r.as_str()) {
            Chip { text: r.clone(), color: bs[b].color, kind: ChipKind::Local }
        } else if r.ends_with("/HEAD") {
            continue;
        } else if let Some(&b) = upstream.get(r.as_str()) {
            // An upstream sitting on its local branch's tip adds nothing: the overview says "in sync".
            let b = &bs[b];
            if !b.up_gone && b.up_ahead == 0 && b.up_behind == 0 {
                continue;
            }
            Chip { text: r.clone(), color: b.color, kind: ChipKind::Remote }
        } else if r.contains('/') && !local.contains_key(r.as_str()) {
            Chip { text: r.clone(), color: ANON, kind: ChipKind::Remote }
        } else {
            Chip { text: r.clone(), color: ANON, kind: ChipKind::Local }
        };
        out.push(chip);
    }
    let rank = |k: ChipKind| -> u32 {
        match k {
            ChipKind::Head | ChipKind::Detached => 0,
            ChipKind::Local => 1,
            ChipKind::Remote => 2,
            ChipKind::Tag => 3,
            ChipKind::More => 4,
        }
    };
    sort_by_u32(&mut out, |c| rank(c.kind) << 8 | c.color as u32);
    if out.len() > MAX_CHIPS {
        let extra = out.len() - (MAX_CHIPS - 1);
        out.truncate(MAX_CHIPS - 1);
        out.push(Chip { text: format!("+{extra}"), color: ANON, kind: ChipKind::More });
    }
    out
}

/// "3 days ago" -> "3d", "2 years, 3 months ago" -> "2y".
pub fn short_age(s: &str) -> String {
    let first = s.split(',').next().unwrap_or(s);
    let mut it = first.split_whitespace();
    let (Some(n), Some(unit)) = (it.next(), it.next()) else { return s.to_string() };
    if n.parse::<u32>().is_err() {
        return s.to_string();
    }
    let u = match unit.trim_end_matches('s') {
        "second" => "s",
        "minute" => "m",
        "hour" => "h",
        "day" => "d",
        "week" => "w",
        "month" => "mo",
        "year" => "y",
        _ => return s.to_string(),
    };
    format!("{n}{u}")
}

/// `[ahead 1, behind 2]` -> (1, 2, gone=false); `[gone]` -> (0, 0, true).
fn parse_track(s: &str) -> (u32, u32, bool) {
    let s = s.trim().trim_start_matches('[').trim_end_matches(']');
    let (mut a, mut b) = (0, 0);
    for part in s.split(',') {
        let mut it = part.split_whitespace();
        match (it.next(), it.next().and_then(|n| n.parse().ok())) {
            (Some("ahead"), Some(n)) => a = n,
            (Some("behind"), Some(n)) => b = n,
            _ => {}
        }
    }
    (a, b, s == "gone")
}

/// Runs git; returns (success, stdout).
fn git_out(dir: &str, args: &[&str]) -> Option<(bool, String)> {
    let out = crate::platform::hide_console(&mut Command::new("git"))
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    Some((out.status.success(), String::from_utf8_lossy(&out.stdout).to_string()))
}

fn git(dir: &str, args: &[&str]) -> Option<String> {
    git_out(dir, args).and_then(|(ok, s)| ok.then_some(s))
}

fn ref_format(ahead_behind: bool) -> String {
    let f = [
        "%(refname:short)",
        "%(objectname)",
        "%(HEAD)",
        "%(upstream)",
        "%(upstream:short)",
        "%(upstream:track)",
        "%(committerdate:relative)",
        if ahead_behind { "%(ahead-behind:HEAD)" } else { "" },
        "%(subject)",
    ];
    format!("--format={}", f.join("%1f"))
}

/// Incremental poller: cheap queries every time, the log and the layout only when a ref moved.
#[derive(Default)]
pub struct Poller {
    key: String,
    pub state: Arc<GitState>,
}

impl Poller {
    /// Returns true when the state changed.
    pub fn poll(&mut self, dir: &str) -> bool {
        // root, HEAD hash, branch name ("HEAD" when detached) in one call; before the first commit only the root.
        let Some((ok, rp)) = git_out(dir, &["rev-parse", "--show-toplevel", "HEAD", "--abbrev-ref", "HEAD"]) else {
            return self.reset();
        };
        let mut lines = rp.lines();
        let root = lines.next().unwrap_or("").trim().to_string();
        if root.is_empty() {
            return self.reset();
        }
        let (head, branch) = if ok {
            (lines.next().unwrap_or("").trim().to_string(), lines.next().unwrap_or("").trim().to_string())
        } else {
            (String::new(), git(dir, &["symbolic-ref", "--short", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default())
        };
        let detached = branch == "HEAD";
        let dirty = git(dir, &["status", "--porcelain"]).map(|s| s.lines().count()).unwrap_or(0);
        let count = format!("--count={}", MAX_BRANCHES + 1);
        let fmt = ref_format(!head.is_empty());
        let mut refs = git(dir, &["for-each-ref", "--sort=-committerdate", &count, &fmt, "refs/heads"]);
        if refs.is_none() {
            // git older than 2.41 has no ahead-behind atom
            refs = git(dir, &["for-each-ref", "--sort=-committerdate", &count, &ref_format(false), "refs/heads"]);
        }
        let refs = refs.unwrap_or_default();
        let key = format!("{root}\n{head}\n{branch}\n{refs}");
        if key == self.key {
            if self.state.dirty == dirty {
                return false;
            }
            Arc::make_mut(&mut self.state).dirty = dirty;
            return true;
        }
        self.key = key;

        let mut branches = Vec::new();
        let mut full_refs = vec!["HEAD".to_string()];
        let mut more = false;
        for line in refs.lines() {
            let f: Vec<&str> = line.split('\u{1f}').collect();
            if f.len() < 9 {
                continue;
            }
            if branches.len() == MAX_BRANCHES {
                more = true;
                break;
            }
            let (up_ahead, up_behind, up_gone) = parse_track(f[5]);
            let vs_head = f[7].split_once(' ').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            branches.push(Branch {
                name: f[0].to_string(),
                tip: f[1].chars().take(7).collect(),
                current: f[2] == "*",
                upstream: f[4].to_string(),
                up_ahead,
                up_behind,
                up_gone,
                vs_head,
                age: short_age(f[6]),
                subject: f[8].to_string(),
                ..Default::default()
            });
            full_refs.push(format!("refs/heads/{}", f[0]));
            if !f[3].is_empty() && !up_gone {
                full_refs.push(f[3].to_string());
            }
        }
        if head.is_empty() {
            full_refs.remove(0);
        }
        let commits = if full_refs.is_empty() {
            Vec::new()
        } else {
            let n = MAX_COMMITS.to_string();
            let mut args = vec!["log", "--date-order", "-n", &n, "--pretty=format:%H%x1f%P%x1f%an%x1f%ar%x1f%D%x1f%s"];
            args.extend(full_refs.iter().map(String::as_str));
            args.push("--");
            git(dir, &args).map(|log| parse_log(&log)).unwrap_or_default()
        };
        let (commits, rows, lanes) = build(commits, &mut branches, &head, detached);
        let branches_label = match branches.len() {
            0 | 1 => String::new(),
            n => format!("{n}{} branches ·", if more { "+" } else { "" }),
        };
        self.state = Arc::new(GitState {
            dir: dir.to_string(),
            root: Some(root),
            branch: if detached { String::new() } else { branch },
            head: head.chars().take(7).collect(),
            detached,
            dirty,
            branches,
            branches_label,
            commits,
            rows,
            lanes,
        });
        true
    }

    fn reset(&mut self) -> bool {
        let changed = self.state.root.is_some();
        self.key.clear();
        if changed {
            self.state = Arc::new(GitState::default());
        }
        changed
    }
}

fn parse_log(log: &str) -> Vec<Commit> {
    log.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\u{1f}').collect();
            (f.len() >= 6).then(|| Commit {
                hash: f[0].to_string(),
                parents: f[1].split_whitespace().map(String::from).collect(),
                author: f[2].to_string(),
                age: short_age(f[3]),
                refs: f[4].split(", ").filter(|s| !s.is_empty()).map(String::from).collect(),
                subject: f[5].to_string(),
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(test)]
fn fetch(dir: &str) -> GitState {
    let mut p = Poller::default();
    p.poll(dir);
    (*p.state).clone()
}

/// The work tree containing `dir` (the nearest ancestor with a `.git` entry), found without running git: a few
/// stats. For the notes while the git section, and with it the watcher, is hidden.
pub fn repo_root(dir: &str) -> Option<String> {
    if dir.is_empty() {
        return None;
    }
    let mut p = std::path::Path::new(dir);
    loop {
        if p.join(".git").exists() {
            return Some(p.to_string_lossy().into_owned());
        }
        p = p.parent()?;
    }
}

/// Polls git for whichever directory the UI last asked about, while the UI says the panel is visible.
pub struct Watcher {
    dir: Arc<Mutex<String>>,
    pub visible: Arc<AtomicBool>,
    rx: Receiver<Arc<GitState>>,
    pub state: Arc<GitState>,
}

impl Watcher {
    pub fn start(ctx: egui::Context) -> Self {
        let dir = Arc::new(Mutex::new(String::new()));
        let visible = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        {
            let (dir, visible) = (dir.clone(), visible.clone());
            std::thread::spawn(move || {
                let mut last_dir = String::new();
                let mut poller = Poller::default();
                loop {
                    let d = dir.lock().unwrap().clone();
                    // Only a change is sent (and repainted); an idle repo costs three small git calls per poll.
                    // Moving to another directory of the same repo is a change too: the notes panel waits until
                    // the state is for the directory it is showing.
                    if !d.is_empty() && visible.load(Ordering::Relaxed) {
                        let changed = poller.poll(&d);
                        let moved = poller.state.dir != d;
                        if moved {
                            Arc::make_mut(&mut poller.state).dir = d.clone();
                        }
                        if changed || moved {
                            let _ = tx.send(poller.state.clone());
                            ctx.request_repaint();
                        }
                    }
                    // poll quickly right after the directory changes, then every few seconds
                    let wait = if d != last_dir { 300 } else { 3000 };
                    last_dir = d;
                    std::thread::sleep(Duration::from_millis(wait));
                }
            });
        }
        Self { dir, visible, rx, state: Arc::default() }
    }

    pub fn set_dir(&self, d: &str) {
        let mut cur = self.dir.lock().unwrap();
        if *cur != d {
            *cur = d.to_string();
        }
    }

    /// Pull in the newest result, if any.
    pub fn update(&mut self) {
        while let Ok(s) = self.rx.try_recv() {
            self.state = s;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(h: &str, parents: &[&str]) -> Commit {
        Commit { hash: h.into(), parents: parents.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    fn cr(h: &str, parents: &[&str], refs: &[&str]) -> Commit {
        Commit { refs: refs.iter().map(|s| s.to_string()).collect(), ..c(h, parents) }
    }

    fn br(name: &str, current: bool) -> Branch {
        Branch { name: name.into(), current, ..Default::default() }
    }

    #[test]
    fn repo_root_without_git() {
        let here = env!("CARGO_MANIFEST_DIR");
        let root = repo_root(&std::path::Path::new(here).join("src").to_string_lossy()).expect("the crate is in a work tree");
        assert!(std::path::Path::new(&root).join(".git").exists());
        assert!(std::path::Path::new(here).starts_with(&root));
        assert_eq!(repo_root(""), None);
    }

    fn lanes(segs: &[Seg]) -> Vec<u8> {
        segs.iter().map(|s| s.lane).collect()
    }

    #[test]
    fn linear_history_stays_in_one_lane() {
        let (rows, w) = layout(&[c("c", &["b"]), c("b", &["a"]), c("a", &[])]);
        assert_eq!(w, 1);
        assert!(rows.iter().all(|r| r.node == 0 && r.pass.is_empty() && r.joins.is_empty()));
        assert_eq!(lanes(&rows[0].parents), vec![0]);
        assert!(rows[0].top.is_none() && rows[1].top.is_some() && rows[2].top.is_some());
        assert!(rows[2].parents.is_empty());
    }

    #[test]
    fn merge_opens_a_second_lane_and_both_sides_meet_at_the_fork() {
        // m merges (p1=a-side, p2=b-side); both descend from base
        let (rows, w) = layout(&[c("m", &["a", "b"]), c("a", &["base"]), c("b", &["base"]), c("base", &[])]);
        assert_eq!(w, 2);
        assert!(rows[0].is_merge());
        assert_eq!(lanes(&rows[0].parents), vec![0, 1]); // second parent opens lane 1
        assert_eq!(rows[1].node, 0);
        assert_eq!(lanes(&rows[1].pass), vec![1]); // lane 1 passes through `a`
        assert_eq!(rows[2].node, 1); // b sits in lane 1
        assert_eq!(lanes(&rows[2].pass), vec![0]);
        assert_eq!(lanes(&rows[2].parents), vec![1]); // b keeps its own lane down to base
        assert_eq!(rows[3].node, 0);
        assert!(rows[3].is_fork());
        assert_eq!(lanes(&rows[3].joins), vec![1]); // ...where the two lanes converge
        assert!(rows[3].pass.is_empty());
    }

    #[test]
    fn parallel_branch_tips_get_separate_lanes_until_their_fork() {
        let (rows, _) = layout(&[c("x", &["base"]), c("y", &["base"]), c("base", &[])]);
        assert_eq!(rows[0].node, 0);
        assert_eq!(rows[1].node, 1);
        assert!(rows[1].top.is_none()); // a tip
        assert_eq!(lanes(&rows[1].pass), vec![0]);
        assert_eq!(lanes(&rows[1].parents), vec![1]);
        assert_eq!(rows[2].node, 0);
        assert_eq!(lanes(&rows[2].joins), vec![1]);
    }

    #[test]
    fn branches_are_colored_trunk_first_and_listed_current_first() {
        let mut b = vec![br("feature", true), br("old", false), br("master", false)];
        let trunks = color_branches(&mut b);
        assert_eq!(trunks, 1);
        let names: Vec<&str> = b.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["feature", "master", "old"]);
        assert_eq!(b.iter().map(|b| b.color).collect::<Vec<_>>(), vec![1, 0, 2]);
    }

    /// master: base - m1 - M(merge of f2) ; feature (current): base - f1 - f2 - f3 ; topic: m1 - t1
    fn repo() -> (Vec<Commit>, Vec<Branch>) {
        let commits = vec![
            cr("f3", &["f2"], &["HEAD -> feature", "origin/feature"]),
            cr("t1", &["m1"], &["topic"]),
            cr("M", &["m1", "f2"], &["master", "origin/master"]),
            cr("f2", &["f1"], &[]),
            cr("m1", &["base"], &[]),
            cr("f1", &["base"], &["tag: v1"]),
            cr("base", &[], &[]),
        ];
        let mut feature = br("feature", true);
        feature.upstream = "origin/feature".into();
        feature.up_ahead = 0;
        let mut master = br("master", false);
        master.upstream = "origin/master".into();
        (commits, vec![feature, master, br("topic", false)])
    }

    #[test]
    fn ownership_reach_and_emphasis_follow_the_current_branch() {
        let (commits, mut branches) = repo();
        let (commits, rows, _) = build(commits, &mut branches, "f3", false);
        let col = |n: &str| branches.iter().find(|b| b.name == n).unwrap().color;
        let get = |h: &str| commits.iter().position(|c| c.hash == h).unwrap();
        // the trunk owns its first-parent line, the current branch only its own commits
        assert_eq!(commits[get("M")].owner, col("master"));
        assert_eq!(commits[get("m1")].owner, col("master"));
        assert_eq!(commits[get("base")].owner, col("master"));
        assert_eq!(commits[get("f3")].owner, col("feature"));
        assert_eq!(commits[get("f1")].owner, col("feature"));
        assert_eq!(commits[get("t1")].owner, col("topic"));
        // HEAD's first-parent line is 2, the rest of its history 1, other branches' work 0
        assert_eq!(commits[get("f3")].reach, 2);
        assert_eq!(commits[get("base")].reach, 2);
        assert_eq!(commits[get("M")].reach, 0);
        assert_eq!(commits[get("t1")].reach, 0);
        assert_eq!(commits[get("m1")].reach, 0);
        // rows carry it: the current lane is emphasized, master's merge is dim and its merged-in edge is feature-colored
        assert_eq!(rows[get("f3")].emph, 2);
        let m = &rows[get("M")];
        assert!(m.is_merge() && m.emph == 0);
        assert_eq!(m.parents[1].color, col("feature"));
        // the merged-in edge joins feature's own lane, which leads on to f2
        assert_eq!(m.parents[1].lane as usize, rows[get("f3")].node);
        assert_eq!(rows[get("f2")].top.unwrap().color, col("feature"));
        // master and topic fork from m1, feature and master from base: the lanes converge there
        assert!(rows[get("m1")].is_fork());
        assert!(rows[get("base")].is_fork());
        assert_eq!(rows[get("base")].color, col("master"));
    }

    #[test]
    fn merged_branch_side_is_reachable_but_not_the_main_line() {
        let (commits, mut branches) = repo();
        let (commits, rows, _) = build(commits, &mut branches, "M", false);
        let get = |h: &str| commits.iter().position(|c| c.hash == h).unwrap();
        assert_eq!(commits[get("M")].reach, 2);
        assert_eq!(commits[get("m1")].reach, 2);
        assert_eq!(commits[get("f2")].reach, 1); // merged in
        assert_eq!(commits[get("f3")].reach, 0); // feature moved on after the merge
        assert_eq!(rows[get("M")].parents[1].emph, 1);
    }

    #[test]
    fn chips_hide_synced_upstreams_and_put_head_first() {
        let (commits, mut branches) = repo();
        branches[1].up_behind = 2; // master not in sync with origin/master: its chip shows
        let (commits, _, _) = build(commits, &mut branches, "f3", false);
        let texts = |i: usize| commits[i].chips.iter().map(|c| (c.text.as_str(), c.kind)).collect::<Vec<_>>();
        assert_eq!(texts(0), vec![("feature", ChipKind::Head)]); // origin/feature in sync: hidden
        assert_eq!(texts(2), vec![("master", ChipKind::Local), ("origin/master", ChipKind::Remote)]);
        assert_eq!(texts(5), vec![("🏷 v1", ChipKind::Tag)]);
    }

    #[test]
    fn many_refs_collapse_into_more() {
        let refs = ["HEAD -> a", "b", "c", "d", "origin/x"];
        let commits = vec![cr("x", &[], &refs)];
        let mut branches = vec![br("a", true), br("b", false), br("c", false), br("d", false)];
        let (commits, _, _) = build(commits, &mut branches, "x", false);
        let ch = &commits[0].chips;
        assert_eq!(ch.len(), MAX_CHIPS);
        assert_eq!(ch[0].kind, ChipKind::Head);
        assert_eq!(ch.last().unwrap().text, "+3");
    }

    #[test]
    fn detached_head_gets_its_own_color_and_chip() {
        let commits = vec![cr("x", &["base"], &["master"]), cr("d", &["base"], &["HEAD"]), cr("base", &[], &[])];
        let mut branches = vec![br("master", false)];
        let (commits, rows, _) = build(commits, &mut branches, "d", true);
        assert_eq!(commits[1].owner, DETACHED);
        assert_eq!(commits[1].chips[0].kind, ChipKind::Detached);
        assert_eq!(commits[1].reach, 2);
        assert_eq!(commits[0].reach, 0);
        assert_eq!(rows[1].emph, 2);
    }

    #[test]
    fn single_branch_repo_is_one_emphasized_lane() {
        let commits = vec![cr("b", &["a"], &["HEAD -> main"]), cr("a", &[], &[])];
        let mut branches = vec![br("main", true)];
        let (commits, rows, w) = build(commits, &mut branches, "b", false);
        assert_eq!(w, 1);
        assert!(commits.iter().all(|c| c.owner == 0 && c.reach == 2));
        assert!(rows.iter().all(|r| r.emph == 2));
    }

    #[test]
    fn branch_labels_are_precomputed() {
        let mut b = Branch { upstream: "origin/x".into(), up_ahead: 2, up_behind: 1, vs_head: Some((3, 5)), ..br("x", false) };
        b.make_labels();
        assert_eq!((b.up_label.as_str(), b.ahead_label.as_str(), b.behind_label.as_str()), ("↑2↓1", "+3", "−5"));
        let mut b = Branch { upstream: "origin/x".into(), vs_head: Some((0, 4)), ..br("x", false) };
        b.make_labels();
        assert_eq!((b.up_label.as_str(), b.ahead_label.as_str(), b.behind_label.as_str()), ("✔", "", "merged"));
    }

    #[test]
    fn ages_and_tracking_are_parsed() {
        assert_eq!(short_age("80 minutes ago"), "80m");
        assert_eq!(short_age("1 day ago"), "1d");
        assert_eq!(short_age("2 years, 3 months ago"), "2y");
        assert_eq!(short_age("4 months ago"), "4mo");
        assert_eq!(short_age("in the future"), "in the future");
        assert_eq!(parse_track("[ahead 1, behind 2]"), (1, 2, false));
        assert_eq!(parse_track("[behind 5]"), (0, 5, false));
        assert_eq!(parse_track("[gone]"), (0, 0, true));
        assert_eq!(parse_track(""), (0, 0, false));
    }

    #[test]
    fn fetch_outside_a_repo_is_empty() {
        let d = std::env::temp_dir().join("ct-not-a-repo-test");
        let _ = std::fs::create_dir_all(&d);
        assert!(fetch(d.to_str().unwrap()).root.is_none());
    }

    /// End to end against a real throwaway repository: branches, a merge, ahead/behind.
    #[test]
    fn fetch_reads_branches_and_merges() {
        let d = std::env::temp_dir().join(format!("ct-gitview-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let dir = d.to_str().unwrap();
        let run = |args: &[&str]| {
            let mut a = vec!["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
            a.extend_from_slice(args);
            assert!(git(dir, &a).is_some(), "git {args:?}");
        };
        let empty = |m: &str| run(&["commit", "-q", "--allow-empty", "-m", m]);
        run(&["init", "-q", "-b", "main"]);
        assert!(fetch(dir).root.is_some() && fetch(dir).commits.is_empty()); // unborn: a repo, no commits
        empty("base");
        run(&["checkout", "-q", "-b", "feature"]);
        empty("f1");
        empty("f2");
        run(&["checkout", "-q", "main"]);
        empty("m1");
        run(&["merge", "-q", "--no-ff", "--no-edit", "feature"]);
        run(&["checkout", "-q", "feature"]);
        empty("f3");
        let st = fetch(dir);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(st.branch, "feature");
        assert!(!st.detached);
        assert_eq!(st.branches[0].name, "feature");
        assert!(st.branches[0].current);
        let main = st.branches.iter().find(|b| b.name == "main").unwrap();
        assert_eq!(main.color, 0);
        assert_eq!(main.vs_head, Some((2, 1))); // m1 + merge not in feature; f3 not in main
        assert_eq!(st.commits.len(), 6);
        let merge = st.commits.iter().position(|c| c.parents.len() == 2).unwrap();
        assert!(st.rows[merge].is_merge());
        let f3 = st.commits.iter().position(|c| c.subject == "f3").unwrap();
        assert_eq!(st.commits[f3].chips[0].kind, ChipKind::Head);
        assert_eq!(st.rows[f3].emph, 2);
        assert_eq!(st.rows[merge].emph, 0); // main's merge is not part of feature
    }
}
