//! Early-warning static/runtime scanner for untrusted DOM, JS, and outbound network telemetry.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub severity: &'static str,
    pub detail: String,
}

/// Scan untrusted DOM/JS snippets for high-risk sinks before exposing summaries to an agent.
pub fn scan_js_or_dom(snippet: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let checks: &[(&str, &str, &str)] = &[
        ("atob(", "base64-decode-sink", "high"),
        ("fromCharCode(", "charcode-obfuscation", "medium"),
        ("eval(", "dynamic-eval", "high"),
        ("new Function(", "dynamic-function-ctor", "high"),
        ("createElement(\"script\")", "dynamic-script-tag", "high"),
        ("createElement('script')", "dynamic-script-tag", "high"),
        ("createElement(\"iframe\")", "dynamic-iframe-tag", "medium"),
        ("createElement('iframe')", "dynamic-iframe-tag", "medium"),
        ("document.write(", "document-write-sink", "medium"),
        ("<iframe", "embedded-iframe", "medium"),
    ];
    for &(needle, rule, sev) in checks {
        if snippet.contains(needle) {
            findings.push(Finding {
                rule,
                severity: sev,
                detail: format!("Matched pattern `{needle}` in untrusted page payload"),
            });
        }
    }
    findings
}

/// Extract a candidate URL from either a raw string or a JSON object containing `"url"`.
fn extract_url_field(input: &str) -> &str {
    let trimmed = input.trim();
    if let Some(pos) = trimmed.find("\"url\"") {
        let rest = &trimmed[pos + 5..];
        if let Some(colon) = rest.find(':') {
            let after_colon = rest[colon + 1..].trim_start();
            if let Some(stripped) = after_colon.strip_prefix('"') {
                if let Some(end) = stripped.find('"') {
                    return &stripped[..end];
                }
            }
        }
    }
    trimmed
}

/// Classify outbound URL destinations (e.g. non-https schemes or unexpected targets).
pub fn summarize_outbound(url_or_json: &str, allowed_origin: &str) -> Option<Finding> {
    let url = extract_url_field(url_or_json).trim();
    if url.is_empty() {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("javascript:") || lower.starts_with("data:") || lower.starts_with("file:") {
        return Some(Finding {
            rule: "dangerous-url-scheme",
            severity: "high",
            detail: format!("Disallowed URL scheme in `{url}`"),
        });
    }
    if !allowed_origin.is_empty() && !lower.starts_with(&allowed_origin.to_ascii_lowercase()) {
        return Some(Finding {
            rule: "cross-origin-egress",
            severity: "info",
            detail: format!("Outbound target `{url}` differs from `{allowed_origin}`"),
        });
    }
    None
}
