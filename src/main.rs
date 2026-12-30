//! agent-browser - Pure-Rust visible browser harness control plane, native CDP tap & scoped flight recorder.

mod cdp;
mod recorder;
mod scanner;

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process;
use std::thread;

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

fn handle_request_line(line: &str, log_path: &str, cdp_addr: Option<&str>) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return "{\"ok\":false,\"error\":\"empty_command\"}\n".to_string();
    }
    let (explicit_scope, op, arg) = parse_line(trimmed);

    if op.starts_with("cdp_") {
        return cdp::handle_cdp_command(op, arg, cdp_addr, log_path);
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
    let (seq, sha) = recorder::append_scoped_event(log_path, scope, op, arg, findings.len())
        .unwrap_or((0, String::new()));

    format!(
        "{{\"ok\":true,\"seq\":{},\"scope\":\"{}\",\"op\":\"{}\",\"trust\":\"untrusted_data\",\"payload_sha256\":\"{}\",\"scanner_findings\":{},\"dialog_policy\":\"auto-dismiss-and-log\",\"popup_policy\":\"block-and-emit-event\"}}\n",
        seq,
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
    log_path: String,
    addr: String,
    allow_non_loopback: bool,
    cdp_addr: Option<String>,
) {
    if let Err(e) = validate_bind_addr(&addr, allow_non_loopback) {
        eprintln!("agent-browser HTTP feed disabled: {e}");
        return;
    }
    let required_token = env::var("AGENT_RECORD_TOKEN").ok().filter(|s| !s.is_empty());

    thread::spawn(move || {
        match TcpListener::bind(&addr) {
            Ok(listener) => {
                println!("agent-browser HTTP feed listening on http://{addr} (tailing enabled)");
                for stream in listener.incoming().flatten() {
                    let mut s = stream;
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

                    if req_line.starts_with("POST /record ") && content_len > 0 && content_len <= 131072 {
                        let mut body_buf = vec![0u8; content_len];
                        if r.read_exact(&mut body_buf).is_ok() {
                            let line = String::from_utf8_lossy(&body_buf);
                            let reply = handle_request_line(&line, &log_path, cdp_addr.as_deref());
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                reply.len(),
                                reply
                            );
                            let _ = s.write_all(resp.as_bytes());
                            continue;
                        }
                    }

                    let (after_seq, scope) = parse_query_params(req_path);
                    let body = recorder::read_events_since(&log_path, &scope, after_seq);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
            Err(e) => eprintln!("agent-browser HTTP feed bind error on {addr}: {e}"),
        }
    });
}

fn handle_stream<S: Read + Write + Send + 'static>(mut s: S, log_path: String, cdp_addr: Option<String>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    while let Ok(n) = s.read(&mut tmp) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&buf[..pos]).to_string();
            buf.drain(..=pos);
            let resp = handle_request_line(&line, &log_path, cdp_addr.as_deref());
            if s.write_all(resp.as_bytes()).is_err() || s.flush().is_err() {
                return;
            }
        }
    }
    if !buf.is_empty() {
        let line = String::from_utf8_lossy(&buf).to_string();
        if !line.trim().is_empty() {
            let resp = handle_request_line(&line, &log_path, cdp_addr.as_deref());
            let _ = s.write_all(resp.as_bytes());
        }
    }
}

fn serve_unix(
    sock_path: &str,
    log_path: &str,
    http_addr: &str,
    allow_non_loopback: bool,
    cdp_addr: Option<String>,
) -> std::io::Result<()> {
    recorder::init_seq_from_disk(log_path);
    spawn_http_log_feed(log_path.to_string(), http_addr.to_string(), allow_non_loopback, cdp_addr.clone());
    if let Some(ref addr) = cdp_addr {
        cdp::spawn_cdp_tap(addr.clone(), log_path.to_string());
    }
    if Path::new(sock_path).exists() {
        let _ = fs::remove_file(sock_path);
    }
    let listener = UnixListener::bind(sock_path)?;
    fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600))?;
    println!("agent-browser control plane listening on unix://{sock_path} (mode 0600)");
    for stream in listener.incoming().flatten() {
        let lp = log_path.to_string();
        let ca = cdp_addr.clone();
        thread::spawn(move || handle_stream(stream, lp, ca));
    }
    Ok(())
}

