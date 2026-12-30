//! Thread-safe, append-only, session-timestamped & scoped JSONL flight recorder + SHA-256 hashing.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

struct RecorderState {
    session_id: String,
    base_log_path: PathBuf,
    next_seq: u64,
    fixed_path: bool,
}

static STATE: OnceLock<Mutex<RecorderState>> = OnceLock::new();

fn state() -> &'static Mutex<RecorderState> {
    STATE.get_or_init(|| {
        let (sid, path) = make_timestamped_session_path("logs");
        Mutex::new(RecorderState {
            session_id: sid,
            base_log_path: path,
            next_seq: 1,
            fixed_path: false,
        })
    })
}

/// Convert Unix epoch seconds to `(year, month, day, hour, min, sec)` in UTC.
fn utc_components(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let sec = (secs % 60) as u32;
    let total_min = secs / 60;
    let min = (total_min % 60) as u32;
    let total_hr = total_min / 60;
    let hr = (total_hr % 24) as u32;
    let days = (total_hr / 24) as i64;

    // Howard Hinnant's civil_from_days algorithm (days since 1970-01-01).
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d, hr, min, sec)
}

pub fn make_timestamped_session_path(logs_root: &str) -> (String, PathBuf) {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (y, m, d, hh, mm, ss) = utc_components(dur.as_secs());
    let millis = dur.subsec_millis();
    let sid = format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}-{millis:03}-{}", process::id());
    let path = Path::new(logs_root)
        .join("sessions")
        .join(&sid)
        .join("flight_recorder.jsonl");
    (sid, path)
}

/// Initialize the active session log. When `explicit_log_path` is `None`, always creates a new
/// timestamped session directory under `logs/sessions/<UTC-ts>-<pid>/`.
pub fn init_session(explicit_log_path: Option<&str>) -> String {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = explicit_log_path {
        let pb = PathBuf::from(p);
        let max_seq = scan_max_seq(&pb);
        st.session_id = format!("fixed-{}", process::id());
        st.base_log_path = pb;
        st.next_seq = max_seq + 1;
        st.fixed_path = true;
    } else {
        let (sid, pb) = make_timestamped_session_path("logs");
        st.session_id = sid;
        st.base_log_path = pb;
        st.next_seq = 1;
        st.fixed_path = false;
    }
    st.base_log_path.to_string_lossy().to_string()
}

/// Rotate to a fresh timestamped session log (used on `--keep-alive` browser reconnects).
pub fn rotate_session() -> String {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.fixed_path {
        let (sid, pb) = make_timestamped_session_path("logs");
        st.session_id = sid;
        st.base_log_path = pb;
        st.next_seq = 1;
    }
    st.base_log_path.to_string_lossy().to_string()
}

pub fn current_session_id() -> String {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session_id
        .clone()
}

pub fn current_captures_dir() -> PathBuf {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let parent = st.base_log_path.parent().unwrap_or_else(|| Path::new("."));
    parent.join("captures")
}

/// Sanitize a scope name to safe filename characters (`[a-z0-9_-]`).
pub fn sanitize_scope(scope: &str) -> String {
    let cleaned: String = scope
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if cleaned.is_empty() {
        "general".to_string()
    } else {
        cleaned
    }
}

/// Resolve the log file path for a given scope (`all` uses main `base_log_path`).
pub fn scope_log_path(base_log_path: &str, scope: &str) -> PathBuf {
    let norm = sanitize_scope(scope);
    if norm == "all" || norm == "flight_recorder" {
        return PathBuf::from(base_log_path);
    }
    let base = Path::new(base_log_path);
    let parent = base.parent().unwrap_or_else(|| Path::new("."));
    parent.join("scopes").join(format!("{norm}.jsonl"))
}

fn scan_max_seq(path: &Path) -> u64 {
    let mut max_seq: u64 = 0;
    if let Ok(f) = fs::File::open(path) {
        let mut lines_count: u64 = 0;
        for line in BufReader::new(f).lines().flatten() {
            if line.trim().is_empty() {
                continue;
            }
            lines_count += 1;
            if let Some(s) = extract_u64_field(&line, "\"seq\":") {
                if s > max_seq {
                    max_seq = s;
                }
            }
        }
        if max_seq == 0 {
            max_seq = lines_count;
        }
    }
    max_seq
}

