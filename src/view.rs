//! Rendering of a terminal grid and translation of egui input into PTY bytes.

use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use alacritty_terminal::grid::{Dimensions, Scroll};
use egui::{Align2, Color32, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::terminal::Pane;

pub const FONT_SIZE: f32 = 15.0;

pub fn cell_size(ui: &Ui) -> (f32, f32) {
    let font = FontId::monospace(FONT_SIZE);
    ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)))
}

const ANSI: [[u8; 3]; 16] = [
    [0x1d, 0x1f, 0x21], [0xcc, 0x66, 0x66], [0xb5, 0xbd, 0x68], [0xf0, 0xc6, 0x74],
    [0x81, 0xa2, 0xbe], [0xb2, 0x94, 0xbb], [0x8a, 0xbe, 0xb7], [0xc5, 0xc8, 0xc6],
    [0x66, 0x69, 0x6d], [0xd5, 0x4e, 0x53], [0xb9, 0xca, 0x4a], [0xe7, 0xc5, 0x47],
    [0x7a, 0xa6, 0xda], [0xc3, 0x97, 0xd8], [0x70, 0xc0, 0xb1], [0xea, 0xea, 0xea],
];
pub const BG: Color32 = Color32::from_rgb(0x16, 0x17, 0x1a);
const FG: Color32 = Color32::from_rgb(0xd8, 0xda, 0xdc);

fn indexed(i: u8) -> Color32 {
    let i = i as usize;
    if i < 16 {
        let c = ANSI[i];
        Color32::from_rgb(c[0], c[1], c[2])
    } else if i < 232 {
        let n = i - 16;
        let f = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
        Color32::from_rgb(f(n / 36), f((n / 6) % 6), f(n % 6))
    } else {
        let v = (8 + (i - 232) * 10) as u8;
        Color32::from_rgb(v, v, v)
    }
}

fn resolve(c: Color, is_fg: bool, bold: bool) -> Color32 {
    match c {
        Color::Spec(rgb) => Color32::from_rgb(rgb.r, rgb.g, rgb.b),
        Color::Indexed(i) => indexed(if bold && is_fg && i < 8 { i + 8 } else { i }),
        Color::Named(n) => match n {
            NamedColor::Foreground | NamedColor::BrightForeground => FG,
            NamedColor::DimForeground => Color32::from_gray(150),
            NamedColor::Background => BG,
            NamedColor::Cursor => FG,
            other => {
                let i = other as usize;
                if i < 16 {
                    indexed(if bold && is_fg && i < 8 { (i + 8) as u8 } else { i as u8 })
                } else if (261..=268).contains(&i) {
                    // Dim variants
                    let c = indexed((i - 261) as u8);
                    Color32::from_rgb(c.r() / 2 + 10, c.g() / 2 + 10, c.b() / 2 + 10)
                } else {
                    FG
                }
            }
        },
    }
}

