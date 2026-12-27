//! Privacy-preserving diagnostic report builder.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

/// Strips credentials, URLs, IPs, home-directory usernames and secret-like tokens
/// from arbitrary text so it is safe to paste into an issue or chat.
pub fn redact_sensitive(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for token in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if token.starts_with("http://") || token.starts_with("https://") || token.starts_with("socks") {
            out.push_str("<url>");
        } else if token.contains(":\Users\\") || token.contains(":/Users/") {
            if let Some(pos) = token.find(":\Users\\") {
                let rest = &token[pos + 8..];
                let after = rest.split('\').skip(1).collect::<Vec<_>>().join("\\");
                out.push_str(&format!("{}{}", &token[..pos + 8], after));
            } else if let Some(pos) = token.find(":/Users/") {
                out.push_str("<user-path>");
            } else {
                out.push_str("<path>");
            }
        } else if looks_like_ip(token) {
            out.push_str("<ip>");
        } else if token.len() >= 24 && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            out.push_str("<token>");
        } else {
            out.push_str(token);
        }
    }
    out
}

fn looks_like_ip(token: &str) -> bool {
    let clean: String = token
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ':')
        .collect();
    if clean.matches('.').count() == 3 {
        let first = clean.split('.').next().and_then(|s| s.parse::<u8>().ok()).unwrap_or(0);
        return first > 0;
    }
    token.contains(':') && token.matches(':').count() >= 2
}

pub fn render_report(
    app_version: &str,
    os_info: &str,
    checks: &[DiagCheck],
    extra_notes: &[String],
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Rclash-CPUI Diagnostic Report (v{app_version})"));
    lines.push(format!("OS: {os_info}"));
    lines.push(String::new());
    for c in checks {
        let tag = match c.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        };
        let detail = redact_sensitive(&c.detail);
        lines.push(format!("[{tag}] {}: {}", c.name, detail));
    }
    if !extra_notes.is_empty() {
        lines.push(String::new());
        lines.push("Notes:".to_string());
        for n in extra_notes {
            lines.push(format!("- {}", redact_sensitive(n)));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_urls_ips_tokens_and_user_paths() {
        let raw = "dial tcp 203.0.113.9:443 failed at C:\Users\alice\cfg.yaml https://sub.example.com/a?token=abcdef0123456789abcdef0123456789";
        let r = redact_sensitive(raw);
        assert!(!r.contains("203.0.113.9"), "{r}");
        assert!(!r.contains("alice"), "{r}");
        assert!(!r.contains("sub.example.com"), "{r}");
        assert!(!r.contains("abcdef0123456789"), "{r}");
    }
}
