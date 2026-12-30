//! agent-browser - Pure-Rust visible browser harness control plane, unified lifecycle manager,
//! native CDP tapper, and session-timestamped scoped flight recorder.

mod cdp;
mod recorder;
mod scanner;

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{self, Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const SUPPORTED_OPS: &[&str] = &[
    "navigate",
    "tab_open",
    "tab_switch",
    "tab_close",
    "screenshot",
    "click",
    "human_click",
    "type",
    "input_change",
    "key_press",
    "mouse_move",
    "mouse_over",
    "scroll",
    "eval_js",
    "dom_snapshot",
    "console_tap",
    "network_meta",
];

static GLOBAL_STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_sig: i32) {
    GLOBAL_STOP.store(true, Ordering::SeqCst);
}

#[link(name = "c")]
extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

fn install_signal_handlers(stop_flag: Arc<AtomicBool>) {
    unsafe {
        signal(2, on_signal);  // SIGINT
        signal(15, on_signal); // SIGTERM
    }
    thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            if GLOBAL_STOP.load(Ordering::Relaxed) {
                stop_flag.store(true, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
}

fn default_scope_for_op(op: &str) -> &'static str {
    match op {
        "navigate" | "tab_open" | "tab_switch" | "tab_close" | "click" | "human_click"
        | "type" | "input_change" | "key_press" | "screenshot" => "replay",
        "mouse_move" | "mouse_over" | "scroll" => "behavior",
        "eval_js" | "dom_snapshot" | "console_tap" | "network_meta" => "analysis",
        _ => "general",
    }
}

fn validate_bind_addr(addr: &str, allow_non_loopback: bool) -> Result<(), String> {
    if !addr.contains(':') {
        return Err(format!("Address must include port (`host:port`), got: {addr}"));
    }
    if allow_non_loopback {
        return Ok(());
    }
    if addr.starts_with("0.0.0.0:") || addr.starts_with("[::]:") || addr.starts_with(":::") {
        return Err(format!(
            "Refusing non-loopback bind `{addr}` without --allow-non-loopback / AGENT_ALLOW_NON_LOOPBACK=1"
        ));
    }
    if !addr.starts_with("127.0.0.1:") && !addr.starts_with("[::1]:") {
        return Err(format!(
            "Loopback `127.0.0.1` or `[::1]` required by default (pass --allow-non-loopback to override), got: {addr}"
        ));
    }
    Ok(())
}

/// Parse `[@scope] <op> [payload]`.
fn parse_line(trimmed: &str) -> (Option<&str>, &str, &str) {
    if let Some(after_at) = trimmed.strip_prefix('@') {
        let mut p1 = after_at.splitn(2, ' ');
        let scope = p1.next().unwrap_or("").trim();
        let rest = p1.next().unwrap_or("").trim_start();
        let mut p2 = rest.splitn(2, ' ');
        let op = p2.next().unwrap_or("");
        let arg = p2.next().unwrap_or("");
        (if scope.is_empty() { None } else { Some(scope) }, op, arg)
    } else {
        let mut parts = trimmed.splitn(2, ' ');
        let op = parts.next().unwrap_or("");
        let arg = parts.next().unwrap_or("");
        (None, op, arg)
    }
}

fn handle_request_line(
    line: &str,
    explicit_log_path: Option<&str>,
    cdp_addr: Option<&str>,
    stop_flag: &AtomicBool,
) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return "{\"ok\":false,\"error\":\"empty_command\"}\n".to_string();
    }
    let (explicit_scope, op, arg) = parse_line(trimmed);

    if op == "shutdown" {
        if let Some(addr) = cdp_addr {
            let _ = cdp::close_browser(addr);
        }
        stop_flag.store(true, Ordering::SeqCst);
        let (seq, sha) = match explicit_log_path {
            Some(p) => recorder::append_scoped_event_to_path(p, "replay", "shutdown", "{}", 0),
            None => recorder::append_active_scoped_event("replay", "shutdown", "{}", 0),
        }
        .unwrap_or((0, String::new()));
        return format!(
            "{{\"ok\":true,\"seq\":{},\"scope\":\"replay\",\"op\":\"shutdown\",\"trust\":\"untrusted_data\",\"payload_sha256\":\"{}\",\"closing\":true}}\n",
            seq, sha
        );
    }

    if op.starts_with("cdp_") {
        return cdp::handle_cdp_command(op, arg, cdp_addr, stop_flag);
    }

    if !SUPPORTED_OPS.contains(&op) {
        return format!(
            "{{\"ok\":false,\"error\":\"unsupported_op\",\"op\":\"{}\"}}\n",
            recorder::json_escape(op)
        );
    }

    let scope = explicit_scope.unwrap_or_else(|| default_scope_for_op(op));
    let mut findings = scanner::scan_js_or_dom(arg);
    if op == "navigate" {
        if let Some(f) = scanner::summarize_outbound(arg, "https://") {
            findings.push(f);
        }
    }
    let (seq, sha) = match explicit_log_path {
        Some(p) => recorder::append_scoped_event_to_path(p, scope, op, arg, findings.len()),
        None => recorder::append_active_scoped_event(scope, op, arg, findings.len()),
    }
    .unwrap_or((0, String::new()));

    format!(
        "{{\"ok\":true,\"seq\":{},\"session\":\"{}\",\"scope\":\"{}\",\"op\":\"{}\",\"trust\":\"untrusted_data\",\"payload_sha256\":\"{}\",\"scanner_findings\":{},\"dialog_policy\":\"auto-dismiss-and-log\",\"popup_policy\":\"block-and-emit-event\"}}\n",
        seq,
        recorder::json_escape(&recorder::current_session_id()),
        recorder::json_escape(&recorder::sanitize_scope(scope)),
        recorder::json_escape(op),
        sha,
        findings.len()
    )
}