/// Returns the left edge of what occupies the pane's top-right corner (the name tag, else the pane's right edge),
/// so the caller can put more there, and the name tag's rect when one is drawn (it opens the pane menu).
pub fn paint(ui: &mut Ui, pane: &Pane, rect: Rect, focused: bool, show_tag: bool, attention: bool) -> (f32, Option<Rect>) {
    let (cw, ch) = cell_size(ui);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, BG);
    let origin = rect.min + vec2(4.0, 2.0);
    let font = FontId::monospace(FONT_SIZE);
    // Pixel-snapped cell edges so backgrounds and lines never show seams.
    let snap_x = |col: usize| (origin.x + col as f32 * cw).round();
    let snap_y = |row: i32| (origin.y + row as f32 * ch).round();

    struct Run {
        row: i32,
        start: usize,
        next: usize,
        text: String,
        fg: Color32,
    }
    let flush = |run: &mut Option<Run>| {
        if let Some(r) = run.take() {
            let t = r.text.trim_end();
            if !t.is_empty() {
                painter.text(pos2(snap_x(r.start), snap_y(r.row)), Align2::LEFT_TOP, t, font.clone(), r.fg);
            }
        }
    };

    let term = pane.term.lock().unwrap();
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let sel = content.selection;
    let mut run: Option<Run> = None;

    for item in content.display_iter {
        let cell = item.cell;
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let row = item.point.line.0 + offset;
        if row < 0 {
            continue;
        }
        let col = item.point.column.0;
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let ncols = if wide { 2 } else { 1 };
        let r = Rect::from_min_max(pos2(snap_x(col), snap_y(row)), pos2(snap_x(col + ncols), snap_y(row + 1)));
        let bold = cell.flags.contains(Flags::BOLD);

        let mut fg = resolve(cell.fg, true, bold);
        let mut bg = resolve(cell.bg, false, false);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.flags.contains(Flags::DIM) {
            fg = fg.gamma_multiply(0.6);
        }
        if sel.map_or(false, |s| s.contains(item.point)) {
            bg = Color32::from_rgb(60, 90, 160);
        }
        if bg != BG {
            painter.rect_filled(r, 0.0, bg);
        }

        let c = cell.c;
        let visible = c != ' ' && c != '\0' && !cell.flags.contains(Flags::HIDDEN);
        if !visible {
            // A blank cell continues the current run (keeps alignment) if contiguous.
            if let Some(ru) = run.as_mut() {
                if ru.row == row && ru.next == col {
                    ru.text.push(' ');
                    ru.next += 1;
                } else {
                    flush(&mut run);
                }
            }
        } else if crate::glyphs::draw(&painter, c, r, fg, bg) {
            flush(&mut run);
        } else if c.is_ascii() && !wide {
            match run.as_mut() {
                Some(ru) if ru.row == row && ru.next == col && ru.fg == fg => {
                    ru.text.push(c);
                    ru.next += 1;
                }
                _ => {
                    flush(&mut run);
                    run = Some(Run { row, start: col, next: col + 1, text: c.to_string(), fg });
                }
            }
        } else {
            // Non-ASCII glyph: draw alone, centred in its cell(s) so wide/fallback fonts don't drift.
            flush(&mut run);
            painter.text(r.center(), Align2::CENTER_CENTER, c, font.clone(), fg);
        }

        if cell.flags.intersects(Flags::ALL_UNDERLINES) {
            painter.line_segment([pos2(r.left(), r.bottom() - 1.5), pos2(r.right(), r.bottom() - 1.5)], Stroke::new(1.0, fg));
        }
        if cell.flags.contains(Flags::STRIKEOUT) {
            painter.line_segment([pos2(r.left(), r.center().y), pos2(r.right(), r.center().y)], Stroke::new(1.0, fg));
        }
    }
    flush(&mut run);

    if content.mode.contains(TermMode::SHOW_CURSOR) && content.display_offset == 0 {
        let p = content.cursor.point;
        let r = Rect::from_min_max(
            pos2(snap_x(p.column.0), snap_y(p.line.0 + offset)),
            pos2(snap_x(p.column.0 + 1), snap_y(p.line.0 + offset + 1)),
        );
        if focused {
            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(220, 220, 220, 150));
        } else {
            painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::from_gray(150)), StrokeKind::Inside);
        }
    }
    let scrolled = content.display_offset;
    // Top-right corner of the selection's last cell, if on screen: where the "Copied" pill goes after Ctrl+C.
    let sel_end = sel.map(|s| s.end).map(|e| (e.column.0, e.line.0 + offset)).filter(|&(_, row)| row >= 0 && row < pane.rows as i32);
    let sel_end = sel_end.map(|(col, row)| pos2(snap_x(col + 1), snap_y(row)));
    drop(term);

    // "Scrolled back" pill: shows how far up we are; click to return to the live screen.
    if scrolled > 0 {
        let text = format!("↓  {scrolled} lines up  ·  click for live");
        let g = ui.painter().layout_no_wrap(text, FontId::proportional(12.0), Color32::WHITE);
        let size = g.size() + vec2(18.0, 8.0);
        let pill = Rect::from_min_size(pos2(rect.center().x - size.x / 2.0, rect.bottom() - size.y - 10.0), size);
        let resp = ui.interact(pill, egui::Id::new(("scrollpill", pane.cols, pane.rows, rect.min.x as i32, rect.min.y as i32)), egui::Sense::click());
        ui.painter().rect_filled(pill, 10.0, if resp.hovered() { Color32::from_rgb(80, 105, 190) } else { Color32::from_rgb(60, 80, 150) });
        ui.painter().galley(pill.min + vec2(9.0, 4.0), g, Color32::WHITE);
        if resp.clicked() {
            pane.term.lock().unwrap().scroll_display(Scroll::Bottom);
        }
    }

    let (border, width) = if attention {
        (Color32::from_rgb(245, 175, 65), 2.0)
    } else if focused {
        (Color32::from_rgb(110, 130, 200), 1.0)
    } else {
        (Color32::from_gray(40), 1.0)
    };
    ui.painter().rect_stroke(rect, 0.0, Stroke::new(width, border), StrokeKind::Inside);

    // Small name tag in the corner when several panes share the tab. Returns its left edge (or the pane's right
    // edge without a tag) so other corner chips can sit beside it.
    let mut tag_left = rect.right();
    let mut tag_rect = None;
    if show_tag && !pane.label.is_empty() {
        let g = ui.painter().layout_no_wrap(pane.label.clone(), FontId::proportional(11.0), Color32::from_gray(200));
        let size = g.size() + vec2(12.0, 4.0);
        let tag = Rect::from_min_size(pos2(rect.right() - size.x - 6.0, rect.top() + 4.0), size);
        let fill = if focused { Color32::from_rgba_unmultiplied(70, 90, 160, 200) } else { Color32::from_rgba_unmultiplied(50, 52, 60, 190) };
        ui.painter().rect_filled(tag, 6.0, fill);
        ui.painter().galley(tag.min + vec2(6.0, 2.0), g, Color32::WHITE);
        tag_left = tag.left();
        tag_rect = Some(tag);
    }
    paint_copied(ui, pane, rect, sel_end);
    (tag_left, tag_rect)
}

/// "Copied" pill after a selection is copied: solid for a moment, then fades out. While it shows it asks for
/// one repaint at the end of the solid phase and ~30 fps during the short fade; nothing at all afterwards.
const COPIED_SOLID: f64 = 0.7;
const COPIED_FADE: f64 = 0.35;

#[derive(Clone, Copy)]
struct Copied {
    pane: u64,
    at: f64,
    /// Pointer position for mouse copies; keyboard copies use the end of the selection.
    pos: Option<Pos2>,
}