pub fn extract_u64_field(line: &str, key: &str) -> Option<u64> {
    let idx = line.find(key)?;
    let rest = line[idx + key.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut s: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = s;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        s[0] = s[0].wrapping_add(a); s[1] = s[1].wrapping_add(b);
        s[2] = s[2].wrapping_add(c); s[3] = s[3].wrapping_add(d);
        s[4] = s[4].wrapping_add(e); s[5] = s[5].wrapping_add(f);
        s[6] = s[6].wrapping_add(g); s[7] = s[7].wrapping_add(h);
    }
    let mut hex = String::with_capacity(64);
    for v in s {
        hex.push_str(&format!("{v:08x}"));
    }
    hex
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn append_line(path: &Path, line: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line)?;
    f.sync_data()?;
    Ok(())
}

/// Append to the currently active session log (and its `scopes/<scope>.jsonl` file).
pub fn append_active_scoped_event(
    scope: &str,
    op: &str,
    untrusted_payload: &str,
    findings_count: usize,
) -> io::Result<(u64, String)> {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let base_str = st.base_log_path.to_string_lossy().to_string();
    let seq = st.next_seq;
    st.next_seq += 1;
    let res = write_scoped_line(&base_str, seq, scope, op, untrusted_payload, findings_count)?;
    Ok((seq, res))
}

/// Append to an explicit `base_log_path` (used directly by unit tests or isolated paths).
pub fn append_scoped_event_to_path(
    base_log_path: &str,
    scope: &str,
    op: &str,
    untrusted_payload: &str,
    findings_count: usize,
) -> io::Result<(u64, String)> {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let seq = if st.base_log_path == Path::new(base_log_path) {
        let s = st.next_seq;
        st.next_seq += 1;
        s
    } else {
        scan_max_seq(Path::new(base_log_path)) + 1
    };
    let digest = write_scoped_line(base_log_path, seq, scope, op, untrusted_payload, findings_count)?;
    Ok((seq, digest))
}

fn write_scoped_line(
    base_log_path: &str,
    seq: u64,
    scope: &str,
    op: &str,
    untrusted_payload: &str,
    findings_count: usize,
) -> io::Result<String> {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let ts = dur.as_secs();
    let ts_ms = dur.as_millis();
    let digest = sha256_hex(untrusted_payload.as_bytes());
    let norm_scope = sanitize_scope(scope);

    let cap = if norm_scope == "replay" || norm_scope == "behavior" {
        16384
    } else {
        1024
    };
    let preview: String = untrusted_payload.chars().take(cap).collect();
    let line = format!(
        "{{\"seq\":{},\"ts\":{},\"ts_ms\":{},\"scope\":\"{}\",\"op\":\"{}\",\"payload_sha256\":\"{}\",\"trust\":\"untrusted_data\",\"scanner_findings\":{},\"preview\":\"{}\"}}\n",
        seq,
        ts,
        ts_ms,
        json_escape(&norm_scope),
        json_escape(op),
        digest,
        findings_count,
        json_escape(&preview)
    );

    append_line(Path::new(base_log_path), line.as_bytes())?;
    let scoped_path = scope_log_path(base_log_path, &norm_scope);
    if scoped_path != Path::new(base_log_path) {
        append_line(&scoped_path, line.as_bytes())?;
    }
    Ok(digest)
}

/// Read lines from the active session (or explicit `base_log_path`) with `seq > after_seq`.
pub fn read_events_since(explicit_log_path: Option<&str>, scope: &str, after_seq: u64) -> String {
    let base_owned = match explicit_log_path {
        Some(p) => p.to_string(),
        None => state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .base_log_path
            .to_string_lossy()
            .to_string(),
    };
    let target = scope_log_path(&base_owned, scope);
    let raw = fs::read_to_string(&target).unwrap_or_default();
    if after_seq == 0 {
        return raw;
    }
    let mut out = String::new();
    for (idx, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let seq = extract_u64_field(line, "\"seq\":").unwrap_or((idx + 1) as u64);
        if seq > after_seq {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}