fn parse_query_params(path: &str) -> (u64, String) {
    let mut after_seq: u64 = 0;
    let mut scope = "all".to_string();
    if let Some((_, qs)) = path.split_once('?') {
        for kv in qs.split('&') {
            if let Some((k, v)) = kv.split_once('=') {
                if k == "after_seq" {
                    after_seq = v.parse().unwrap_or(0);
                } else if k == "scope" && !v.is_empty() {
                    scope = recorder::sanitize_scope(v);
                }
            }
        }
    }
    (after_seq, scope)
}

fn spawn_http_log_feed(
    explicit_log_path: Option<String>,
    addr: String,
    allow_non_loopback: bool,
    cdp_addr: Option<String>,
    stop_flag: Arc<AtomicBool>,
) {
    if let Err(e) = validate_bind_addr(&addr, allow_non_loopback) {
        eprintln!("agent-browser HTTP feed disabled: {e}");
        return;
    }
    let required_token = env::var("AGENT_RECORD_TOKEN").ok().filter(|s| !s.is_empty());

    thread::spawn(move || {
        let listener = match TcpListener::bind(&addr) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("agent-browser HTTP feed bind error on {addr}: {e}");
                return;
            }
        };
        let _ = listener.set_nonblocking(true);
        println!("agent-browser HTTP feed listening on http://{addr} (tailing enabled)");

        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let _ = s.set_nonblocking(false);
                    let mut r = BufReader::new(match s.try_clone() {
                        Ok(c) => c,
                        Err(_) => continue,
                    });
                    let mut req_line = String::new();
                    if r.read_line(&mut req_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let req_path = req_line.split_whitespace().nth(1).unwrap_or("/events");
                    let mut content_len: usize = 0;
                    let mut got_token = String::new();
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                            break;
                        }
                        let lower = h.to_ascii_lowercase();
                        if let Some(rest) = lower.strip_prefix("content-length:") {
                            content_len = rest.trim().parse().unwrap_or(0);
                        } else if let Some((_, val)) = h.split_once(':') {
                            if lower.starts_with("x-harness-token:") {
                                got_token = val.trim().to_string();
                            }
                        }
                    }

                    if let Some(ref expected) = required_token {
                        if got_token != *expected {
                            let body = "{\"ok\":false,\"error\":\"unauthorized\"}\n";
                            let resp = format!(
                                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = s.write_all(resp.as_bytes());
                            continue;
                        }
                    }

                    let sid = recorder::current_session_id();
                    if req_line.starts_with("POST /record ") && content_len > 0 && content_len <= 131072 {
                        let mut body_buf = vec![0u8; content_len];
                        if r.read_exact(&mut body_buf).is_ok() {
                            let line = String::from_utf8_lossy(&body_buf);
                            let reply = handle_request_line(
                                &line,
                                explicit_log_path.as_deref(),
                                cdp_addr.as_deref(),
                                &stop_flag,
                            );
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Session-Id: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sid,
                                reply.len(),
                                reply
                            );
                            let _ = s.write_all(resp.as_bytes());
                            continue;
                        }
                    }

                    let (after_seq, scope) = parse_query_params(req_path);
                    let body = recorder::read_events_since(
                        explicit_log_path.as_deref(),
                        &scope,
                        after_seq,
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nX-Session-Id: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sid,
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    });
}