fn copied_id() -> egui::Id {
    egui::Id::unique("scuttle-copied")
}

/// Put `text` on the clipboard and flash the "Copied" pill in this pane.
fn copy_with_feedback(ui: &Ui, pane: &Pane, text: String, pos: Option<Pos2>) {
    if std::env::var_os("SCUTTLE_DEV").is_some() {
        // Test runs never touch the user's clipboard.
        let _ = std::fs::write(crate::proto::base_dir().join("dev-copied.txt"), &text);
    } else {
        ui.ctx().copy_text(text);
    }
    let at = ui.input(|i| i.time);
    ui.data_mut(|d| d.insert_temp(copied_id(), Copied { pane: pane.id, at, pos }));
    ui.ctx().request_repaint();
}

/// (opacity, seconds until the next repaint is needed) for a pill `age` seconds old; None once it is gone.
fn copied_phase(age: f64) -> Option<(f32, f64)> {
    if !(0.0..COPIED_SOLID + COPIED_FADE).contains(&age) {
        None
    } else if age < COPIED_SOLID {
        Some((1.0, COPIED_SOLID - age))
    } else {
        Some(((1.0 - (age - COPIED_SOLID) / COPIED_FADE) as f32, 1.0 / 30.0))
    }
}

fn paint_copied(ui: &Ui, pane: &Pane, rect: Rect, sel_end: Option<Pos2>) {
    let Some(c) = ui.data(|d| d.get_temp::<Copied>(copied_id())) else { return };
    if c.pane != pane.id {
        return;
    }
    let Some((alpha, next)) = copied_phase(ui.input(|i| i.time) - c.at) else {
        ui.data_mut(|d| d.remove::<Copied>(copied_id()));
        return;
    };
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(next));

    let g = ui.painter().layout_no_wrap(format!("{} Copied", crate::platform::icon::CHECK), FontId::proportional(12.0), Color32::WHITE.gamma_multiply(alpha));
    let size = g.size() + vec2(16.0, 6.0);
    // Just above and right of the anchor, kept inside the pane; below it when there is no room above.
    let anchor = c.pos.or(sel_end).unwrap_or(pos2(rect.right(), rect.top()));
    let mut min = anchor + vec2(8.0, -size.y - 6.0);
    if min.y < rect.top() + 4.0 {
        min.y = anchor.y + 20.0;
    }
    min.x = min.x.min(rect.right() - size.x - 6.0).max(rect.left() + 6.0);
    min.y = min.y.min(rect.bottom() - size.y - 6.0).max(rect.top() + 4.0);
    let pill = Rect::from_min_size(min, size);
    ui.painter().rect_filled(pill, 9.0, Color32::from_rgb(60, 80, 150).gamma_multiply(alpha));
    ui.painter().galley(pill.min + vec2(8.0, 3.0), g, Color32::WHITE);
}

fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let csi = |c: char| -> Vec<u8> {
        let modn = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
        if modn > 1 {
            format!("\x1b[1;{modn}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    Some(match key {
        Key::Enter => if m.shift { b"\x1b\r".to_vec() } else { b"\r".to_vec() },
        Key::Backspace => if m.ctrl { vec![0x08] } else { vec![0x7f] },
        Key::Tab => if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() },
        Key::Escape => vec![0x1b],
        Key::ArrowUp => csi('A'),
        Key::ArrowDown => csi('B'),
        Key::ArrowRight => csi('C'),
        Key::ArrowLeft => csi('D'),
        Key::Home => csi('H'),
        Key::End => csi('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        k if m.ctrl && !m.alt => {
            let name = k.name();
            let c = name.chars().next().filter(|_| name.len() == 1)?;
            match c.to_ascii_lowercase() {
                'a'..='z' => vec![c.to_ascii_lowercase() as u8 - b'a' + 1],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                // xterm's legacy Ctrl+digit codes (Ctrl+2 = NUL … Ctrl+8 = DEL); Ctrl+1 / Ctrl+9 are the digit.
                '2' | ' ' => vec![0],
                '3'..='7' => vec![c as u8 - b'3' + 0x1b],
                '8' => vec![0x7f],
                '1' | '9' => vec![c as u8],
                _ => return None,
            }
        }
        Key::Space if m.ctrl => vec![0],
        _ => return None,
    })
}

/// The bytes a key press sends to the program, as the terminal encodes it (None: the key sends nothing).
/// Ctrl+Shift+<letter or digit> encodes like Ctrl+<letter or digit>.
pub fn encode_key(key: Key, modifiers: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if let Some(mut b) = key_bytes(key, modifiers, app_cursor) {
        if modifiers.alt && !matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown) {
            b.insert(0, 0x1b);
        }
        Some(b)
    } else if modifiers.alt {
        // Alt+<char> → ESC <char>
        let n = key.name();
        if n.len() != 1 {
            return None;
        }
        let mut c = n.to_lowercase();
        if modifiers.shift {
            c = c.to_uppercase();
        }
        let mut b = vec![0x1b];
        b.extend_from_slice(c.as_bytes());
        Some(b)
    } else {
        None
    }
}