fn serve_tcp(
    addr: &str,
    log_path: &str,
    http_addr: &str,
    allow_non_loopback: bool,
    cdp_addr: Option<String>,
) -> std::io::Result<()> {
    if let Err(e) = validate_bind_addr(addr, allow_non_loopback) {
        eprintln!("agent-browser: {e}");
        process::exit(2);
    }
    recorder::init_seq_from_disk(log_path);
    spawn_http_log_feed(log_path.to_string(), http_addr.to_string(), allow_non_loopback, cdp_addr.clone());
    if let Some(ref caddr) = cdp_addr {
        cdp::spawn_cdp_tap(caddr.clone(), log_path.to_string());
    }
    let listener = TcpListener::bind(addr)?;
    println!("agent-browser control plane listening on tcp://{addr} (allow_non_loopback={allow_non_loopback})");
    for stream in listener.incoming().flatten() {
        let lp = log_path.to_string();
        let ca = cdp_addr.clone();
        thread::spawn(move || handle_stream(stream, lp, ca));
    }
    Ok(())
}

fn main() {
    let raw_args: Vec<String> = env::args().collect();
    let mut allow_non_loopback = env::var("AGENT_ALLOW_NON_LOOPBACK").ok().as_deref() == Some("1");
    let mut no_cdp = env::var("AGENT_NO_CDP").ok().as_deref() == Some("1");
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
            "--cdp" => {
                if i + 1 < raw_args.len() {
                    cdp_addr = raw_args[i + 1].clone();
                    i += 1;
                }
            }
            other => pos_args.push(other.to_string()),
        }
        i += 1;
    }

    let cdp_opt = if no_cdp { None } else { Some(cdp_addr) };
    let log_path = env::var("AGENT_FLIGHT_LOG").unwrap_or_else(|_| "logs/flight_recorder.jsonl".to_string());
    let http_addr = env::var("AGENT_HTTP_BIND").unwrap_or_else(|_| "127.0.0.1:9445".to_string());

    match pos_args.first().map(|s| s.as_str()) {
        Some("serve-unix") => {
            let sock = pos_args.get(1).map(|s| s.as_str()).unwrap_or("/tmp/agent-browser-harness.sock");
            if let Err(e) = serve_unix(sock, &log_path, &http_addr, allow_non_loopback, cdp_opt) {
                eprintln!("agent-browser: {e}");
                process::exit(1);
            }
        }
        Some("serve-tcp") => {
            let addr = pos_args.get(1).map(|s| s.as_str()).unwrap_or("127.0.0.1:9444");
            if let Err(e) = serve_tcp(addr, &log_path, &http_addr, allow_non_loopback, cdp_opt) {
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
            eprintln!("Usage:\n  agent-browser serve-unix [socket_path] [--cdp host:port] [--no-cdp] [--allow-non-loopback]\n  agent-browser serve-tcp [host:port] [--cdp host:port] [--no-cdp] [--allow-non-loopback]\n  agent-browser scan <snippet>");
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
        let resp = handle_request_line("navigate {\"url\":\"https://example.com\"}", log, None);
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
        let r1 = handle_request_line("click {\"x\":10,\"y\":20}", log, None);
        let r2 = handle_request_line("mouse_move {\"x\":15,\"y\":25}", log, None);
        assert!(r1.contains("\"scope\":\"replay\""));
        assert!(r2.contains("\"scope\":\"behavior\""));
        let seq1 = recorder::extract_u64_field(&r1, "\"seq\":").unwrap();
        let tailed = recorder::read_events_since(log, "all", seq1);
        assert!(tailed.contains("\"mouse_move\""));
        assert!(!tailed.contains("\"click\""));
        let _ = fs::remove_file(log);
        let _ = fs::remove_file("/tmp/scopes/replay.jsonl");
        let _ = fs::remove_file("/tmp/scopes/behavior.jsonl");
    }

    #[test]
    fn cdp_command_reports_disabled_cleanly() {
        let resp = handle_request_line("cdp_tabs", "/tmp/agent_browser_noop.jsonl", None);
        assert!(resp.contains("\"ok\":false"));
        assert!(resp.contains("cdp_disabled"));
    }
}