fn handle_stream<S: Read + Write + Send + 'static>(
    mut s: S,
    explicit_log_path: Option<String>,
    cdp_addr: Option<String>,
    stop_flag: Arc<AtomicBool>,
) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    while !stop_flag.load(Ordering::Relaxed) {
        match s.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line = String::from_utf8_lossy(&buf[..pos]).to_string();
                    buf.drain(..=pos);
                    let resp = handle_request_line(
                        &line,
                        explicit_log_path.as_deref(),
                        cdp_addr.as_deref(),
                        &stop_flag,
                    );
                    if s.write_all(resp.as_bytes()).is_err() || s.flush().is_err() {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !buf.is_empty() {
        let line = String::from_utf8_lossy(&buf).to_string();
        if !line.trim().is_empty() {
            let resp = handle_request_line(
                &line,
                explicit_log_path.as_deref(),
                cdp_addr.as_deref(),
                &stop_flag,
            );
            let _ = s.write_all(resp.as_bytes());
        }
    }
}

fn spawn_browser_launcher(
    launch_url: Option<String>,
    profile_dir: Option<String>,
    cdp_addr: Option<String>,
    keep_alive: bool,
    stop_flag: Arc<AtomicBool>,
) -> Option<Arc<Mutex<Option<Child>>>> {
    let url = launch_url?;
    let launcher = env::var("AGENT_LAUNCH_SCRIPT").unwrap_or_else(|_| "./host/launch.sh".to_string());
    let mut cmd = Command::new(&launcher);
    cmd.arg(&url);
    if let Some(ref p) = profile_dir {
        cmd.env("AGENT_PROFILE_DIR", p);
    }
    if let Some(ref ca) = cdp_addr {
        if let Some((h, port)) = ca.rsplit_once(':') {
            cmd.env("AGENT_CDP_ADDR", h);
            cmd.env("AGENT_CDP_PORT", port);
        }
    }

    match cmd.spawn() {
        Ok(child) => {
            println!(
                "[lifecycle] launched browser child pid={} ({launcher} {url})",
                child.id()
            );
            let holder = Arc::new(Mutex::new(Some(child)));
            let watch_holder = Arc::clone(&holder);
            let watch_stop = Arc::clone(&stop_flag);
            thread::spawn(move || {
                while !watch_stop.load(Ordering::Relaxed) {
                    let exited = if let Ok(mut g) = watch_holder.lock() {
                        if let Some(ref mut ch) = *g {
                            matches!(ch.try_wait(), Ok(Some(_)))
                        } else {
                            true
                        }
                    } else {
                        false
                    };
                    if exited {
                        if let Ok(mut g) = watch_holder.lock() {
                            *g = None;
                        }
                        if !keep_alive {
                            println!("[lifecycle] browser child exited; stopping agent-browser");
                            watch_stop.store(true, Ordering::SeqCst);
                            break;
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            });
            Some(holder)
        }
        Err(e) => {
            eprintln!("agent-browser failed to launch `{launcher}`: {e}");
            stop_flag.store(true, Ordering::SeqCst);
            None
        }
    }
}

fn cleanup_child_and_socket(
    sock_path: Option<&str>,
    cdp_addr: Option<&str>,
    child_holder: Option<Arc<Mutex<Option<Child>>>>,
) {
    if let Some(holder) = child_holder {
        let has_child = holder.lock().map(|g| g.is_some()).unwrap_or(false);
        if has_child {
            if let Some(ca) = cdp_addr {
                let _ = cdp::close_browser(ca);
                thread::sleep(Duration::from_millis(400));
            }
            if let Ok(mut g) = holder.lock() {
                if let Some(ref mut ch) = *g {
                    let _ = ch.kill();
                    let _ = ch.wait();
                }
                *g = None;
            }
        }
    }
    if let Some(sp) = sock_path {
        let _ = fs::remove_file(sp);
    }
}

#[allow(clippy::too_many_arguments)]
fn serve_unix(
    sock_path: &str,
    explicit_log_path: Option<&str>,
    http_addr: &str,
    allow_non_loopback: bool,
    cdp_addr: Option<String>,
    keep_alive: bool,
    launch_url: Option<String>,
    profile_dir: Option<String>,
) -> std::io::Result<()> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    install_signal_handlers(Arc::clone(&stop_flag));

    let session_path = recorder::init_session(explicit_log_path);
    println!("agent-browser session log: {session_path}");

    spawn_http_log_feed(
        explicit_log_path.map(str::to_string),
        http_addr.to_string(),
        allow_non_loopback,
        cdp_addr.clone(),
        Arc::clone(&stop_flag),
    );
    let child_holder = spawn_browser_launcher(
        launch_url,
        profile_dir,
        cdp_addr.clone(),
        keep_alive,
        Arc::clone(&stop_flag),
    );
    if let Some(ref addr) = cdp_addr {
        cdp::spawn_cdp_tap(addr.clone(), keep_alive, Arc::clone(&stop_flag));
    }

    if Path::new(sock_path).exists() {
        let _ = fs::remove_file(sock_path);
    }
    let listener = UnixListener::bind(sock_path)?;
    fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    println!("agent-browser control plane listening on unix://{sock_path} (mode 0600, keep_alive={keep_alive})");

    while !stop_flag.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let lp = explicit_log_path.map(str::to_string);
                let ca = cdp_addr.clone();
                let sf = Arc::clone(&stop_flag);
                thread::spawn(move || handle_stream(stream, lp, ca, sf));
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(80));
            }
            Err(_) => break,
        }
    }

    cleanup_child_and_socket(Some(sock_path), cdp_addr.as_deref(), child_holder);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn serve_tcp(
    addr: &str,
    explicit_log_path: Option<&str>,
    http_addr: &str,
    allow_non_loopback: bool,
    cdp_addr: Option<String>,
    keep_alive: bool,
    launch_url: Option<String>,
    profile_dir: Option<String>,
) -> std::io::Result<()> {
    if let Err(e) = validate_bind_addr(addr, allow_non_loopback) {
        eprintln!("agent-browser: {e}");
        process::exit(2);
    }
    let stop_flag = Arc::new(AtomicBool::new(false));
    install_signal_handlers(Arc::clone(&stop_flag));

    let session_path = recorder::init_session(explicit_log_path);
    println!("agent-browser session log: {session_path}");

    spawn_http_log_feed(
        explicit_log_path.map(str::to_string),
        http_addr.to_string(),
        allow_non_loopback,
        cdp_addr.clone(),
        Arc::clone(&stop_flag),
    );
    let child_holder = spawn_browser_launcher(
        launch_url,
        profile_dir,
        cdp_addr.clone(),
        keep_alive,
        Arc::clone(&stop_flag),
    );
    if let Some(ref caddr) = cdp_addr {
        cdp::spawn_cdp_tap(caddr.clone(), keep_alive, Arc::clone(&stop_flag));
    }

    let listener = TcpListener::bind(addr)?;
    listener.set_nonblocking(true)?;
    println!("agent-browser control plane listening on tcp://{addr} (allow_non_loopback={allow_non_loopback}, keep_alive={keep_alive})");

    while !stop_flag.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let lp = explicit_log_path.map(str::to_string);
                let ca = cdp_addr.clone();
                let sf = Arc::clone(&stop_flag);
                thread::spawn(move || handle_stream(stream, lp, ca, sf));
            }
            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(80));
            }
            Err(_) => break,
        }
    }

    cleanup_child_and_socket(None, cdp_addr.as_deref(), child_holder);
    Ok(())
}