/// Bytes for a key press in this pane (its cursor-key mode decides the arrows' encoding).
pub fn pane_key_bytes(pane: &Pane, key: Key, modifiers: Modifiers) -> Option<Vec<u8>> {
    let app_cursor = pane.term.lock().unwrap().mode().contains(TermMode::APP_CURSOR);
    encode_key(key, modifiers, app_cursor)
}

/// Handle keyboard input for the focused pane.
pub fn handle_keyboard(ui: &Ui, pane: &Pane) {
    let app_cursor = pane.term.lock().unwrap().mode().contains(TermMode::APP_CURSOR);
    let bracketed = pane.term.lock().unwrap().mode().contains(TermMode::BRACKETED_PASTE);
    let events = ui.input(|i| i.events.clone());
    // Alt+key arrives as both a Key and a Text event; we send ESC+key from the Key event only.
    // (AltGr = Ctrl+Alt is the opposite: the Text event carries the character, the Key event is ignored.)
    let alt_key = events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, modifiers, .. } if modifiers.alt && !modifiers.ctrl));
    for ev in events {
        match ev {
            egui::Event::Text(t) => {
                if !alt_key && !t.chars().all(|c| c.is_control()) {
                    pane.write(t.as_bytes());
                }
            }
            egui::Event::Key { key, pressed: true, modifiers, .. } => {
                // Ctrl+Shift+* are app shortcuts; Ctrl+C/V arrive as Copy/Paste events.
                if modifiers.ctrl && modifiers.shift {
                    continue;
                }
                if modifiers.ctrl && modifiers.alt {
                    continue; // AltGr: handled via Text
                }
                if modifiers.ctrl && matches!(key, Key::C | Key::V | Key::X) {
                    continue;
                }
                if let Some(b) = encode_key(key, modifiers, app_cursor) {
                    pane.write(&b);
                }
            }
            egui::Event::Copy => {
                let sel = pane.term.lock().unwrap().selection_to_string();
                match sel {
                    Some(s) if !s.is_empty() => copy_with_feedback(ui, pane, s, None),
                    _ => pane.write(&[0x03]),
                }
            }
            egui::Event::Paste(text) => paste(pane, &text, bracketed),
            _ => {}
        }
    }
}

/// Send `text` to the pane as a paste (bracketed if the program asked for it).
fn paste(pane: &Pane, text: &str, bracketed: bool) {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        pane.write(b"\x1b[200~");
        pane.write(text.as_bytes());
        pane.write(b"\x1b[201~");
    } else {
        pane.write(text.as_bytes());
    }
}

/// Read text from the system clipboard (egui only lets us write it). Test runs (SCUTTLE_DEV) never read the
/// user's clipboard: they paste `<SCUTTLE_HOME>/dev-clipboard.txt` instead.
fn clipboard_text() -> Option<String> {
    if std::env::var_os("SCUTTLE_DEV").is_some() {
        return std::fs::read_to_string(crate::proto::base_dir().join("dev-clipboard.txt")).ok().filter(|t| !t.is_empty());
    }
    arboard::Clipboard::new().ok()?.get_text().ok().filter(|t| !t.is_empty())
}

/// Per-pane pointer state kept across frames (egui temp data).
#[derive(Clone, Copy, Default, PartialEq)]
struct MouseTrack {
    /// Buttons (bit = button code 0 left, 1 middle, 2 right) whose press went to the program: their
    /// release and drag motion go there too, even if the pointer leaves the pane.
    held: u8,
    /// Cell of the last report, so motion within one cell sends nothing.
    last: Option<(usize, usize)>,
    /// A Shift+drag selection is in progress while the program has mouse reporting on.
    selecting: bool,
}

