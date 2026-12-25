//! Procedurally drawn box-drawing and block-element glyphs, so lines and blocks are seamless
//! regardless of the font (fonts leave gaps between cells and often lack these glyphs).

use egui::{Color32, Painter, Rect, pos2};

/// (left, right, up, down) stroke weights: 0 none, 1 light, 2 heavy.
fn box_segments(c: char) -> Option<(u8, u8, u8, u8)> {
    Some(match c {
        '─' | '╌' | '┄' | '┈' => (1, 1, 0, 0),
        '━' | '╍' | '┅' | '┉' => (2, 2, 0, 0),
        '│' | '╎' | '┆' | '┊' => (0, 0, 1, 1),
        '┃' | '╏' | '┇' | '┋' => (0, 0, 2, 2),
        '┌' | '╭' => (0, 1, 0, 1),
        '┐' | '╮' => (1, 0, 0, 1),
        '└' | '╰' => (0, 1, 1, 0),
        '┘' | '╯' => (1, 0, 1, 0),
        '├' => (0, 1, 1, 1),
        '┤' => (1, 0, 1, 1),
        '┬' => (1, 1, 0, 1),
        '┴' => (1, 1, 1, 0),
        '┼' => (1, 1, 1, 1),
        '┏' => (0, 2, 0, 2),
        '┓' => (2, 0, 0, 2),
        '┗' => (0, 2, 2, 0),
        '┛' => (2, 0, 2, 0),
        '┣' => (0, 2, 2, 2),
        '┫' => (2, 0, 2, 2),
        '┳' => (2, 2, 0, 2),
        '┻' => (2, 2, 2, 0),
        '╋' => (2, 2, 2, 2),
        '═' => (2, 2, 0, 0),
        '║' => (0, 0, 2, 2),
        '╔' => (0, 2, 0, 2),
        '╗' => (2, 0, 0, 2),
        '╚' => (0, 2, 2, 0),
        '╝' => (2, 0, 2, 0),
        '╠' => (0, 2, 2, 2),
        '╣' => (2, 0, 2, 2),
        '╦' => (2, 2, 0, 2),
        '╩' => (2, 2, 2, 0),
        '╬' => (2, 2, 2, 2),
        _ => return None,
    })
}

