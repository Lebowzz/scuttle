//! Document viewer panes: rendered markdown, a readable preview of HTML (converted to markdown), and any other text
//! file as highlighted code (`codeview`).
//!
//! A doc lives either in a tab's layout like any pane, or detached in its own native window. It reloads
//! itself when the file changes on disk, so a file Claude keeps editing stays current.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use egui::{Color32, RichText, Ui};
use egui_commonmark::{CommonMarkCache, CommonMarkScrollOptions, CommonMarkViewer};

use crate::codeview::Code;
use crate::html2md::{self, Source};

/// Files shown as rendered documents (markdown, HTML); every other file opens as code / text.
pub fn is_doc(path: &Path) -> bool {
    matches!(ext(path).as_str(), "md" | "markdown" | "mdown" | "mkd" | "html" | "htm" | "xhtml")
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn is_html(path: &Path) -> bool {
    matches!(ext(path).as_str(), "html" | "htm" | "xhtml")
}

/// What the user asked for from a doc's toolbar.
#[derive(PartialEq, Eq)]
pub enum DocAction {
    None,
    Detach,
    Dock,
    Close,
}

pub struct Doc {
    pub path: PathBuf,
    pub detached: bool,
    /// Markdown to render (HTML files are converted).
    text: String,
    error: Option<String>,
    modified: Option<SystemTime>,
    last_check: Instant,
    cache: CommonMarkCache,
    /// Previously shown files, for Back after following a link.
    history: Vec<PathBuf>,
    /// Mermaid diagrams in the markdown: shown as code here, drawn by "open with diagrams" in the browser.
    diagrams: usize,
    browser_error: Option<String>,
    /// For HTML: where the shown markdown came from (scripts can't run here).
    source: Source,
    /// The page loads Mermaid itself, so the original page draws the diagrams.
    page_draws_mermaid: bool,
    /// A markdown file the page's scripts load, shown in its place (and watched for changes).
    fetched: Option<(PathBuf, Option<SystemTime>)>,
    /// Code / plain text: every file that isn't markdown or HTML.
    code: Option<Box<Code>>,
}

impl Doc {
    pub fn open(path: PathBuf, detached: bool) -> Self {
        let mut d = Self {
            path,
            detached,
            text: String::new(),
            error: None,
            modified: None,
            last_check: Instant::now(),
            cache: CommonMarkCache::default(),
            history: Vec::new(),
            diagrams: 0,
            browser_error: None,
            source: Source::Static,
            page_draws_mermaid: false,
            fetched: None,
            code: None,
        };
        d.load();
        d
    }

    pub fn title(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.path.display().to_string())
    }

    fn load(&mut self) {
        self.modified = mtime(&self.path);
        if !is_doc(&self.path) {
            match Code::load(&self.path) {
                Ok(mut c) => {
                    if let Some(old) = self.code.as_mut() {
                        c.adopt_find(old);
                    }
                    self.code = Some(Box::new(c));
                    self.error = None;
                }
                Err(e) => {
                    self.code = None;
                    self.error = Some(format!("{}: {e}", self.path.display()));
                }
            }
            return;
        }
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let s = String::from_utf8_lossy(&bytes).into_owned();
                self.error = None;
                (self.source, self.page_draws_mermaid, self.fetched) = (Source::Static, false, None);
                if is_html(&self.path) {
                    let page = html2md::page(&s);
                    (self.text, self.source, self.page_draws_mermaid) = (page.md, page.source, page.draws_mermaid);
                    // A page that only fetches a markdown file next to it and renders that: show the file.
                    if page.source == Source::Scripted {
                        let base = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
                        let md = page.fetches.iter().filter_map(|f| local_target(&base, f)).find_map(|p| std::fs::read(&p).ok().map(|b| (p, b)));
                        if let Some((p, bytes)) = md {
                            self.text = String::from_utf8_lossy(&bytes).into_owned();
                            self.source = Source::Embedded;
                            self.fetched = Some((p.clone(), mtime(&p)));
                        }
                    }
                } else {
                    self.text = s;
                }
                self.diagrams = count_mermaid(&self.text);
            }
            Err(e) => self.error = Some(format!("{}: {e}", self.path.display())),
        }
        self.cache = CommonMarkCache::default();
    }

    /// Re-read the file if it changed on disk (one stat, at most about once a second). True if it reloaded.
    pub fn refresh(&mut self) -> bool {
        if self.last_check.elapsed() < Duration::from_millis(900) {
            return false;
        }
        self.last_check = Instant::now();
        if mtime(&self.path) == self.modified && self.fetched.as_ref().is_none_or(|(p, m)| mtime(p) == *m) {
            return false;
        }
        self.load();
        true
    }

    fn navigate(&mut self, path: PathBuf) {
        let old = std::mem::replace(&mut self.path, path);
        self.history.push(old);
        self.load();
    }

    fn back(&mut self) {
        if let Some(p) = self.history.pop() {
            self.path = p;
            self.load();
        }
    }

    /// Toolbar and rendered document, filling `ui`. `key` must be stable and unique per doc.
    pub fn show(&mut self, ui: &mut Ui, key: u64, focused: bool) -> DocAction {
        self.refresh();
        let mut action = DocAction::None;
        let frame_col = if focused { Color32::from_rgb(110, 130, 200) } else { Color32::from_gray(50) };
        egui::Frame::new().fill(Color32::from_rgb(0x1a, 0x1c, 0x24)).stroke(egui::Stroke::new(1.0, frame_col)).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            let html = is_html(&self.path);
            let code = self.code.is_some();
            let title = self.title();
            let full = self.path.display().to_string();
            let path = &self.path.clone();
            let has_history = !self.history.is_empty();
            let (mut back, mut reload) = (false, false);
            // Buttons are laid out first and keep their place; the title truncates when the pane is narrow.
            egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| {
                    if has_history && ui.small_button("◀").on_hover_text("Back").clicked() {
                        back = true;
                    }
                    let icon = if code {
                        ui.label(RichText::new("</>").monospace().size(11.0).color(Color32::from_rgb(120, 165, 245)))
                    } else {
                        ui.label(RichText::new(if html { "🌐" } else { "📄" }).size(14.0))
                    };
                    if code {
                        icon.on_hover_text("Read-only. Ctrl+F finds text; select with the mouse and Ctrl+C to copy.");
                    } else if html {
                        icon.on_hover_text("HTML is shown as readable text. ↗ opens the full page in your browser.");
                    }
                    ui.label(RichText::new(title).strong().color(Color32::from_gray(230))).on_hover_text(full);
                },
                |ui| {
                    if ui.small_button("✕").on_hover_text("Close").clicked() {
                        action = DocAction::Close;
                    }
                    if self.detached {
                        if ui.small_button("⇲ Dock").on_hover_text("Put back into the terminal window").clicked() {
                            action = DocAction::Dock;
                        }
                    } else if ui.small_button("⧉").on_hover_text("Open in its own window").clicked() {
                        action = DocAction::Detach;
                    }
                    if ui.small_button("↗").on_hover_text(if html { "Open in browser" } else { "Open with the default app" }).clicked() {
                        open_external(path);
                    }
                    if ui.small_button("⟳").on_hover_text("Reload").clicked() {
                        reload = true;
                    }
                },
            );
            if back {
                self.back();
            } else if reload {
                self.load();
            }
            ui.separator();
            if let Some(c) = self.code.as_mut() {
                if let Some(e) = &self.error {
                    ui.colored_label(Color32::LIGHT_RED, e);
                    return;
                }
                c.show(ui, egui::Id::new(("code", key)), focused);
                return;
            }
            if html && self.source == Source::Scripted {
                if self.error.is_none() {
                    scripted_note(ui, path, !self.text.is_empty());
                }
            } else if html && self.source == Source::Embedded {
                ui.horizontal_wrapped(|ui| {
                    let what = match &self.fetched {
                        Some((p, _)) => format!("ⓘ This page renders {} with JavaScript, which the preview can't run; showing that file.", p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()),
                        None => "ⓘ This page renders its content with JavaScript, which the preview can't run; showing the source embedded in it.".into(),
                    };
                    ui.label(RichText::new(what).small().weak());
                    if ui.small_button("Open in browser ↗").on_hover_text("See the page as its scripts render it").clicked() {
                        open_external(path);
                    }
                });
                ui.add_space(2.0);
            }
            if self.diagrams > 0 {
                ui.horizontal_wrapped(|ui| {
                    let n = self.diagrams;
                    ui.label(RichText::new(format!("◈ {n} Mermaid diagram{}, shown as code here.", if n == 1 { "" } else { "s" })).small().weak());
                    // A page that loads Mermaid draws them itself; otherwise write a page that does.
                    let own_page = html && self.page_draws_mermaid;
                    let hover = if own_page {
                        "Opens the page in your browser, where its scripts draw the diagrams."
                    } else {
                        "Opens a local web page of this document in your browser with the diagrams drawn.\nThe Mermaid library loads from the internet; your document stays on this computer."
                    };
                    if ui.small_button("Open with diagrams drawn ↗").on_hover_text(hover).clicked() {
                        if own_page {
                            open_external(path);
                        } else {
                            self.browser_error = self.open_rendered().err().map(|e| format!("could not write the preview page: {e}"));
                        }
                    }
                    if let Some(e) = &self.browser_error {
                        ui.colored_label(Color32::LIGHT_RED, RichText::new(e).small());
                    }
                });
                ui.add_space(2.0);
            }
            if let Some(e) = &self.error {
                ui.colored_label(Color32::LIGHT_RED, e);
                return;
            }
            if html && self.source == Source::Scripted && self.text.is_empty() {
                return;
            }
            let id = egui::Id::new(("doc", key));
            let before = ui.ctx().output(|o| o.commands.len());
            // Viewport cache: only the visible slice is parsed and laid out each frame, however long the file.
            let scroll = CommonMarkScrollOptions::default().viewport_cache(true).horizontal_scrolling(true);
            CommonMarkViewer::new().show_scrollable(id, ui, &mut self.cache, &scroll, &self.text);
            self.take_local_links(ui, before);
        });
        action
    }

    /// Write this markdown as a standalone web page (diagrams drawn by Mermaid) and open it in the browser.
    fn open_rendered(&self) -> std::io::Result<()> {
        let dir = std::env::temp_dir().join("scuttle-preview");
        std::fs::create_dir_all(&dir)?;
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "doc".into());
        let stem: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        // Same name in different folders must not collide.
        let tag = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.path.hash(&mut h);
            h.finish() & 0xffff_ffff
        };
        let file = dir.join(format!("{stem}-{tag:08x}.html"));
        let base = self.path.parent().unwrap_or(Path::new("."));
        std::fs::write(&file, rendered_html(&self.text, &self.title(), base))?;
        open_external(&file);
        Ok(())
    }

    /// Relative links (to other files next to this one) can't go to a browser: follow .md/.html links
    /// in place and hand other local files to their default app.
    fn take_local_links(&mut self, ui: &Ui, before: usize) {
        let base = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut follow = None;
        ui.ctx().output_mut(|o| {
            let mut i = before.min(o.commands.len());
            while i < o.commands.len() {
                if let egui::OutputCommand::OpenUrl(u) = &o.commands[i] {
                    if let Some(p) = local_target(&base, &u.url) {
                        o.commands.remove(i);
                        follow = Some(p);
                        continue;
                    }
                }
                i += 1;
            }
        });
        if let Some(p) = follow {
            if is_doc(&p) && p.is_file() {
                self.navigate(p);
            } else {
                open_external(&p);
            }
        }
    }
}