/// Mouse input for a pane. `resp` is the interaction response for the pane rect.
///
/// - The program has not enabled mouse reporting (a plain shell), or the view is scrolled back, or Shift is held:
///   Scuttle's own selection (drag / double-click word / triple-click line; finishing copies it), right-click
///   pastes, the wheel scrolls our scrollback.
/// - Mouse reporting on (e.g. Claude Code): left / middle / right press and release go to the program, plus drag
///   motion (1002) or all motion (1003) when asked for, in its encoding (SGR, UTF-8 or legacy X10).
/// - Ctrl held over a hyperlink (OSC 8) or a plain http(s) URL underlines it; Ctrl+click returns its target for the
///   app to open (the click is not forwarded).
pub fn handle_mouse(ui: &Ui, pane: &Pane, rect: Rect, resp: &egui::Response) -> Option<String> {
    let (cw, ch) = cell_size(ui);
    let origin = rect.min + vec2(4.0, 2.0);
    let point_at = |p: egui::Pos2, display_offset: usize| -> (Point, Side) {
        let fx = ((p.x - origin.x) / cw).max(0.0);
        let col = (fx as usize).min(pane.cols.saturating_sub(1));
        let row = (((p.y - origin.y) / ch).max(0.0) as i32).min(pane.rows as i32 - 1);
        let side = if fx.fract() < 0.5 { Side::Left } else { Side::Right };
        (Point::new(Line(row - display_offset as i32), Column(col)), side)
    };
    let mods = ui.input(|i| i.modifiers);
    let track_id = egui::Id::unique(("mouse-track", pane.id));
    let before: MouseTrack = ui.data(|d| d.get_temp(track_id)).unwrap_or_default();
    let mut track = before;

    let mut term = pane.term.lock().unwrap();
    let off = term.grid().display_offset();
    let mode = *term.mode();
    let reporting = reports_clicks(mode, off, false);

    // Mouse reporting: raw button / motion events of this frame, in order.
    let mut report = Vec::new();
    if reporting {
        let hovered = resp.hovered();
        ui.input(|i| {
            for ev in &i.events {
                match *ev {
                    egui::Event::PointerButton { pos, button, pressed, modifiers } => {
                        let b = match button {
                            PointerButton::Primary => 0u8,
                            PointerButton::Middle => 1,
                            PointerButton::Secondary => 2,
                            _ => continue,
                        };
                        let cell = point_at(pos, 0).0;
                        let (col, row) = (cell.column.0, cell.line.0.max(0) as usize);
                        if pressed {
                            if !hovered || !rect.contains(pos) || !reports_clicks(mode, off, modifiers.shift) {
                                continue;
                            }
                            // Ctrl+click on a link opens it (below) instead of going to the program.
                            if b == 0 && modifiers.ctrl && link_at(&term, point_at(pos, off).0).is_some() {
                                continue;
                            }
                            track.held |= 1 << b;
                            track.last = Some((col, row));
                            term.selection = None;
                        } else if track.held & (1 << b) != 0 {
                            track.held &= !(1 << b);
                        } else {
                            continue;
                        }
                        report.extend(mouse_report(mode, b | mod_bits(modifiers), pressed, col, row).unwrap_or_default());
                    }
                    egui::Event::PointerMoved(pos) => {
                        let cell = point_at(pos, 0).0;
                        let (col, row) = (cell.column.0, cell.line.0.max(0) as usize);
                        let code = if track.held != 0 && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                            32 + track.held.trailing_zeros() as u8
                        } else if track.held == 0 && mode.contains(TermMode::MOUSE_MOTION) && hovered && rect.contains(pos) {
                            32 + 3 // motion with no button
                        } else {
                            continue;
                        };
                        if track.last != Some((col, row)) {
                            track.last = Some((col, row));
                            report.extend(mouse_report(mode, code | mod_bits(i.modifiers), true, col, row).unwrap_or_default());
                        }
                    }
                    _ => {}
                }
            }
        });
    } else {
        track.held = 0;
    }

    // Scuttle's own selection: always without reporting; with it, only for a Shift gesture.
    let own = !reporting || (track.held == 0 && (mods.shift || track.selecting));
    let mut paste_clipboard = false;
    if own {
        if resp.triple_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, side) = point_at(p, off);
                term.selection = Some(Selection::new(SelectionType::Lines, pt, side));
            }
        } else if resp.double_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let (pt, side) = point_at(p, off);
                term.selection = Some(Selection::new(SelectionType::Semantic, pt, side));
            }
        } else if resp.drag_started_by(PointerButton::Primary) {
            // Anchor where the button went down: egui reports a drag only after the pointer has moved a few pixels,
            // so a quick drag would otherwise miss the first character.
            if let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos()) {
                let (pt, side) = point_at(p, off);
                term.selection = Some(Selection::new(SelectionType::Simple, pt, side));
            }
            track.selecting = reporting;
        } else if resp.dragged_by(PointerButton::Primary) {
            if let (Some(p), Some(sel)) = (resp.interact_pointer_pos(), term.selection.as_mut()) {
                let (pt, side) = point_at(p, off);
                sel.update(pt, side);
            }
        } else if resp.clicked() {
            term.selection = None;
        }

        // Copy on select: when a drag ends, or a word/line is picked by double/triple click.
        if resp.drag_stopped_by(PointerButton::Primary) || resp.double_clicked() || resp.triple_clicked() {
            if let Some(s) = term.selection_to_string().filter(|s| !s.is_empty()) {
                let pos = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()));
                copy_with_feedback(ui, pane, s, pos);
            }
        }

        // Right-click pastes the clipboard (and drops the selection, like Windows Terminal).
        if resp.secondary_clicked() {
            term.selection = None;
            paste_clipboard = true;
        }
    }
    if resp.drag_stopped() || !resp.is_pointer_button_down_on() {
        track.selecting = false;
    }

    // Links: only looked up while Ctrl is held over the pane (one cell's link, or one line's text).
    let mut open = None;
    if mods.ctrl && resp.hovered() {
        if let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p)) {
            if let Some(link) = link_at(&term, point_at(pos, off).0) {
                let painter = ui.painter().with_clip_rect(rect);
                let stroke = Stroke::new(1.0, Color32::from_rgb(120, 165, 245));
                for &(line, c0, c1) in &link.spans {
                    let row = line + off as i32;
                    let y = (origin.y + (row + 1) as f32 * ch).round() - 1.5;
                    painter.line_segment([pos2((origin.x + c0 as f32 * cw).round(), y), pos2((origin.x + c1 as f32 * cw).round(), y)], stroke);
                }
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                if resp.clicked_by(PointerButton::Primary) {
                    open = Some(link.target);
                }
            }
        }
    }

    // Wheel: whole lines; the remainder carries over so small touchpad deltas still add up.
    let mut wheel = Vec::new();
    if resp.hovered() {
        let lines = wheel_lines(ui, resp.id.with("scroll_acc"), ch, pane.rows as f32);
        if let (true, Some(pos)) = (lines != 0, ui.input(|i| i.pointer.hover_pos())) {
            wheel = wheel_bytes(mode, lines, point_at(pos, 0).0);
            if wheel.is_empty() {
                term.scroll_display(Scroll::Delta(lines));
            }
        }
    }
    let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
    drop(term);
    if track != before {
        ui.data_mut(|d| d.insert_temp(track_id, track));
    }

    if !report.is_empty() {
        pane.write(&report);
    }
    if paste_clipboard {
        if let Some(text) = clipboard_text() {
            paste(pane, &text, bracketed);
        }
    }
    if !wheel.is_empty() {
        pane.write(&wheel);
    }
    open
}

