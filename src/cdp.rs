//! Pure-Rust std-only Chrome DevTools Protocol (CDP) client, WebSocket transport,
//! isolated-world live user telemetry tapper, and external control-plane executors.

use crate::recorder;
use crate::scanner;

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WORLD_NAME: &str = "agent_harness_isolated";
const BINDING_NAME: &str = "__agentHarnessEmit";

const TAP_JS_TEMPLATE: &str = r#"(() => {
  if (globalThis.__agentTapInstalled) return;
  globalThis.__agentTapInstalled = true;
  const TAB_ID = "__TAB_ID__";

  const cssPath = (el) => {
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return '#' + CSS.escape(el.id);
    const tid = el.getAttribute && (el.getAttribute('data-testid') || el.getAttribute('data-test'));
    if (tid) return `${el.tagName.toLowerCase()}[data-testid="${tid.replace(/"/g, '\\"')}"]`;
    const parts = [];
    let cur = el;
    for (let depth = 0; cur && cur.nodeType === 1 && depth < 4; depth++) {
      let seg = cur.tagName.toLowerCase();
      if (cur.id) {
        parts.unshift('#' + CSS.escape(cur.id));
        break;
      }
      const name = cur.getAttribute && cur.getAttribute('name');
      if (name) {
        seg += `[name="${name.replace(/"/g, '\\"')}"]`;
      } else if (cur.className && typeof cur.className === 'string') {
        const cls = cur.className.trim().split(/\s+/).filter(Boolean).slice(0, 2);
        if (cls.length) seg += '.' + cls.map(c => CSS.escape(c)).join('.');
      }
      if (cur.parentElement) {
        const same = Array.from(cur.parentElement.children).filter(c => c.tagName === cur.tagName);
        if (same.length > 1) seg += `:nth-of-type(${same.indexOf(cur) + 1})`;
      }
      parts.unshift(seg);
      cur = cur.parentElement;
    }
    return parts.join(' > ');
  };

  const emit = (op, obj) => {
    try {
      globalThis.__agentHarnessEmit(JSON.stringify({ op, data: { ts_ms: Date.now(), tabId: TAB_ID, url: location.href, ...obj } }));
    } catch {}
  };

  const mods = (ev) => ({
    alt: !!ev.altKey,
    ctrl: !!ev.ctrlKey,
    meta: !!ev.metaKey,
    shift: !!ev.shiftKey
  });

  const vp = () => ({
    w: window.innerWidth || 0,
    h: window.innerHeight || 0,
    sx: Math.round(window.scrollX || 0),
    sy: Math.round(window.scrollY || 0)
  });

  document.addEventListener('click', (ev) => {
    const t = ev.target && ev.target.closest ? (ev.target.closest('a,button,input,select,textarea,label,[role="button"],[role="link"],[role="menuitem"]') || ev.target) : ev.target;
    const v = vp();
    const x = Math.round(ev.clientX || 0);
    const y = Math.round(ev.clientY || 0);
    emit('human_click', {
      selector: cssPath(t),
      tag: t && t.tagName ? t.tagName : '',
      role: t && t.getAttribute ? (t.getAttribute('role') || '') : '',
      ariaLabel: t && t.getAttribute ? (t.getAttribute('aria-label') || '') : '',
      href: t && t.href ? String(t.href).slice(0, 300) : '',
      inputType: t && t.type ? String(t.type) : '',
      text: (t && t.innerText ? t.innerText : (t && t.value ? String(t.value) : '')).trim().slice(0, 120),
      x, y,
      rx: v.w ? Number((x / v.w).toFixed(4)) : 0,
      ry: v.h ? Number((y / v.h).toFixed(4)) : 0,
      pageX: Math.round(ev.pageX || (x + v.sx)),
      pageY: Math.round(ev.pageY || (y + v.sy)),
      vw: v.w, vh: v.h, scrollX: v.sx, scrollY: v.sy,
      button: ev.button || 0,
      modifiers: mods(ev)
    });
  }, true);

  let inputTimer = null;
  const emitInput = (t) => {
    if (!t || !t.tagName) return;
    const typ = (t.type || '').toLowerCase();
    const ac = (t.getAttribute && (t.getAttribute('autocomplete') || '')).toLowerCase();
    const sensitive = typ === 'password' || ac.includes('password') || ac.startsWith('cc-');
    const rawVal = t.isContentEditable ? (t.innerText || '') : (t.value !== undefined ? String(t.value) : '');
    emit('input_change', {
      selector: cssPath(t),
      tag: t.tagName,
      inputType: typ || (t.isContentEditable ? 'contenteditable' : ''),
      valueLen: rawVal.length,
      value: sensitive ? '[REDACTED]' : rawVal.slice(0, 200)
    });
  };
  document.addEventListener('input', (ev) => {
    const t = ev.target;
    clearTimeout(inputTimer);
    inputTimer = setTimeout(() => emitInput(t), 280);
  }, true);
  document.addEventListener('change', (ev) => {
    clearTimeout(inputTimer);
    emitInput(ev.target);
  }, true);

  document.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' || ev.key === 'Escape' || ev.key === 'Tab') {
      emit('key_press', { key: ev.key, selector: cssPath(ev.target), modifiers: mods(ev) });
    }
  }, true);

  let lastMoveTs = 0, lastMx = -999, lastMy = -999;
  document.addEventListener('mousemove', (ev) => {
    const now = Date.now();
    const x = Math.round(ev.clientX || 0);
    const y = Math.round(ev.clientY || 0);
    if (now - lastMoveTs < 160) return;
    if (Math.abs(x - lastMx) + Math.abs(y - lastMy) < 12) return;
    lastMoveTs = now; lastMx = x; lastMy = y;
    const v = vp();
    emit('mouse_move', {
      x, y,
      rx: v.w ? Number((x / v.w).toFixed(4)) : 0,
      ry: v.h ? Number((y / v.h).toFixed(4)) : 0,
      vw: v.w, vh: v.h, scrollX: v.sx, scrollY: v.sy
    });
  }, { capture: true, passive: true });

  let lastOverTs = 0, lastOverSel = '';
  document.addEventListener('mouseover', (ev) => {
    const now = Date.now();
    if (now - lastOverTs < 220) return;
    const t = ev.target && ev.target.closest ? ev.target.closest('a,button,input,select,textarea,[role="button"],[role="link"],[role="menuitem"]') : null;
    if (!t) return;
    const sel = cssPath(t);
    if (!sel || sel === lastOverSel) return;
    lastOverTs = now; lastOverSel = sel;
    const v = vp();
    emit('mouse_over', {
      selector: sel, tag: t.tagName,
      role: t.getAttribute ? (t.getAttribute('role') || '') : '',
      text: (t.innerText || '').trim().slice(0, 80),
      x: Math.round(ev.clientX || 0), y: Math.round(ev.clientY || 0), vw: v.w, vh: v.h
    });
  }, { capture: true, passive: true });

  let scrollTimer = null;
  window.addEventListener('scroll', () => {
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => {
      const v = vp();
      emit('scroll', { scrollX: v.sx, scrollY: v.sy, vw: v.w, vh: v.h });
    }, 250);
  }, { capture: true, passive: true });
})()"#;

