use aiboard_core::RunStatus;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentErrorKind {
    InvalidModel { available_models: Vec<String> },
    QuotaExhausted { reset_hint: Option<String> },
    CapacityUnavailable,
    AuthExpired { login_hint: Option<String> },
    CliUnavailable { agent: String },
    NetworkError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedAgentError {
    pub kind: AgentErrorKind,
    pub code: &'static str,
    pub title: String,
    pub summary: String,
}

/// Inspects agent CLI output and status to detect actionable provider/environment errors
/// (invalid model, 429 quota exhausted, 503 capacity, 401 auth expired, missing CLI, network).
pub fn classify_agent_error(
    agent: &str,
    status: RunStatus,
    output: &str,
) -> Option<ClassifiedAgentError> {
    let lower = output.to_ascii_lowercase();

    if status == RunStatus::Unavailable || lower.contains("not found on path") {
        return Some(ClassifiedAgentError {
            kind: AgentErrorKind::CliUnavailable {
                agent: agent.to_string(),
            },
            code: "cli_unavailable",
            title: format!(" Agent CLI `{agent}` Unavailable — Choose Recovery "),
            summary: format!(
                "Agent `{agent}` is not installed or not on PATH. Switch to another installed agent:"
            ),
        });
    }

    if lower.contains("invalid model") || lower.contains("is not recognized as a known model") {
        let available_models = parse_available_models(output);
        return Some(ClassifiedAgentError {
            kind: AgentErrorKind::InvalidModel { available_models },
            code: "invalid_model",
            title: format!(" Invalid Model for `{agent}` — Pick a Valid Model "),
            summary: format!(
                "Model selection failed for `{agent}`. Pick a valid model below (or Other) to update & retry:"
            ),
        });
    }

    if lower.contains("resource_exhausted")
        || lower.contains("quota reached")
        || lower.contains("quota exceeded")
        || lower.contains("code 429")
        || lower.contains("\"error_code\":429")
        || lower.contains("rate limit")
        || lower.contains("too many requests")
        || lower.contains("usage limit")
    {
        let reset_hint = extract_reset_hint(output);
        let suffix = reset_hint
            .as_deref()
            .map(|h| format!(" ({h})"))
            .unwrap_or_default();
        return Some(ClassifiedAgentError {
            kind: AgentErrorKind::QuotaExhausted { reset_hint },
            code: "quota_exhausted",
            title: format!(" Quota / Rate Limit Reached on `{agent}` "),
            summary: format!(
                "Agent `{agent}` hit quota / HTTP 429{suffix}. Switch model, switch agent, or pause:"
            ),
        });
    }

    if lower.contains("no capacity available")
        || lower.contains("code 503")
        || lower.contains("\"error_code\":503")
        || lower.contains("service unavailable")
        || lower.contains("overloaded")
        || lower.contains("status 529")
    {
        return Some(ClassifiedAgentError {
            kind: AgentErrorKind::CapacityUnavailable,
            code: "capacity_unavailable",
            title: format!(" Server Capacity Unavailable on `{agent}` (503) "),
            summary: format!(
                "Server has no capacity for the selected model on `{agent}`. Switch model/agent or retry:"
            ),
        });
    }

    if lower.contains("failed to authenticate")
        || lower.contains("authentication failed")
        || lower.contains("login reached its time limit")
        || lower.contains("token expired")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("claude auth login")
    {
        let login_hint = if lower.contains("claude auth login") {
            Some("Run `claude auth login`".to_string())
        } else {
            None
        };
        let hint_str = login_hint
            .as_deref()
            .map(|h| format!(" ({h})"))
            .unwrap_or_default();
        return Some(ClassifiedAgentError {
            kind: AgentErrorKind::AuthExpired { login_hint },
            code: "auth_expired",
            title: format!(" Authentication Expired for `{agent}` "),
            summary: format!(
                "Agent `{agent}` failed to authenticate{hint_str}. Switch agent or re-login and retry:"
            ),
        });
    }

    if lower.contains("could not resolve host")
        || lower.contains("connection refused")
        || lower.contains("network is unreachable")
        || lower.contains("econnreset")
        || lower.contains("dns error")
    {
        return Some(ClassifiedAgentError {
            kind: AgentErrorKind::NetworkError,
            code: "network_error",
            title: format!(" Network Error on `{agent}` "),
            summary: format!(
                "Agent `{agent}` encountered a network connection failure. Check network and retry or pause:"
            ),
        });
    }

    None
}

fn parse_available_models(output: &str) -> Vec<String> {
    let mut options = Vec::new();
    let mut in_list = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed
            .to_ascii_lowercase()
            .starts_with("available models:")
        {
            in_list = true;
            continue;
        }
        if in_list {
            if trimmed.is_empty() {
                if !options.is_empty() {
                    break;
                }
                continue;
            }
            options.push(trimmed.to_string());
        }
    }
    options
}