/// Returns true if `c` was drawn.
pub fn draw(p: &Painter, c: char, r: Rect, fg: Color32, bg: Color32) -> bool {
    let u = c as u32;
    if c == '⎿' && cfg!(not(windows)) {
        // Claude Code hangs every tool result on this one, and no usual Linux font has it.
        let t = (r.height() / 14.0).round().max(1.0);
        let (x, y) = ((r.left() + r.width() * 0.3).round(), (r.top() + r.height() * 0.62).round());
        p.rect_filled(Rect::from_min_max(pos2(x, r.top()), pos2(x + t, y)), 0.0, fg);
        p.rect_filled(Rect::from_min_max(pos2(x, y - t), pos2(r.right(), y)), 0.0, fg);
        return true;
    }
    if !(0x2500..=0x259F).contains(&u) {
        return false;
    }
    if u < 0x2580 {
        let Some((l, rt, up, dn)) = box_segments(c) else { return false };
        let light = (r.height() / 14.0).round().max(1.0);
        let t = |w: u8| if w == 2 { light * 2.0 } else { light };
        let (cx, cy) = (r.center().x, r.center().y);
        let seg = |x0: f32, y0: f32, x1: f32, y1: f32| p.rect_filled(Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), 0.0, fg);
        // Pixel-aligned bars; arms overlap the cell edges by half a pixel so neighbours never leave seams.
        let hy = |w: u8| {
            let y0 = (cy - t(w) / 2.0).round();
            (y0, y0 + t(w))
        };
        let vx = |w: u8| {
            let x0 = (cx - t(w) / 2.0).round();
            (x0, x0 + t(w))
        };
        let vmax = t(up.max(dn)) * (up.max(dn) > 0) as u8 as f32;
        let hmax = t(l.max(rt)) * (l.max(rt) > 0) as u8 as f32;
        let jx = cx.round();
        let jy = cy.round();
        if l > 0 {
            let (y0, y1) = hy(l);
            seg(r.left() - 0.5, y0, jx + vmax / 2.0, y1);
        }
        if rt > 0 {
            let (y0, y1) = hy(rt);
            seg(jx - vmax / 2.0, y0, r.right() + 0.5, y1);
        }
        if up > 0 {
            let (x0, x1) = vx(up);
            seg(x0, r.top() - 0.5, x1, jy + hmax / 2.0);
        }
        if dn > 0 {
            let (x0, x1) = vx(dn);
            seg(x0, jy - hmax / 2.0, x1, r.bottom() + 0.5);
        }
        return true;
    }
    // Block elements.
    let (x0, y0, x1, y1) = (r.left(), r.top(), r.right(), r.bottom());
    let (w, h) = (r.width(), r.height());
    let fill = |a: f32, b: f32, c: f32, d: f32, col: Color32| {
        // Overlap neighbouring cells by half a pixel where the block touches the cell edge.
        let e = |v: f32, edge: f32, dir: f32| if (v - edge).abs() < 0.01 { v + dir * 0.5 } else { v };
        p.rect_filled(Rect::from_min_max(pos2(e(a, x0, -1.0), e(b, y0, -1.0)), pos2(e(c, x1, 1.0), e(d, y1, 1.0))), 0.0, col);
    };
    match u {
        0x2580 => fill(x0, y0, x1, y0 + (h / 2.0).round(), fg),
        0x2581..=0x2587 => {
            let n = (u - 0x2580) as f32 / 8.0;
            fill(x0, y1 - (h * n).round(), x1, y1, fg)
        }
        0x2588 => fill(x0, y0, x1, y1, fg),
        0x2589..=0x258F => {
            let n = (0x2590 - u) as f32 / 8.0;
            fill(x0, y0, x0 + (w * n).round(), y1, fg)
        }
        0x2590 => fill(x0 + (w / 2.0).round(), y0, x1, y1, fg),
        0x2591 => fill(x0, y0, x1, y1, blend(bg, fg, 0.25)),
        0x2592 => fill(x0, y0, x1, y1, blend(bg, fg, 0.5)),
        0x2593 => fill(x0, y0, x1, y1, blend(bg, fg, 0.75)),
        0x2594 => fill(x0, y0, x1, y0 + (h / 8.0).round().max(1.0), fg),
        0x2595 => fill(x1 - (w / 8.0).round().max(1.0), y0, x1, y1, fg),
        0x2596..=0x259F => {
            // bit0 UL, bit1 UR, bit2 LL, bit3 LR
            let m: u8 = match u {
                0x2596 => 0b0100,
                0x2597 => 0b1000,
                0x2598 => 0b0001,
                0x2599 => 0b1101,
                0x259A => 0b1001,
                0x259B => 0b0111,
                0x259C => 0b1011,
                0x259D => 0b0010,
                0x259E => 0b0110,
                _ => 0b1110,
            };
            let mx = (x0 + w / 2.0).round();
            let my = (y0 + h / 2.0).round();
            if m & 1 != 0 {
                fill(x0, y0, mx, my, fg);
            }
            if m & 2 != 0 {
                fill(mx, y0, x1, my, fg);
            }
            if m & 4 != 0 {
                fill(x0, my, mx, y1, fg);
            }
            if m & 8 != 0 {
                fill(mx, my, x1, y1, fg);
            }
        }
        _ => return false,
    }
    true
}

fn blend(bg: Color32, fg: Color32, t: f32) -> Color32 {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(m(bg.r(), fg.r()), m(bg.g(), fg.g()), m(bg.b(), fg.b()))
}
