//! The window's size, place and side-panel width, kept in `window.json` so the next window opens the same way.
//! Read once at start; written only after the geometry changed and then stayed put for a second, and on close.

use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Geometry {
    /// Outer top-left corner and inner size, in points, of the window when not maximized.
    pub pos: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    pub maximized: bool,
    /// Width of the agents panel.
    pub side: Option<f32>,
}

fn path() -> PathBuf {
    crate::proto::base_dir().join("window.json")
}

pub fn load() -> Geometry {
    let Some(v) = std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else {
        return Geometry::default();
    };
    let pair = |k: &str| Some([v[k][0].as_f64()? as f32, v[k][1].as_f64()? as f32]);
    Geometry {
        pos: pair("pos").filter(|p| crate::platform::on_screen(*p)),
        size: pair("size").filter(|s| (300.0..20000.0).contains(&s[0]) && (200.0..20000.0).contains(&s[1])),
        maximized: v["maximized"].as_bool().unwrap_or(false),
        side: v["side"].as_f64().map(|w| w as f32).filter(|w| (100.0..10000.0).contains(w)),
    }
}

pub struct WinState {
    saved: Geometry,
    cur: Geometry,
    changed_at: Option<Instant>,
}

impl WinState {
    pub fn new(saved: Geometry) -> Self {
        Self { saved, cur: saved, changed_at: None }
    }

    /// Call once a frame with what egui reports (a few float compares; writes at most once per settled change).
    pub fn track(&mut self, ctx: &egui::Context, side: Option<f32>) {
        let (outer, inner, maximized, minimized) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.maximized.unwrap_or(false), v.minimized.unwrap_or(false))
        });
        if minimized {
            return;
        }
        let mut g = self.cur;
        g.maximized = maximized;
        if !maximized {
            // A maximized window keeps the size and place it goes back to.
            // Wayland tells neither: only the size is known there, from what is drawn on.
            let size = inner.map(|i| i.size()).unwrap_or_else(|| ctx.content_rect().size());
            if let Some(o) = outer {
                g.pos = Some([o.min.x.round(), o.min.y.round()]);
            }
            if outer.is_some() == inner.is_some() {
                g.size = Some([size.x.round(), size.y.round()]);
            }
        }
        if let Some(w) = side {
            g.side = Some(w.round());
        }
        if g != self.cur {
            self.cur = g;
            self.changed_at = Some(Instant::now());
        }
        if self.changed_at.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        self.changed_at = None;
        if self.cur == self.saved {
            return;
        }
        let g = self.cur;
        let v = serde_json::json!({ "pos": g.pos, "size": g.size, "maximized": g.maximized, "side": g.side });
        let tmp = path().with_extension("tmp");
        if std::fs::write(&tmp, v.to_string()).is_ok() && std::fs::rename(&tmp, path()).is_ok() {
            self.saved = g;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::platform::on_screen;

    #[test]
    fn primary_monitor_corner_is_on_screen_and_far_away_is_not() {
        assert!(on_screen([100.0, 100.0]));
        assert!(!on_screen([-100000.0, 100.0]));
        #[cfg(windows)] // elsewhere the window manager sees to it
        assert!(!on_screen([100.0, 100000.0]));
    }
}