/// Whole Ctrl + mouse-wheel notches this frame (positive = away from you = bigger), taken out of the input so
/// nothing scrolls with them; touchpad fractions add up across frames.
pub fn take_ctrl_wheel(ctx: &egui::Context) -> i32 {
    let n: f32 = ctx.input_mut(|i| {
        let mut n = 0.0;
        i.events.retain(|e| match e {
            egui::Event::MouseWheel { unit, delta, modifiers, .. } if modifiers.ctrl => {
                n += match unit {
                    egui::MouseWheelUnit::Point => delta.y / 50.0,
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Page => delta.y * 3.0,
                };
                false
            }
            _ => true,
        });
        n
    });
    if n == 0.0 {
        return 0;
    }
    let id = egui::Id::new("ctrl-wheel-acc");
    let acc = ctx.data(|d| d.get_temp::<f32>(id).unwrap_or(0.0)) + n;
    let whole = acc.trunc();
    ctx.data_mut(|d| d.insert_temp(id, acc - whole));
    whole as i32
}

/// Whole wheel lines this frame (positive = up), accumulating fractions under `acc_id`.
fn wheel_lines(ui: &Ui, acc_id: egui::Id, ch: f32, rows: f32) -> i32 {
    // Raw wheel events (egui's smoothed delta trickles in over frames). A notch is one Line unit;
    // three terminal lines per notch, like Windows' default.
    let delta: f32 = ui.input(|i| {
        i.events.iter().map(|e| match e {
            // Ctrl + wheel zooms (see take_ctrl_wheel); it never scrolls the terminal.
            egui::Event::MouseWheel { modifiers, .. } if modifiers.ctrl => 0.0,
            egui::Event::MouseWheel { unit, delta, .. } => match unit {
                egui::MouseWheelUnit::Point => delta.y / ch,
                egui::MouseWheelUnit::Line => delta.y * 3.0,
                egui::MouseWheelUnit::Page => delta.y * rows,
            },
            _ => 0.0,
        }).sum()
    });
    if delta == 0.0 {
        return 0;
    }
    let acc = ui.data(|d| d.get_temp::<f32>(acc_id).unwrap_or(0.0)) + delta;
    let lines = acc.trunc() as i32;
    ui.data_mut(|d| d.insert_temp(acc_id, acc - lines as f32));
    lines
}

/// Whether pointer input goes to the program (it enabled mouse reporting, the view shows the live screen and
/// Shift isn't held) rather than to Scuttle's own selection / paste. Shift always bypasses, as in other terminals.
fn reports_clicks(mode: TermMode, display_offset: usize, shift: bool) -> bool {
    mode.intersects(TermMode::MOUSE_MODE) && display_offset == 0 && !shift
}

/// Modifier bits of a mouse report: Shift 4, Alt 8, Ctrl 16.
fn mod_bits(m: Modifiers) -> u8 {
    4 * m.shift as u8 + 8 * m.alt as u8 + 16 * m.ctrl as u8
}

/// One mouse report. `code`: button (0 left, 1 middle, 2 right, 64/65 wheel up/down) plus modifier bits, plus 32
/// for motion; `col`/`row` are 0-based cells. SGR (1006) says press `M` / release `m` with the button; the legacy
/// X10 form reports every release as button 3 and can't express positions past 223 (UTF-8 mode 1005: 2015).
fn mouse_report(mode: TermMode, code: u8, pressed: bool, col: usize, row: usize) -> Option<Vec<u8>> {
    let (x, y) = (col + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        return Some(format!("\x1b[<{code};{x};{y}{}", if pressed { 'M' } else { 'm' }).into_bytes());
    }
    let code = if pressed { code } else { (code & !0b11) | 3 };
    let mut out = vec![0x1b, b'[', b'M', 32 + code];
    for v in [x, y] {
        if mode.contains(TermMode::UTF8_MOUSE) {
            let c = char::from_u32(32 + v as u32).filter(|_| v <= 2015)?;
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        } else if v <= 223 {
            out.push(32 + v as u8);
        } else {
            return None;
        }
    }
    Some(out)
}

/// A link on screen: its target and where it is drawn, as (grid line, first column, end column) per row.
struct Link {
    target: String,
    spans: Vec<(i32, usize, usize)>,
}