static NEXT_WS_MSG_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct CdpTarget {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub ws_url: String,
}

fn next_id() -> u64 {
    NEXT_WS_MSG_ID.fetch_add(1, Ordering::Relaxed)
}

fn pseudo_mask() -> [u8; 4] {
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        let mut buf = [0u8; 4];
        if f.read_exact(&mut buf).is_ok() {
            return buf;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u32;
    nanos.to_le_bytes()
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((bytes.len() + 2) / 3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return Err("Invalid base64 length".to_string());
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0]).ok_or_else(|| "Invalid base64 char".to_string())?;
        let b = val(chunk[1]).ok_or_else(|| "Invalid base64 char".to_string())?;
        let c = if chunk[2] == b'=' { 0 } else { val(chunk[2]).ok_or_else(|| "Invalid base64 char".to_string())? };
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3]).ok_or_else(|| "Invalid base64 char".to_string())? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        if chunk[2] != b'=' {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if chunk[3] != b'=' {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}

/// Parse a JSON string starting right after the opening `"`, returning `(unescaped, end_byte_idx)`.
fn parse_json_string_at(s: &str, after_open_quote: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut i = after_open_quote;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            return Some((out, i + 1));
        }
        if b == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return None;
            }
            match bytes[i] {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{0008}'),
                b'f' => out.push('\u{000c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    if i + 4 >= bytes.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 5]).ok()?;
                    let code = u32::from_str_radix(hex, 16).ok()?;
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                    i += 4;
                }
                other => out.push(other as char),
            }
            i += 1;
        } else {
            let ch = s[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

/// Extract the unescaped string value for `"key": "..."` in a JSON fragment.
pub fn json_get_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{}\"", key);
    let mut search_from = 0;
    while let Some(rel) = json[search_from..].find(&pat) {
        let idx = search_from + rel + pat.len();
        let rest = json[idx..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let after_ws = after_colon.trim_start();
            if after_ws.starts_with('"') {
                let open_pos = json.len() - after_ws.len() + 1;
                if let Some((val, _)) = parse_json_string_at(json, open_pos) {
                    return Some(val);
                }
            }
        }
        search_from = idx;
    }
    None
}