fn extract_reset_hint(output: &str) -> Option<String> {
    for line in output.lines() {
        if let Some(idx) = line.find("Resets in ") {
            let rest = &line[idx..];
            let end = rest.find(['.', '"', ',', '}']).unwrap_or(rest.len());
            let hint = rest[..end].trim();
            if !hint.is_empty() {
                return Some(hint.to_string());
            }
        }
    }
    None
}

/// Builds actionable multiple-choice recovery options for `AskUser` modals.
pub fn build_recovery_options(
    current_agent: &str,
    current_model: &str,
    err: &ClassifiedAgentError,
    known_models_for_agent: &[String],
) -> Vec<String> {
    match &err.kind {
        AgentErrorKind::InvalidModel { available_models } => {
            if !available_models.is_empty() {
                available_models.clone()
            } else {
                known_models_for_agent
                    .iter()
                    .filter(|m| !m.is_empty())
                    .cloned()
                    .collect()
            }
        }
        AgentErrorKind::QuotaExhausted { .. } | AgentErrorKind::CapacityUnavailable => {
            let mut opts = Vec::new();
            for m in known_models_for_agent
                .iter()
                .filter(|m| !m.is_empty() && m.as_str() != current_model)
                .take(3)
            {
                opts.push(format!("Switch model -> {m}"));
            }
            for alt in ["claude", "codex", "agy"] {
                if alt != current_agent {
                    opts.push(format!("Switch agent -> {alt}"));
                }
            }
            opts.push("Retry now".to_string());
            opts.push("Pause (retry later)".to_string());
            opts
        }
        AgentErrorKind::AuthExpired { .. } => {
            let mut opts = Vec::new();
            for alt in ["agy", "claude", "codex"] {
                if alt != current_agent {
                    opts.push(format!("Switch agent -> {alt}"));
                }
            }
            opts.push("I re-authenticated — retry now".to_string());
            opts.push("Pause (retry later)".to_string());
            opts
        }
        AgentErrorKind::CliUnavailable { .. } => {
            let mut opts = Vec::new();
            for alt in ["agy", "claude", "codex"] {
                if alt != current_agent {
                    opts.push(format!("Switch agent -> {alt}"));
                }
            }
            opts.push("Pause (retry later)".to_string());
            opts
        }
        AgentErrorKind::NetworkError => {
            vec!["Retry now".to_string(), "Pause (retry later)".to_string()]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_agy_429_quota_error_with_reset_hint() {
        let output = r#"error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 19m39s.
AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached.","status":"RESOURCE_EXHAUSTED","error_code":429}"#;
        let classified =
            classify_agent_error("agy", RunStatus::Failed, output).expect("classified");
        assert_eq!(classified.code, "quota_exhausted");
        assert_eq!(
            classified.kind,
            AgentErrorKind::QuotaExhausted {
                reset_hint: Some("Resets in 19m39s".to_string())
            }
        );
        let opts = build_recovery_options(
            "agy",
            "Gemini Neon (High)",
            &classified,
            &["Gemini Neon (High)".into(), "Gemini Helium (High)".into()],
        );
        assert!(
            opts.iter()
                .any(|o| o == "Switch model -> Gemini Helium (High)")
        );
        assert!(opts.iter().any(|o| o == "Switch agent -> claude"));
        assert!(opts.iter().any(|o| o == "Pause (retry later)"));
    }

    #[test]
    fn classifies_auth_expired_and_503_capacity() {
        let auth = classify_agent_error(
            "claude",
            RunStatus::Failed,
            "Failed to authenticate: this login reached its time limit. Run claude auth login",
        )
        .expect("auth");
        assert_eq!(auth.code, "auth_expired");

        let cap = classify_agent_error(
            "agy",
            RunStatus::Failed,
            "UNAVAILABLE (code 503): No capacity available for model",
        )
        .expect("cap");
        assert_eq!(cap.code, "capacity_unavailable");
    }
}