fn main() {
    let raw_args: Vec<String> = env::args().collect();
    let mut allow_non_loopback = env::var("AGENT_ALLOW_NON_LOOPBACK").ok().as_deref() == Some("1");
    let mut no_cdp = env::var("AGENT_NO_CDP").ok().as_deref() == Some("1");
    let mut keep_alive = env::var("AGENT_KEEP_ALIVE").ok().as_deref() == Some("1");
    let mut launch_url: Option<String> = None;
    let mut profile_dir: Option<String> = None;
    let mut sock_override: Option<String> = None;
    let mut cdp_addr = env::var("AGENT_CDP_ENDPOINT").unwrap_or_else(|_| {
        let h = env::var("AGENT_CDP_ADDR").unwrap_or_else(|_| "127.0.0.1".to_string());
        let p = env::var("AGENT_CDP_PORT").unwrap_or_else(|_| "9222".to_string());
        format!("{h}:{p}")
    });

    let mut pos_args: Vec<String> = Vec::new();
    let mut i = 1;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--allow-non-loopback" => allow_non_loopback = true,
            "--no-cdp" => no_cdp = true,
            "--keep-alive" => keep_alive = true,
            "--cdp" => {
                if i + 1 < raw_args.len() {
                    cdp_addr = raw_args[i + 1].clone();
                    i += 1;
                }
            }
            "--profile" => {
                if i + 1 < raw_args.len() {
                    profile_dir = Some(raw_args[i + 1].clone());
                    i += 1;
                }
            }
            "--sock" => {
                if i + 1 < raw_args.len() {
                    sock_override = Some(raw_args[i + 1].clone());
                    i += 1;
                }
            }
            "--launch" => {
                let next_is_url = raw_args.get(i + 1).map(|s| !s.starts_with('-')).unwrap_or(false);
                if next_is_url {
                    launch_url = Some(raw_args[i + 1].clone());
                    i += 1;
                } else {
                    launch_url = Some("about:blank".to_string());
                }
            }
            other => pos_args.push(other.to_string()),
        }
        i += 1;
    }

    let cdp_opt = if no_cdp { None } else { Some(cdp_addr) };
    let explicit_log_path = env::var("AGENT_FLIGHT_LOG").ok().filter(|s| !s.is_empty());
    let http_addr = env::var("AGENT_HTTP_BIND").unwrap_or_else(|_| "127.0.0.1:9445".to_string());

    match pos_args.first().map(|s| s.as_str()) {
        Some("up") => {
            let url = launch_url.unwrap_or_else(|| {
                pos_args.get(1).cloned().unwrap_or_else(|| "about:blank".to_string())
            });
            let sock = sock_override.unwrap_or_else(|| "/tmp/agent-browser-harness.sock".to_string());
            if let Err(e) = serve_unix(
                &sock,
                explicit_log_path.as_deref(),
                &http_addr,
                allow_non_loopback,
                cdp_opt,
                keep_alive,
                Some(url),
                profile_dir,
            ) {
                eprintln!("agent-browser: {e}");
                process::exit(1);
            }
        }
        Some("serve-unix") => {
            let sock = sock_override
                .or_else(|| pos_args.get(1).cloned())
                .unwrap_or_else(|| "/tmp/agent-browser-harness.sock".to_string());
            if let Err(e) = serve_unix(
                &sock,
                explicit_log_path.as_deref(),
                &http_addr,
                allow_non_loopback,
                cdp_opt,
                keep_alive,
                launch_url,
                profile_dir,
            ) {
                eprintln!("agent-browser: {e}");
                process::exit(1);
            }
        }
        Some("serve-tcp") => {
            let addr = pos_args.get(1).map(|s| s.as_str()).unwrap_or("127.0.0.1:9444");
            if let Err(e) = serve_tcp(
                addr,
                explicit_log_path.as_deref(),
                &http_addr,
                allow_non_loopback,
                cdp_opt,
                keep_alive,
                launch_url,
                profile_dir,
            ) {
                eprintln!("agent-browser: {e}");
                process::exit(1);
            }
        }
        Some("scan") => {
            let input = pos_args.get(1).map(|s| s.as_str()).unwrap_or("");
            let findings = scanner::scan_js_or_dom(input);
            println!("findings={}", findings.len());
            for f in findings {
                println!("  [{}] {}: {}", f.severity, f.rule, f.detail);
            }
        }
        _ => {
            eprintln!("Usage:\n  agent-browser up [start_url] [--profile dir] [--sock path] [--cdp host:port] [--keep-alive]\n  agent-browser serve-unix [socket_path] [--launch [url]] [--profile dir] [--cdp host:port] [--no-cdp] [--keep-alive] [--allow-non-loopback]\n  agent-browser serve-tcp [host:port] [--launch [url]] [--profile dir] [--cdp host:port] [--no-cdp] [--keep-alive] [--allow-non-loopback]\n  agent-browser scan <snippet>");
            process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_addr_policy_defaults_loopback_and_allows_opt_in() {
        assert!(validate_bind_addr("0.0.0.0:9444", false).is_err());
        assert!(validate_bind_addr("192.168.1.10:9444", false).is_err());
        assert!(validate_bind_addr("127.0.0.1:9444", false).is_ok());
        assert!(validate_bind_addr("0.0.0.0:9444", true).is_ok());
        assert!(validate_bind_addr("192.168.1.10:9444", true).is_ok());
    }

    #[test]
    fn detects_obfuscation_sinks() {
        let f = scanner::scan_js_or_dom("eval(atob('YWxlcnQoMSk='))");
        assert!(f.iter().any(|x| x.rule == "base64-decode-sink"));
        assert!(f.iter().any(|x| x.rule == "dynamic-eval"));
    }

    #[test]
    fn navigate_json_https_has_no_false_positive() {
        let log = "/tmp/agent_browser_test_nav.jsonl";
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
        let sf = AtomicBool::new(false);
        let resp = handle_request_line("navigate {\"url\":\"https://example.com\"}", Some(log), None, &sf);
        assert!(resp.contains("\"scope\":\"replay\""));
        assert!(resp.contains("\"scanner_findings\":0"));
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
    }

    #[test]
    fn records_scoped_and_tails_by_seq() {
        let log = "/tmp/agent_browser_test_flight.jsonl";
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
        let _ = fs::remove_file("/tmp/scopes/behavior.jsonl");
        let sf = AtomicBool::new(false);
        let r1 = handle_request_line("click {\"x\":10,\"y\":20}", Some(log), None, &sf);
        let r2 = handle_request_line("mouse_move {\"x\":15,\"y\":25}", Some(log), None, &sf);
        assert!(r1.contains("\"scope\":\"replay\""));
        assert!(r2.contains("\"scope\":\"behavior\""));
        let seq1 = recorder::extract_u64_field(&r1, "\"seq\":").unwrap();
        let tailed = recorder::read_events_since(Some(log), "all", seq1);
        assert!(tailed.contains("\"mouse_move\""));
        assert!(!tailed.contains("\"click\""));
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
        let _ = fs::remove_file("/tmp/scopes/behavior.jsonl");
    }

    #[test]
    fn creates_distinct_timestamped_session_logs() {
        let (s1, p1) = recorder::make_timestamped_session_path("logs");
        thread::sleep(Duration::from_millis(5));
        let (s2, p2) = recorder::make_timestamped_session_path("logs");
        assert_ne!(s1, s2);
        assert_ne!(p1, p2);
        assert!(p1.to_string_lossy().contains("logs/sessions/"));
    }

    #[test]
    fn shutdown_command_sets_stop_flag_and_cdp_disabled_clean() {
        let log = "/tmp/agent_browser_test_shut.jsonl";
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
        let sf = AtomicBool::new(false);
        let cdp_r = handle_request_line("cdp_tabs", Some(log), None, &sf);
        assert!(cdp_r.contains("cdp_disabled"));
        assert!(!sf.load(Ordering::SeqCst));
        let shut_r = handle_request_line("shutdown", Some(log), None, &sf);
        assert!(shut_r.contains("\"closing\":true"));
        assert!(sf.load(Ordering::SeqCst));
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
    }
}
