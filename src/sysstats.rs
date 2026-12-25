//! Tiny system monitor: CPU, RAM, our own footprint and free disk, read straight from the OS (no extra crates).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::platform;

/// Busy percentage from two (idle, total) samples.
pub fn cpu_percent(prev: (u64, u64), cur: (u64, u64)) -> f32 {
    let idle = cur.0.saturating_sub(prev.0) as f32;
    let total = cur.1.saturating_sub(prev.1) as f32;
    if total <= 0.0 { 0.0 } else { ((total - idle) / total * 100.0).clamp(0.0, 100.0) }
}

pub struct Sampler {
    last: Instant,
    prev_cpu: Option<(u64, u64)>,
    pub cpu: f32,
    pub cpu_hist: VecDeque<f32>,
    pub ram_used: u64,
    pub ram_total: u64,
    /// This window / the session daemon, private bytes.
    pub window_bytes: u64,
    pub daemon_bytes: u64,
    pub disk_free: u64,
    pub disk_total: u64,
    daemon_pid: Option<u32>,
    ticks: u32,
}

impl Sampler {
    pub fn new() -> Self {
        Self {
            last: Instant::now() - Duration::from_secs(10),
            prev_cpu: None,
            cpu: 0.0,
            cpu_hist: VecDeque::with_capacity(61),
            ram_used: 0,
            ram_total: 0,
            window_bytes: 0,
            daemon_bytes: 0,
            disk_free: 0,
            disk_total: 0,
            daemon_pid: None,
            ticks: 0,
        }
    }

    /// Sample at most once per second. Only called while the stats are shown.
    pub fn tick(&mut self) {
        let gap = self.last.elapsed();
        if gap < Duration::from_secs(1) {
            return;
        }
        if gap > Duration::from_secs(5) {
            // Not sampled for a while (the stats were hidden): the old graph would be stitched to the new one.
            self.prev_cpu = None;
            self.cpu_hist.clear();
        }
        self.last = Instant::now();
        if let Some(cur) = platform::cpu_times() {
            if let Some(p) = self.prev_cpu {
                self.cpu = cpu_percent(p, cur);
                if self.cpu_hist.len() >= 60 {
                    self.cpu_hist.pop_front();
                }
                self.cpu_hist.push_back(self.cpu);
            }
            self.prev_cpu = Some(cur);
        }
        if let Some((used, total)) = platform::ram() {
            (self.ram_used, self.ram_total) = (used, total);
        }
        self.window_bytes = platform::private_bytes(std::process::id());

        if self.ticks % 10 == 0 {
            self.daemon_pid = std::fs::read_to_string(crate::proto::daemon_json())
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v["pid"].as_u64())
                .map(|p| p as u32);
            if let Some((free, total)) = platform::disk() {
                (self.disk_free, self.disk_total) = (free, total);
            }
        }
        self.ticks = self.ticks.wrapping_add(1);
        self.daemon_bytes = self.daemon_pid.map(platform::private_bytes).unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_percent_from_deltas() {
        // 100 ticks total, 75 idle -> 25% busy (kernel includes idle)
        assert!((cpu_percent((0, 0), (75, 100)) - 25.0).abs() < 0.01);
        assert_eq!(cpu_percent((5, 20), (5, 20)), 0.0); // no time passed
        assert_eq!(cpu_percent((0, 0), (100, 100)), 0.0); // all idle
    }

    #[test]
    fn sampler_reads_real_numbers() {
        let mut s = Sampler::new();
        s.tick();
        assert!(s.ram_total > 0 && s.ram_used > 0 && s.ram_used <= s.ram_total);
        assert!(s.window_bytes > 0);
        assert!(s.disk_total > 0);
    }
}
