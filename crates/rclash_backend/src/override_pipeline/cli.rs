use serde::Deserialize;

#[derive(Debug, Deserialize, Default)]
struct ConcordCheckReport {
    #[serde(default)]
    warnings: Vec<ConcordWarning>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ConcordWarning {
    #[serde(default)]
    level: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    message: String,
}

use super::ConfigValidator;
use futures::future::BoxFuture;
use rclash_core::CoreError;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Validates candidate YAML by invoking `mihomo -t -d <runtime_dir> -f <candidate_file>`.
#[derive(Debug, Clone)]
pub struct MihomoCliValidator {
    pub mihomo_bin: PathBuf,
}

impl ConfigValidator for MihomoCliValidator {
    fn validate<'a>(
        &'a self,
        runtime_dir: &'a Path,
        candidate_file: &'a Path,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            let mut cmd = Command::new(&self.mihomo_bin);
            crate::hide_console_window(&mut cmd);
            let output = cmd
                .arg("-t")
                .arg("-d")
                .arg(runtime_dir)
                .arg("-f")
                .arg(candidate_file)
                .env("CLASH_RS_COMPATIBILITY_MODE", "1")
                .output()
                .await
                .map_err(|e| CoreError::Validation(format!("failed to run mihomo -t: {e}")))?;
            if output.status.success() {
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                Err(CoreError::Validation(format!(
                    "mihomo -t failed: {}{}",
                    stdout.trim(),
                    stderr.trim()
                )))
            }
        })
    }
}

/// Validates a profile using Concord's standalone configuration check.
#[derive(Debug, Clone)]
pub struct ConcordCliValidator {
    pub binary_path: PathBuf,
}

impl ConfigValidator for ConcordCliValidator {
    fn validate<'a>(
        &'a self,
        _runtime_dir: &'a Path,
        candidate_file: &'a Path,
    ) -> BoxFuture<'a, Result<(), CoreError>> {
        Box::pin(async move {
            let mut cmd = Command::new(&self.binary_path);
            crate::hide_console_window(&mut cmd);
            let output = cmd
                .args(["-t", "-c"])
                .arg(candidate_file)
                .kill_on_drop(true)
                .output()
                .await
                .map_err(|e| CoreError::Validation(format!("failed to run concord -t: {e}")))?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let report: Option<ConcordCheckReport> = serde_json::from_str(stdout.trim()).ok();
            if !output.status.success() {
                let detail = report
                    .as_ref()
                    .and_then(|r| r.error.as_deref())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        let s = format!("{}{}", stdout.trim(), stderr.trim());
                        if s.trim().is_empty() { format!("exit status {}", output.status) } else { s.trim().to_string() }
                    });
                return Err(CoreError::Validation(format!("concord -t failed: {detail}")));
            }
            if let Some(report) = &report {
                if let Some(err) = report.error.as_deref().filter(|e| !e.trim().is_empty()) {
                    return Err(CoreError::Validation(format!("concord -t failed: {err}")));
                }
                let warnings: Vec<String> = report
                    .warnings
                    .iter()
                    .filter(|w| w.level != "info")
                    .map(|w| {
                        let path = w.path.as_deref().filter(|p| !p.is_empty()).unwrap_or("/");
                        format!("[{}] {} ({})", w.code.as_deref().unwrap_or("warning"), w.message, path)
                    })
                    .collect();
                if !warnings.is_empty() {
                    let preview = warnings.into_iter().take(3).collect::<Vec<_>>().join("; ");
                    eprintln!("[rclash] Concord -t warnings (non-blocking): {preview}");
                    crate::emit_runtime_warning(format!(
                        "配置预检提示：部分字段未在当前平台生效（不影响启动）：{preview}"
                    ));
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod concord_report_tests {
    use super::*;

    #[test]
    fn parses_info_and_warning_levels() {
        let info_only: ConcordCheckReport = serde_json::from_str(
            r#"{"warnings":[{"level":"info","code":"proxy_option","path":"/proxies/0","message":"kept"}]}"#,
        )
        .unwrap();
        assert!(info_only.error.is_none());
        assert_eq!(info_only.warnings.len(), 1);
        assert!(info_only.warnings.iter().all(|w| w.level == "info"));

        let has_warn: ConcordCheckReport = serde_json::from_str(
            r#"{"warnings":[{"level":"warning","code":"dropped","path":"/dns","message":"field dropped on windows"}]}"#,
        )
        .unwrap();
        assert!(has_warn.warnings.iter().any(|w| w.level != "info"));
    }
}