/// The link at grid point `at`: an OSC 8 hyperlink on that cell, else a plain http(s) URL in the text of its
/// (soft-wrapped) line. Only visible rows are looked at; called for the pointer's cell while Ctrl is held.
fn link_at<L>(term: &alacritty_terminal::term::Term<L>, mut at: Point) -> Option<Link> {
    let grid = term.grid();
    let cols = grid.columns();
    let off = grid.display_offset() as i32;
    let (top, bottom) = (-off, grid.screen_lines() as i32 - 1 - off);
    if cols == 0 || at.line.0 < top || at.line.0 > bottom {
        return None;
    }
    if grid[at].flags.contains(Flags::WIDE_CHAR_SPACER) && at.column.0 > 0 {
        at.column = Column(at.column.0 - 1);
    }
    if let Some(h) = grid[at].hyperlink() {
        // The same link id on neighbouring rows is the same link (wrapped, or a program's own line breaks).
        let span = |line: i32| -> Option<(i32, usize, usize)> {
            let row = &grid[Line(line)];
            let mut found = None;
            for c in 0..cols {
                if row[Column(c)].hyperlink().is_some_and(|x| x.id() == h.id()) {
                    found = Some((found.map_or(c, |(f, _)| f), c));
                }
            }
            found.map(|(f, l)| (line, f, l + 1))
        };
        let mut spans = vec![span(at.line.0)?];
        let mut l = at.line.0;
        while l > top {
            l -= 1;
            let Some(s) = span(l) else { break };
            spans.push(s);
        }
        let mut l = at.line.0;
        while l < bottom {
            l += 1;
            let Some(s) = span(l) else { break };
            spans.push(s);
        }
        return Some(Link { target: h.uri().to_string(), spans });
    }

    // Plain URL: the logical line through the pointer (rows joined where the terminal wrapped them).
    let wrapped = |line: i32| grid[Line(line)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let mut first = at.line.0;
    while first > top && wrapped(first - 1) {
        first -= 1;
    }
    let mut last = at.line.0;
    while last < bottom && wrapped(last) {
        last += 1;
    }
    let mut chars = Vec::new();
    let mut cells = Vec::new();
    let mut idx = None;
    for line in first..=last {
        let row = &grid[Line(line)];
        for c in 0..cols {
            let cell = &row[Column(c)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            if line == at.line.0 && c == at.column.0 {
                idx = Some(chars.len());
            }
            chars.push(cell.c);
            cells.push((line, c, if cell.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 }));
        }
    }
    let r = crate::links::url_at(&chars, idx?)?;
    let mut spans: Vec<(i32, usize, usize)> = Vec::new();
    for &(line, c, w) in &cells[r.clone()] {
        match spans.last_mut() {
            Some(s) if s.0 == line => s.2 = c + w,
            _ => spans.push((line, c, c + w)),
        }
    }
    Some(Link { target: chars[r].iter().collect(), spans })
}

/// What a wheel turn of `lines` (positive = up) sends to the program, if anything.
/// Full-screen programs like Claude Code run on the alternate screen, which has no scrollback:
/// with mouse reporting on they get wheel events, otherwise (alternate scroll mode) arrow keys,
/// like other terminals. Empty means: scroll our own scrollback instead.
fn wheel_bytes(mode: TermMode, lines: i32, at: Point) -> Vec<u8> {
    let n = lines.unsigned_abs().min(30) as usize;
    if mode.intersects(TermMode::MOUSE_MODE) {
        let button = if lines > 0 { 64 } else { 65 };
        mouse_report(mode, button, true, at.column.0, at.line.0.max(0) as usize).unwrap_or_default().repeat(n)
    } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
        let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
            (true, true) => b"\x1bOA",
            (true, false) => b"\x1b[A",
            (false, true) => b"\x1bOB",
            (false, false) => b"\x1b[B",
        };
        key.repeat(n)
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_keys_and_their_shifted_pass_through_encode_alike() {
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let ctrl_shift = Modifiers { shift: true, ..ctrl };
        for (key, bytes) in [
            (Key::T, vec![0x14]),
            (Key::W, vec![0x17]),
            (Key::Num1, b"1".to_vec()),
            (Key::Num2, vec![0]),
            (Key::Num3, vec![0x1b]),
            (Key::Num4, vec![0x1c]),
            (Key::Num5, vec![0x1d]),
            (Key::Num6, vec![0x1e]),
            (Key::Num7, vec![0x1f]),
            (Key::Num8, vec![0x7f]),
            (Key::Num9, b"9".to_vec()),
        ] {
            assert_eq!(encode_key(key, ctrl, false), Some(bytes.clone()), "{key:?}");
            assert_eq!(encode_key(key, ctrl_shift, false), Some(bytes), "shift {key:?}");
        }
        // Unchanged elsewhere: Alt prefixes ESC, arrows carry their modifiers, plain letters are text events.
        assert_eq!(encode_key(Key::N, Modifiers::ALT, false), Some(b"\x1bn".to_vec()));
        assert_eq!(encode_key(Key::ArrowLeft, Modifiers::ALT, false), Some(b"\x1b[1;3D".to_vec()));
        assert_eq!(encode_key(Key::T, Modifiers::NONE, false), None);
    }

    #[test]
    fn copied_pill_is_solid_then_fades_then_stops_repainting() {
        // Solid: one repaint scheduled for the end of the solid phase, not every frame.
        assert_eq!(copied_phase(0.2), Some((1.0, COPIED_SOLID - 0.2)));
        let (alpha, next) = copied_phase(COPIED_SOLID + COPIED_FADE / 2.0).unwrap();
        assert!((alpha - 0.5).abs() < 1e-3 && next < 0.05);
        assert_eq!(copied_phase(COPIED_SOLID + COPIED_FADE), None);
        assert_eq!(copied_phase(-1.0), None);
    }

    #[test]
    fn wheel_goes_where_the_program_wants_it() {
        let at = Point::new(Line(4), Column(9));
        // Plain shell: scroll our own scrollback.
        assert!(wheel_bytes(TermMode::default(), 3, at).is_empty());
        // Full-screen app without mouse reporting: arrow keys (alternate scroll).
        let alt = TermMode::default() | TermMode::ALT_SCREEN;
        assert_eq!(wheel_bytes(alt, 2, at), b"\x1b[A\x1b[A");
        assert_eq!(wheel_bytes(alt | TermMode::APP_CURSOR, -1, at), b"\x1bOB");
        // Mouse reporting: wheel events at the pointer cell (1-based), SGR or legacy encoding.
        let sgr = alt | TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(wheel_bytes(sgr, 1, at), b"\x1b[<64;10;5M");
        assert_eq!(wheel_bytes(sgr, -2, at), b"\x1b[<65;10;5M\x1b[<65;10;5M");
        assert_eq!(wheel_bytes(TermMode::MOUSE_DRAG, 1, at), vec![0x1b, b'[', b'M', 96, 42, 37]);
    }

    #[test]
    fn clicks_are_encoded_for_the_program() {
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        // SGR: 1-based cell, M = press, m = release with the same button.
        assert_eq!(mouse_report(sgr, 0, true, 9, 4).unwrap(), b"\x1b[<0;10;5M");
        assert_eq!(mouse_report(sgr, 0, false, 9, 4).unwrap(), b"\x1b[<0;10;5m");
        assert_eq!(mouse_report(sgr, 1, true, 0, 0).unwrap(), b"\x1b[<1;1;1M");
        assert_eq!(mouse_report(sgr, 2, false, 0, 0).unwrap(), b"\x1b[<2;1;1m");
        // Drag with the left button (motion bit), hover motion with no button (35); far positions are fine.
        assert_eq!(mouse_report(sgr, 32, true, 300, 100).unwrap(), b"\x1b[<32;301;101M");
        assert_eq!(mouse_report(sgr, 35, true, 2, 3).unwrap(), b"\x1b[<35;3;4M");
        // Legacy X10: 32 + button, 32 + 1-based col/row; every release is button 3.
        let x10 = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(mouse_report(x10, 0, true, 9, 4).unwrap(), vec![0x1b, b'[', b'M', 32, 42, 37]);
        assert_eq!(mouse_report(x10, 2, false, 9, 4).unwrap(), vec![0x1b, b'[', b'M', 35, 42, 37]);
        assert_eq!(mouse_report(x10, 32, true, 0, 0).unwrap(), vec![0x1b, b'[', b'M', 64, 33, 33]);
        // Ctrl survives the release code: 16 + 3.
        assert_eq!(mouse_report(x10, 16, false, 0, 0).unwrap(), vec![0x1b, b'[', b'M', 32 + 19, 33, 33]);
        // Positions past 223 can't be expressed in X10; UTF-8 mode encodes them as characters.
        assert_eq!(mouse_report(x10, 0, true, 223, 0), None);
        assert_eq!(mouse_report(x10, 0, true, 222, 0).unwrap(), vec![0x1b, b'[', b'M', 32, 255, 33]);
        let utf8 = x10 | TermMode::UTF8_MOUSE;
        let mut want = vec![0x1b, b'[', b'M', 32];
        want.extend("\u{120}".as_bytes()); // 32 + 256
        want.push(33);
        assert_eq!(mouse_report(utf8, 0, true, 255, 0).unwrap(), want);
    }

    #[test]
    fn modifier_bits() {
        assert_eq!(mod_bits(Modifiers::NONE), 0);
        assert_eq!(mod_bits(Modifiers::SHIFT), 4);
        assert_eq!(mod_bits(Modifiers::ALT), 8);
        assert_eq!(mod_bits(Modifiers::CTRL), 16);
        assert_eq!(mod_bits(Modifiers::CTRL | Modifiers::ALT), 24);
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(mouse_report(sgr, 0 | mod_bits(Modifiers::CTRL), true, 0, 0).unwrap(), b"\x1b[<16;1;1M");
        assert_eq!(mouse_report(sgr, 32 + 2 | mod_bits(Modifiers::ALT), true, 0, 0).unwrap(), b"\x1b[<42;1;1M");
    }

    #[test]
    fn shift_and_scrollback_bypass_reporting() {
        let shell = TermMode::default();
        let claude = TermMode::ALT_SCREEN | TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE;
        // No reporting: our own selection.
        assert!(!reports_clicks(shell, 0, false));
        // Every reporting mode (1000 / 1002 / 1003) takes clicks.
        assert!(reports_clicks(claude, 0, false));
        assert!(reports_clicks(TermMode::MOUSE_REPORT_CLICK, 0, false));
        assert!(reports_clicks(TermMode::MOUSE_DRAG, 0, false));
        // Shift bypasses; so does looking at scrollback.
        assert!(!reports_clicks(claude, 0, true));
        assert!(!reports_clicks(TermMode::MOUSE_REPORT_CLICK, 5, false));
    }
}
