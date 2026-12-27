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

pub fn redact_sensitive(input: &str) -> String {
    let win_users = r"C:\Users\";
    let mut out_tokens: Vec<String> = Vec::new();
    for token in input.split_whitespace() {
        if token.starts_with("http://") || token.starts_with("https://") || token.starts_with("socks") {
            out_tokens.push("<url>".to_string());
        } else if let Some(pos) = token.find(win_users) {
            let rest = &token[pos + win_users.len()..];
            let after: Vec<&str> = rest.split('\\').skip(1).collect();
            let mut s = token[..pos + win_users.len()].to_string();
            s.push_str(&after.join(r"\"));
            out_tokens.push(s);
        } else if token.contains(":/Users/") {
            out_tokens.push("<user-path>".to_string());
        } else if looks_like_ip(token) {
            out_tokens.push("<ip>".to_string());
        } else if token.len() >= 24 && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            out_tokens.push("<token>".to_string());
        } else {
            out_tokens.push(token.to_string());
        }
    }
    out_tokens.join(" ")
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
        let raw = r"dial tcp 203.0.113.9:443 failed at C:\Users\alice\cfg.yaml https://sub.example.com/a?token=abcdef0123456789abcdef0123456789";
        let r = redact_sensitive(raw);
        assert!(!r.contains("203.0.113.9"), "{r}");
        assert!(!r.contains("alice"), "{r}");
        assert!(!r.contains("sub.example.com"), "{r}");
        assert!(!r.contains("abcdef0123456789"), "{r}");
    }
}