/// Test runs (SCUTTLE_DEV) never touch the user's clipboard: whatever egui copies (selected text in a viewer, a
/// text field) goes to `<SCUTTLE_HOME>/dev-copied.txt` instead. Registered as a plugin so it also catches the copy
/// that label selection makes at the very end of a pass.
pub struct DevClipboard;

impl egui::Plugin for DevClipboard {
    fn debug_name(&self) -> &'static str {
        "dev-clipboard"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        output.platform_output.commands.retain(|c| match c {
            egui::OutputCommand::CopyText(t) => {
                let _ = std::fs::write(crate::proto::base_dir().join("dev-copied.txt"), t);
                false
            }
            _ => true,
        });
    }
}

/// The note shown instead of a page that builds its content with JavaScript.
fn scripted_note(ui: &mut Ui, path: &Path, has_text: bool) {
    ui.add_space(6.0);
    egui::Frame::new().fill(Color32::from_rgb(0x26, 0x29, 0x36)).corner_radius(6).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("This page builds its content with JavaScript").strong().size(15.0).color(Color32::from_gray(235)));
        ui.add_space(2.0);
        ui.label(RichText::new("The preview here is lightweight and doesn't run scripts, so it can't show this page. Open it in your browser to see it.").color(Color32::from_gray(190)));
        ui.add_space(8.0);
        let button = egui::Button::new(RichText::new("🌐  Open in browser").strong().size(14.0)).fill(Color32::from_rgb(0x3a, 0x55, 0x9a)).min_size(egui::vec2(160.0, 30.0));
        if ui.add(button).on_hover_text(path.display().to_string()).clicked() {
            open_external(path);
        }
    });
    if has_text {
        ui.add_space(8.0);
        ui.label(RichText::new("What the page shows before its scripts run:").small().weak());
    }
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Number of ```mermaid (or ~~~mermaid) code blocks.
fn count_mermaid(md: &str) -> usize {
    md.lines()
        .filter(|l| {
            let t = l.trim_start();
            let rest = t.strip_prefix("```").or_else(|| t.strip_prefix("~~~"));
            rest.is_some_and(|r| r.trim_start_matches(['`', '~']).trim().eq_ignore_ascii_case("mermaid"))
        })
        .count()
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// `file:///` URL of a folder, for the page's <base> so relative links and images keep working.
fn dir_url(dir: &Path) -> String {
    let mut u = String::from("file:///");
    for c in dir.to_string_lossy().chars() {
        match c {
            '\\' => u.push('/'),
            ' ' => u.push_str("%20"),
            '#' => u.push_str("%23"),
            '%' => u.push_str("%25"),
            '"' => u.push_str("%22"),
            c => u.push(c),
        }
    }
    if !u.ends_with('/') {
        u.push('/');
    }
    u
}

