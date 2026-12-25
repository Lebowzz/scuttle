//! Wire protocol between the scuttle window (client) and the background daemon.
//!
//! Frame: `[u32 LE length][u8 kind][payload]` where length = 1 + payload.len().
//! Control payloads are JSON; pane byte streams are `[u64 LE pane id][raw bytes]`.
//! Shared by the GUI, the daemon and the `scut` helper (via `#[path]`).

use std::io::{self, Read, Write};
use std::path::PathBuf;

// client -> daemon
pub const C_HELLO: u8 = 1;
pub const C_SPAWN: u8 = 2;
pub const C_INPUT: u8 = 3;
pub const C_RESIZE: u8 = 4;
pub const C_KILL: u8 = 5;
pub const C_WORKSPACE: u8 = 6;
pub const C_SHUTDOWN: u8 = 7;

// daemon -> client
pub const D_WELCOME: u8 = 101;
pub const D_CREATED: u8 = 102;
pub const D_OUTPUT: u8 = 103;
/// Serialized screen + scrollback of a pane; applied to a fresh terminal on attach.
pub const D_REPLAY: u8 = 104;
pub const D_EXIT: u8 = 105;

/// Bumped whenever the wire format changes; a client refuses to talk to a daemon of another version.
pub const VERSION: u32 = 1;

const MAX_FRAME: usize = 64 * 1024 * 1024;

pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(payload.len() + 5);
    v.extend_from_slice(&((payload.len() + 1) as u32).to_le_bytes());
    v.push(kind);
    v.extend_from_slice(payload);
    v
}

pub fn pane_frame(kind: u8, pane: u64, bytes: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(bytes.len() + 8);
    p.extend_from_slice(&pane.to_le_bytes());
    p.extend_from_slice(bytes);
    frame(kind, &p)
}

pub fn json_frame(kind: u8, v: &serde_json::Value) -> Vec<u8> {
    frame(kind, v.to_string().as_bytes())
}

pub fn split_pane_payload(p: &[u8]) -> Option<(u64, &[u8])> {
    if p.len() < 8 {
        return None;
    }
    Some((u64::from_le_bytes(p[..8].try_into().ok()?), &p[8..]))
}

pub fn read_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad frame length"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let kind = body[0];
    body.remove(0);
    Ok((kind, body))
}

pub fn write_all(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    w.write_all(bytes)?;
    w.flush()
}

/// Base directory for daemon state. `SCUTTLE_HOME` overrides it (used by tests so they never touch
/// the real daemon).
pub fn base_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("SCUTTLE_HOME") {
        return PathBuf::from(h);
    }
    crate::platform::state_dir()
}

/// Make sure `base_dir` exists and, unless `SCUTTLE_HOME` chose it, that other users can't look into it.
pub fn create_base_dir() -> io::Result<()> {
    crate::platform::create_state_dir(&base_dir(), std::env::var_os("SCUTTLE_HOME").is_none())
}

pub fn daemon_json() -> PathBuf {
    base_dir().join("daemon.json")
}

/// (port, token) of a running daemon, if the file exists.
pub fn read_daemon_info() -> Option<(u16, String)> {
    let s = std::fs::read_to_string(daemon_json()).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    Some((v["port"].as_u64()? as u16, v["token"].as_str()?.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let f = pane_frame(D_OUTPUT, 42, b"hello");
        let (k, p) = read_frame(&mut &f[..]).unwrap();
        assert_eq!(k, D_OUTPUT);
        let (id, bytes) = split_pane_payload(&p).unwrap();
        assert_eq!((id, bytes), (42, &b"hello"[..]));
    }

    #[test]
    fn rejects_bad_lengths() {
        assert!(read_frame(&mut &[0u8, 0, 0, 0][..]).is_err());
        assert!(read_frame(&mut &[0xff, 0xff, 0xff, 0x7f, 1][..]).is_err());
        assert!(read_frame(&mut &[5u8, 0, 0, 0, 1][..]).is_err()); // truncated
    }
}