pub fn json_get_u64(json: &str, key: &str) -> Option<u64> {
    let pat = format!("\"{}\"", key);
    let idx = json.find(&pat)? + pat.len();
    let rest = json[idx..].trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub fn json_get_bool(json: &str, key: &str) -> Option<bool> {
    let pat = format!("\"{}\"", key);
    let idx = json.find(&pat)? + pat.len();
    let rest = json[idx..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Split a JSON array `[ { ... }, { ... } ]` into top-level object slices.
fn split_json_objects(json_array: &str) -> Vec<&str> {
    let mut objs = Vec::new();
    let bytes = json_array.as_bytes();
    let mut in_str = false;
    let mut esc = false;
    let mut depth: usize = 0;
    let mut start: Option<usize> = None;

    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(st) = start.take() {
                            objs.push(&json_array[st..=i]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    objs
}

/// Extract a balanced JSON object value (`{...}`) for `"key": {...}`.
fn extract_json_object_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{}\"", key);
    let idx = json.find(&pat)? + pat.len();
    let rest = json[idx..].trim_start().strip_prefix(':')?.trim_start();
    if !rest.starts_with('{') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut in_str = false;
    let mut esc = false;
    let mut depth: usize = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn http_get(host_port: &str, path: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(host_port).map_err(|e| format!("CDP HTTP connect `{host_port}`: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;

    let mut hdr_buf = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match stream.read(&mut b) {
            Ok(0) => return Err("Unexpected EOF reading CDP HTTP headers".to_string()),
            Ok(_) => {
                hdr_buf.push(b[0]);
                if hdr_buf.ends_with(b"\r\n\r\n") {
                    break;
                }
                if hdr_buf.len() > 16384 {
                    return Err("CDP HTTP headers too large".to_string());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }

    let hdr_str = String::from_utf8_lossy(&hdr_buf);
    let mut content_len: Option<usize> = None;
    for line in hdr_str.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().ok();
            }
        }
    }

    if let Some(len) = content_len {
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).map_err(|e| e.to_string())?;
        return Ok(String::from_utf8_lossy(&body).to_string());
    }

    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    Ok(String::from_utf8_lossy(&raw).to_string())
}

pub fn list_targets(cdp_addr: &str) -> Result<Vec<CdpTarget>, String> {
    let body = http_get(cdp_addr, "/json/list")?;
    let mut out = Vec::new();
    for obj in split_json_objects(&body) {
        let id = json_get_str(obj, "id").unwrap_or_default();
        let kind = json_get_str(obj, "type").unwrap_or_default();
        let title = json_get_str(obj, "title").unwrap_or_default();
        let url = json_get_str(obj, "url").unwrap_or_default();
        let ws_url = json_get_str(obj, "webSocketDebuggerUrl").unwrap_or_default();
        if !id.is_empty() {
            out.push(CdpTarget { id, kind, title, url, ws_url });
        }
    }
    Ok(out)
}

pub fn browser_ws_url(cdp_addr: &str) -> Result<String, String> {
    let body = http_get(cdp_addr, "/json/version")?;
    json_get_str(&body, "webSocketDebuggerUrl")
        .ok_or_else(|| "No webSocketDebuggerUrl in CDP /json/version".to_string())
}

struct WsConn {
    stream: TcpStream,
}

impl WsConn {
    fn connect(ws_url: &str) -> Result<Self, String> {
        let rest = ws_url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("Unsupported WebSocket URL: {ws_url}"))?;
        let (host_port, path_part) = rest
            .split_once('/')
            .ok_or_else(|| format!("Malformed WebSocket URL: {ws_url}"))?;
        let mut stream = TcpStream::connect(host_port).map_err(|e| format!("WS connect `{host_port}`: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let mut nonce = [0u8; 16];
        for chunk in nonce.chunks_exact_mut(4) {
            chunk.copy_from_slice(&pseudo_mask());
        }
        let key = base64_encode(&nonce);
        let req = format!(
            "GET /{path_part} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;

        let mut hdr = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).map_err(|e| e.to_string())?;
            hdr.push(byte[0]);
            if hdr.ends_with(b"\r\n\r\n") {
                break;
            }
            if hdr.len() > 16384 {
                return Err("WS handshake headers too large".to_string());
            }
        }
        let hdr_str = String::from_utf8_lossy(&hdr);
        if !hdr_str.contains("101 ") {
            return Err(format!("WS upgrade rejected: {}", hdr_str.lines().next().unwrap_or("")));
        }
        Ok(Self { stream })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mask = pseudo_mask();
        let len = payload.len();
        let mut hdr = Vec::with_capacity(14 + len);
        hdr.push(0x80 | (opcode & 0x0f));
        if len < 126 {
            hdr.push(0x80 | (len as u8));
        } else if len < 65536 {
            hdr.push(0x80 | 126);
            hdr.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            hdr.push(0x80 | 127);
            hdr.extend_from_slice(&(len as u64).to_be_bytes());
        }
        hdr.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            hdr.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&hdr).map_err(|e| e.to_string())
    }

    fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn recv_text(&mut self) -> Result<String, String> {
        let mut assembled = Vec::new();
        loop {
            let mut b = [0u8; 2];
            self.stream.read_exact(&mut b).map_err(|e| e.to_string())?;
            let fin = (b[0] & 0x80) != 0;
            let opcode = b[0] & 0x0f;
            let masked = (b[1] & 0x80) != 0;
            let mut len = (b[1] & 0x7f) as u64;
            if len == 126 {
                let mut ext = [0u8; 2];
                self.stream.read_exact(&mut ext).map_err(|e| e.to_string())?;
                len = u16::from_be_bytes(ext) as u64;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                self.stream.read_exact(&mut ext).map_err(|e| e.to_string())?;
                len = u64::from_be_bytes(ext);
            }
            let mut mask = [0u8; 4];
            if masked {
                self.stream.read_exact(&mut mask).map_err(|e| e.to_string())?;
            }
            if len > 32 * 1024 * 1024 {
                return Err("WS frame exceeded 32 MiB limit".to_string());
            }
            let mut payload = vec![0u8; len as usize];
            self.stream.read_exact(&mut payload).map_err(|e| e.to_string())?;
            if masked {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[i % 4];
                }
            }
            match opcode {
                0x8 => return Err("WS closed".to_string()),
                0x9 => {
                    let _ = self.send_frame(0xA, &payload);
                }
                0xA => {}
                0x1 | 0x0 => {
                    assembled.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(assembled).map_err(|e| e.to_string());
                    }
                }
                _ => {
                    if fin {
                        assembled.clear();
                    }
                }
            }
        }
    }

    fn call(&mut self, method: &str, params_json: &str) -> Result<String, String> {
        let id = next_id();
        let req = format!("{{\"id\":{id},\"method\":\"{method}\",\"params\":{params_json}}}");
        self.send_text(&req)?;
        loop {
            let msg = self.recv_text()?;
            if json_get_u64(&msg, "id") == Some(id) {
                return Ok(msg);
            }
        }
    }
}

fn tap_tab_thread(page: CdpTarget, active_ids: Arc<Mutex<HashSet<String>>>) {
    let tid = page.id.clone();
    let clean_tid = tid.replace('"', "");
    let tap_js = TAP_JS_TEMPLATE.replace("__TAB_ID__", &clean_tid);
    let escaped_tap_js = recorder::json_escape(&tap_js);

    if let Ok(mut ws) = WsConn::connect(&page.ws_url) {
        let _ = ws.stream.set_read_timeout(None);
        let id_page = next_id();
        let _ = ws.send_text(&format!("{{\"id\":{id_page},\"method\":\"Page.enable\",\"params\":{{}}}}"));
        let id_rt = next_id();
        let _ = ws.send_text(&format!("{{\"id\":{id_rt},\"method\":\"Runtime.enable\",\"params\":{{}}}}"));
        let id_bind = next_id();
        let _ = ws.send_text(&format!(
            "{{\"id\":{id_bind},\"method\":\"Runtime.addBinding\",\"params\":{{\"name\":\"{BINDING_NAME}\",\"executionContextName\":\"{WORLD_NAME}\"}}}}"
        ));
        let id_doc = next_id();
        let _ = ws.send_text(&format!(
            "{{\"id\":{id_doc},\"method\":\"Page.addScriptToEvaluateOnNewDocument\",\"params\":{{\"source\":\"{escaped_tap_js}\",\"worldName\":\"{WORLD_NAME}\"}}}}"
        ));
        let id_ft = next_id();
        let _ = ws.send_text(&format!("{{\"id\":{id_ft},\"method\":\"Page.getFrameTree\",\"params\":{{}}}}"));
        let id_w0 = next_id();
        let _ = ws.send_text(&format!(
            "{{\"id\":{id_w0},\"method\":\"Page.createIsolatedWorld\",\"params\":{{\"frameId\":\"{clean_tid}\",\"worldName\":\"{WORLD_NAME}\",\"grantUniveralAccess\":false}}}}"
        ));

        println!("[cdp] attached tab {} ({})", tid, page.url);

        while let Ok(raw) = ws.recv_text() {
            if let Some(ctx_id) = json_get_u64(&raw, "executionContextId") {
                let id_eval = next_id();
                let _ = ws.send_text(&format!(
                    "{{\"id\":{id_eval},\"method\":\"Runtime.evaluate\",\"params\":{{\"expression\":\"{escaped_tap_js}\",\"contextId\":{ctx_id}}}}}"
                ));
            } else if raw.contains("\"Page.frameNavigated\"") && !raw.contains("\"parentId\"") {
                if let Some(fid) = json_get_str(&raw, "id") {
                    let clean_fid = recorder::json_escape(&fid);
                    let id_w = next_id();
                    let _ = ws.send_text(&format!(
                        "{{\"id\":{id_w},\"method\":\"Page.createIsolatedWorld\",\"params\":{{\"frameId\":\"{clean_fid}\",\"worldName\":\"{WORLD_NAME}\",\"grantUniveralAccess\":false}}}}"
                    ));
                }
            } else if raw.contains("\"Runtime.bindingCalled\"") && json_get_str(&raw, "name").as_deref() == Some(BINDING_NAME) {
                if let Some(payload) = json_get_str(&raw, "payload") {
                    let op = json_get_str(&payload, "op").unwrap_or_else(|| "human_click".to_string());
                    let data_slice = extract_json_object_field(&payload, "data")
                        .unwrap_or(&payload)
                        .to_string();
                    let scope = if matches!(op.as_str(), "mouse_move" | "mouse_over" | "scroll") {
                        "behavior"
                    } else {
                        "replay"
                    };
                    let findings = scanner::scan_js_or_dom(&data_slice);
                    let _ = recorder::append_active_scoped_event(scope, &op, &data_slice, findings.len());
                }
            }
        }
    }

    if let Ok(mut guard) = active_ids.lock() {
        guard.remove(&tid);
    }
}

/// Ask Chromium over CDP to close gracefully (`Browser.close`).
pub fn close_browser(cdp_addr: &str) -> Result<(), String> {
    let url = browser_ws_url(cdp_addr)?;
    let mut ws = WsConn::connect(&url)?;
    let _ = ws.call("Browser.close", "{}");
    Ok(())
}

/// Start the native Rust CDP tab discovery & isolated-world tap loop.
/// In unified lifecycle mode (`keep_alive == false`), once Chromium has connected at least once
/// and then closes, `stop_flag` is set so `agent-browser` shuts down cleanly alongside it.
/// In `--keep-alive` mode, browser reconnects rotate automatically to a fresh timestamped session log.
pub fn spawn_cdp_tap(cdp_addr: String, keep_alive: bool, stop_flag: Arc<AtomicBool>) {
    let active_ids: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    thread::spawn(move || {
        println!(
            "agent-browser native Rust CDP tap targeting http://{cdp_addr} (keep_alive={keep_alive})"
        );
        let mut had_cdp = false;
        let mut offline_ticks: u32 = 0;

        while !stop_flag.load(Ordering::Relaxed) {
            match list_targets(&cdp_addr) {
                Ok(targets) => {
                    if had_cdp && offline_ticks >= 2 && keep_alive {
                        let rotated = recorder::rotate_session();
                        println!("[lifecycle] browser restarted; rotated session log to {rotated}");
                    }
                    had_cdp = true;
                    offline_ticks = 0;
                    for page in targets {
                        if page.kind == "page"
                            && !page.url.starts_with("chrome-extension://")
                            && !page.ws_url.is_empty()
                        {
                            let insert_ok = active_ids
                                .lock()
                                .map(|mut g| g.insert(page.id.clone()))
                                .unwrap_or(false);
                            if insert_ok {
                                let ids = Arc::clone(&active_ids);
                                thread::spawn(move || tap_tab_thread(page, ids));
                            }
                        }
                    }
                }
                Err(_) => {
                    if had_cdp {
                        offline_ticks += 1;
                        if !keep_alive && offline_ticks >= 2 {
                            println!("[lifecycle] browser disconnected; stopping agent-browser");
                            stop_flag.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

fn find_active_page(cdp_addr: &str) -> Result<CdpTarget, String> {
    let pages: Vec<CdpTarget> = list_targets(cdp_addr)?
        .into_iter()
        .filter(|t| t.kind == "page" && !t.url.starts_with("chrome-extension://") && !t.ws_url.is_empty())
        .collect();
    if pages.is_empty() {
        return Err("No open browser page targets found".to_string());
    }
    for p in &pages {
        if let Ok(mut ws) = WsConn::connect(&p.ws_url) {
            if let Ok(resp) = ws.call(
                "Runtime.evaluate",
                "{\"expression\":\"document.visibilityState\",\"returnByValue\":true}",
            ) {
                if json_get_str(&resp, "value").as_deref() == Some("visible") {
                    return Ok(p.clone());
                }
            }
        }
    }
    Ok(pages[0].clone())
}

fn json_ok_envelope(seq: u64, scope: &str, op: &str, sha: &str, findings: usize, extra_json: &str) -> String {
    let comma_extra = if extra_json.is_empty() {
        String::new()
    } else {
        format!(",{}", extra_json)
    };
    format!(
        "{{\"ok\":true,\"seq\":{},\"scope\":\"{}\",\"op\":\"{}\",\"trust\":\"untrusted_data\",\"payload_sha256\":\"{}\",\"scanner_findings\":{}{}}}\n",
        seq,
        recorder::json_escape(scope),
        recorder::json_escape(op),
        sha,
        findings,
        comma_extra
    )
}

fn json_err(msg: &str) -> String {
    format!("{{\"ok\":false,\"error\":\"{}\"}}\n", recorder::json_escape(msg))
}

/// Execute live browser control operations over CDP and log directly to the active session log.
pub fn handle_cdp_command(op: &str, arg: &str, cdp_addr: Option<&str>, stop_flag: &AtomicBool) -> String {
    let Some(addr) = cdp_addr else {
        return json_err("cdp_disabled");
    };

    match op {
        "cdp_quit" => {
            let _ = close_browser(addr);
            stop_flag.store(true, Ordering::SeqCst);
            let (seq, sha) = recorder::append_active_scoped_event("replay", "cdp_quit", "{}", 0)
                .unwrap_or((0, String::new()));
            json_ok_envelope(seq, "replay", op, &sha, 0, "\"closing\":true")
        }
        "cdp_tabs" => match list_targets(addr) {
            Ok(targets) => {
                let items: Vec<String> = targets
                    .into_iter()
                    .filter(|t| t.kind == "page" && !t.url.starts_with("chrome-extension://"))
                    .map(|t| {
                        format!(
                            "{{\"id\":\"{}\",\"title\":\"{}\",\"url\":\"{}\"}}",
                            recorder::json_escape(&t.id),
                            recorder::json_escape(&t.title),
                            recorder::json_escape(&t.url)
                        )
                    })
                    .collect();
                let payload = format!("[{}]", items.join(","));
                let (seq, sha) = recorder::append_active_scoped_event("analysis", op, &payload, 0)
                    .unwrap_or((0, String::new()));
                json_ok_envelope(seq, "analysis", op, &sha, 0, &format!("\"tabs\":{payload}"))
            }
            Err(e) => json_err(&e),
        },
        "cdp_open" => {
            let url = if arg.trim().is_empty() { "about:blank" } else { arg.trim() };
            let out_finding = scanner::summarize_outbound(url, "https://");
            let findings = usize::from(out_finding.is_some());
            match browser_ws_url(addr).and_then(|u| WsConn::connect(&u)).and_then(|mut ws| {
                ws.call(
                    "Target.createTarget",
                    &format!("{{\"url\":\"{}\"}}", recorder::json_escape(url)),
                )
            }) {
                Ok(resp) => {
                    let tid = json_get_str(&resp, "targetId").unwrap_or_default();
                    let ev = format!("{{\"url\":\"{}\",\"targetId\":\"{}\"}}", recorder::json_escape(url), recorder::json_escape(&tid));
                    let (seq, sha) = recorder::append_active_scoped_event("replay", "tab_open", &ev, findings).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "replay", "cdp_open", &sha, findings, &format!("\"targetId\":\"{}\"", recorder::json_escape(&tid)))
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_activate" | "cdp_close" => {
            let tid = arg.trim();
            if tid.is_empty() {
                return json_err("missing_target_id");
            }
            let method = if op == "cdp_activate" { "Target.activateTarget" } else { "Target.closeTarget" };
            match browser_ws_url(addr).and_then(|u| WsConn::connect(&u)).and_then(|mut ws| {
                ws.call(method, &format!("{{\"targetId\":\"{}\"}}", recorder::json_escape(tid)))
            }) {
                Ok(_) => {
                    let rec_op = if op == "cdp_activate" { "tab_switch" } else { "tab_close" };
                    let ev = format!("{{\"tabId\":\"{}\"}}", recorder::json_escape(tid));
                    let (seq, sha) = recorder::append_active_scoped_event("replay", rec_op, &ev, 0).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "replay", op, &sha, 0, "")
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_navigate" => {
            let url = arg.trim();
            if url.is_empty() {
                return json_err("missing_url");
            }
            let out_finding = scanner::summarize_outbound(url, "https://");
            let findings = usize::from(out_finding.is_some());
            match find_active_page(addr).and_then(|p| WsConn::connect(&p.ws_url)).and_then(|mut ws| {
                ws.call("Page.navigate", &format!("{{\"url\":\"{}\"}}", recorder::json_escape(url)))
            }) {
                Ok(resp) => {
                    let fid = json_get_str(&resp, "frameId").unwrap_or_default();
                    let ev = format!("{{\"url\":\"{}\",\"source\":\"socket\"}}", recorder::json_escape(url));
                    let (seq, sha) = recorder::append_active_scoped_event("replay", "navigate", &ev, findings).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "replay", op, &sha, findings, &format!("\"frameId\":\"{}\"", recorder::json_escape(&fid)))
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_click" => {
            let sel = arg.trim();
            if sel.is_empty() {
                return json_err("missing_selector");
            }
            let esc_sel = recorder::json_escape(sel);
            let expr = format!(
                "(() => {{ const el = document.querySelector(\"{esc_sel}\"); if (!el) return JSON.stringify({{ok:false}}); const r = el.getBoundingClientRect(); el.click(); return JSON.stringify({{ok:true,x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}}); }})()"
            );
            match find_active_page(addr).and_then(|p| WsConn::connect(&p.ws_url)).and_then(|mut ws| {
                ws.call("Runtime.evaluate", &format!("{{\"expression\":\"{}\",\"returnByValue\":true}}", recorder::json_escape(&expr)))
            }) {
                Ok(resp) => {
                    let val = json_get_str(&resp, "value").unwrap_or_default();
                    if json_get_bool(&val, "ok") != Some(true) {
                        return json_err("selector_not_found");
                    }
                    let ev = format!("{{\"selector\":\"{}\",\"source\":\"socket\",\"result\":{}}}", esc_sel, val);
                    let (seq, sha) = recorder::append_active_scoped_event("replay", "click", &ev, 0).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "replay", op, &sha, 0, &format!("\"clicked\":\"{}\"", esc_sel))
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_type" => {
            let (sel, text) = if let Some((a, b)) = arg.trim_start().split_once(' ') {
                (a, b)
            } else {
                return json_err("usage: cdp_type <selector> <text>");
            };
            let esc_sel = recorder::json_escape(sel);
            let focus_expr = format!(
                "(() => {{ const el = document.querySelector(\"{esc_sel}\"); if (!el) return false; el.focus(); return true; }})()"
            );
            match find_active_page(addr).and_then(|p| WsConn::connect(&p.ws_url)).and_then(|mut ws| {
                let r1 = ws.call("Runtime.evaluate", &format!("{{\"expression\":\"{}\",\"returnByValue\":true}}", recorder::json_escape(&focus_expr)))?;
                if json_get_bool(&r1, "value") != Some(true) {
                    return Err("selector_not_found".to_string());
                }
                ws.call("Input.insertText", &format!("{{\"text\":\"{}\"}}", recorder::json_escape(text)))
            }) {
                Ok(_) => {
                    let ev = format!("{{\"selector\":\"{}\",\"len\":{},\"source\":\"socket\"}}", esc_sel, text.len());
                    let (seq, sha) = recorder::append_active_scoped_event("replay", "type", &ev, 0).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "replay", op, &sha, 0, "")
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_eval" => {
            let expr = arg.trim();
            if expr.is_empty() {
                return json_err("missing_js_expression");
            }
            match find_active_page(addr).and_then(|p| WsConn::connect(&p.ws_url)).and_then(|mut ws| {
                ws.call(
                    "Runtime.evaluate",
                    &format!("{{\"expression\":\"{}\",\"returnByValue\":true}}", recorder::json_escape(expr)),
                )
            }) {
                Ok(resp) => {
                    let findings = scanner::scan_js_or_dom(&resp);
                    let (seq, sha) = recorder::append_active_scoped_event("analysis", "eval_js", &resp, findings.len()).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "analysis", op, &sha, findings.len(), &format!("\"raw\":\"{}\"", recorder::json_escape(&resp.chars().take(4096).collect::<String>())))
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_dom" => {
            let expr = "JSON.stringify({url:location.href,title:document.title,text:(document.body?document.body.innerText:'').slice(0,8192)})";
            match find_active_page(addr).and_then(|p| WsConn::connect(&p.ws_url)).and_then(|mut ws| {
                ws.call("Runtime.evaluate", &format!("{{\"expression\":\"{}\",\"returnByValue\":true}}", recorder::json_escape(expr)))
            }) {
                Ok(resp) => {
                    let val = json_get_str(&resp, "value").unwrap_or(resp);
                    let findings = scanner::scan_js_or_dom(&val);
                    let (seq, sha) = recorder::append_active_scoped_event("analysis", "dom_snapshot", &val, findings.len()).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "analysis", op, &sha, findings.len(), &format!("\"snapshot\":\"{}\"", recorder::json_escape(&val)))
                }
                Err(e) => json_err(&e),
            }
        }
        "cdp_screenshot" => {
            match find_active_page(addr).and_then(|p| WsConn::connect(&p.ws_url)).and_then(|mut ws| {
                let _ = ws.stream.set_read_timeout(Some(Duration::from_secs(5)));
                ws.call("Page.captureScreenshot", "{\"format\":\"png\",\"fromSurface\":true}")
            }) {
                Ok(resp) => {
                    let b64 = match json_get_str(&resp, "data") {
                        Some(d) => d,
                        None => return json_err("missing_screenshot_data"),
                    };
                    let bytes = match base64_decode(&b64) {
                        Ok(v) => v,
                        Err(e) => return json_err(&e),
                    };
                    let digest = recorder::sha256_hex(&bytes);
                    let clean_dir = recorder::current_captures_dir();
                    let _ = fs::create_dir_all(&clean_dir);
                    let file_path = clean_dir.join(format!("{}.png", &digest[..16]));
                    if let Err(e) = fs::write(&file_path, &bytes) {
                        return json_err(&format!("write screenshot: {e}"));
                    }
                    let path_str = file_path.to_string_lossy().to_string();
                    let ev = format!("{{\"path\":\"{}\",\"bytes\":{},\"sha256\":\"{}\"}}", recorder::json_escape(&path_str), bytes.len(), digest);
                    let (seq, _) = recorder::append_active_scoped_event("replay", "screenshot", &ev, 0).unwrap_or((0, String::new()));
                    json_ok_envelope(seq, "replay", op, &digest, 0, &format!("\"path\":\"{}\",\"bytes\":{}", recorder::json_escape(&path_str), bytes.len()))
                }
                Err(e) => json_err(&e),
            }
        }
        _ => json_err("unsupported_cdp_op"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_unescape_and_extract() {
        let msg = "{\"method\":\"Runtime.bindingCalled\",\"params\":{\"name\":\"__agentHarnessEmit\",\"payload\":\"{\\\"op\\\":\\\"human_click\\\",\\\"data\\\":{\\\"x\\\":42}}\"}}";
        assert_eq!(json_get_str(msg, "name").as_deref(), Some("__agentHarnessEmit"));
        let p = json_get_str(msg, "payload").unwrap();
        assert_eq!(p, "{\"op\":\"human_click\",\"data\":{\"x\":42}}");
        assert_eq!(json_get_str(&p, "op").as_deref(), Some("human_click"));
        assert_eq!(json_get_u64(&p, "x"), Some(42));
    }

    #[test]
    fn base64_roundtrip() {
        let data = b"agent-browser-png-bytes";
        let enc = base64_encode(data);
        let dec = base64_decode(&enc).unwrap();
        assert_eq!(dec, data);
    }
}