/// A standalone page: the markdown as HTML, Mermaid code blocks drawn by mermaid.js (from a CDN; when it
/// can't load, the diagrams stay as code with a note).
fn rendered_html(md: &str, title: &str, base: &Path) -> String {
    use pulldown_cmark::{Options, Parser, html};
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES;
    let mut body = String::with_capacity(md.len() * 3 / 2);
    html::push_html(&mut body, Parser::new_ext(md, opts));
    format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{title}</title><base href="{base}">
<style>
body{{background:#1a1c24;color:#d6d6d6;font:15px/1.6 "Segoe UI",sans-serif;max-width:960px;margin:32px auto;padding:0 24px}}
a{{color:#78a5f5}} h1,h2,h3{{color:#f0f0f0;line-height:1.25}} h1,h2{{border-bottom:1px solid #333;padding-bottom:.3em}}
code{{font-family:Consolas,monospace;background:#2a2d38;padding:.1em .35em;border-radius:4px}}
pre{{background:#0d0e12;padding:12px 14px;border-radius:6px;overflow:auto}} pre code{{background:none;padding:0}}
pre.mermaid{{background:#22252f;text-align:center}}
table{{border-collapse:collapse}} th,td{{border:1px solid #3a3d48;padding:6px 10px}} th{{background:#22252f}}
blockquote{{border-left:3px solid #444;margin-left:0;padding-left:14px;color:#a0a0a0}}
.note{{background:#3a2f1a;color:#f5c26b;padding:8px 12px;border-radius:6px}}
</style></head><body>
{body}
<script type="module">
const blocks = [...document.querySelectorAll('pre > code.language-mermaid')];
for (const code of blocks) {{
  const pre = document.createElement('pre');
  pre.className = 'mermaid';
  pre.textContent = code.textContent;
  code.parentElement.replaceWith(pre);
}}
if (blocks.length) {{
  try {{
    const {{ default: mermaid }} = await import('https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs');
    mermaid.initialize({{ startOnLoad: false, theme: 'dark', securityLevel: 'strict' }});
    await mermaid.run({{ querySelector: 'pre.mermaid' }});
  }} catch (e) {{
    document.body.insertAdjacentHTML('afterbegin', '<p class="note">The diagrams could not be drawn (the Mermaid library loads from cdn.jsdelivr.net, which needs an internet connection). They are shown as code below.</p>');
  }}
}}
</script>
</body></html>
"#,
        title = escape_html(title),
        base = escape_html(&dir_url(base)),
    )
}

/// A link that points at a local file (relative path or file:// URL), resolved against `base`.
fn local_target(base: &Path, url: &str) -> Option<PathBuf> {
    let url = url.split('#').next().unwrap_or("");
    if url.is_empty() {
        return None;
    }
    let path = if let Some(rest) = url.strip_prefix("file:///").or_else(|| url.strip_prefix("file://")) {
        PathBuf::from(percent_decode(rest))
    } else if url.contains("://") || url.starts_with("mailto:") {
        return None;
    } else {
        base.join(percent_decode(url))
    };
    Some(path)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Hand a file to its default Windows app (the browser for HTML). Explorer is a GUI app: no console flash.
pub fn open_external(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_doc_files() {
        assert!(is_doc(Path::new("README.md")));
        assert!(is_doc(Path::new("x/page.HTML")));
        assert!(!is_doc(Path::new("main.rs")));
        assert!(!is_doc(Path::new("Makefile")));
    }

    #[test]
    fn counts_mermaid_blocks() {
        let md = "# x\n```mermaid\ngraph TD; A-->B\n```\n\n```rust\nfn a(){}\n```\n~~~ Mermaid\nflowchart LR\n~~~\n";
        assert_eq!(count_mermaid(md), 2);
        assert_eq!(count_mermaid("no diagrams"), 0);
    }

    #[test]
    fn rendered_page_keeps_diagram_source_and_escapes() {
        let page = rendered_html("# T <x>\n\n```mermaid\ngraph TD; A-->B\n```\n", "a<b>.md", Path::new("C:\\My Docs\\x"));
        assert!(page.contains("<title>a&lt;b&gt;.md</title>"));
        assert!(page.contains(r#"<base href="file:///C:/My%20Docs/x/">"#));
        assert!(page.contains(r#"<code class="language-mermaid">graph TD; A--&gt;B"#), "{page}");
        assert!(page.contains("mermaid.run"));
    }

    #[test]
    fn local_links_resolve_against_the_doc() {
        let base = Path::new("C:/docs");
        assert_eq!(local_target(base, "guide.md#intro"), Some(PathBuf::from("C:/docs/guide.md")));
        assert_eq!(local_target(base, "my%20notes.md"), Some(PathBuf::from("C:/docs/my notes.md")));
        assert_eq!(local_target(base, "file:///C:/x/y.html"), Some(PathBuf::from("C:/x/y.html")));
        assert_eq!(local_target(base, "https://example.com/a.md"), None);
        assert_eq!(local_target(base, "#section"), None);
        assert_eq!(local_target(base, "mailto:a@b.c"), None);
    }

    #[test]
    fn html_page_previews_say_where_their_content_came_from() {
        let dir = std::env::temp_dir().join(format!("scuttle-docview-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        let write = |name: &str, s: &str| {
            let p = dir.join(name);
            std::fs::write(&p, s).unwrap();
            p
        };
        // Renders a markdown file next to it: that file is shown, diagrams and all.
        write("notes/plan.md", "# Plan\n\n```mermaid\ngraph TD; A-->B\n```\n");
        let d = Doc::open(write("fetch.html", "<main>Loading…</main><script src=marked.js></script><script>fetch('notes/plan.md').then(r => r.text()).then(t => main.innerHTML = marked.parse(t))</script>"), false);
        assert_eq!((d.source, d.diagrams), (Source::Embedded, 1));
        assert!(d.text.starts_with("# Plan") && !d.page_draws_mermaid);
        assert_eq!(d.fetched.as_ref().map(|f| f.0.clone()), Some(dir.join("notes/plan.md")));
        // Built by scripts from nothing recoverable.
        let d = Doc::open(write("app.html", "<div id=root>Loading...</div><script src=bundle.js></script>"), false);
        assert_eq!((d.source, d.text.as_str()), (Source::Scripted, "Loading..."));
        // Embedded markdown with diagrams the page draws itself.
        let d = Doc::open(write("embedded.html", "<main>Loading…</main><script src=marked.js></script><script type=module>import mermaid from 'mermaid.mjs'; const md = \"# T\\n\\n- a\\n\\n```mermaid\\ngraph TD; A-->B\\n```\"; main.innerHTML = marked.parse(md);</script>"), false);
        assert_eq!((d.source, d.diagrams, d.page_draws_mermaid), (Source::Embedded, 1, true));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
