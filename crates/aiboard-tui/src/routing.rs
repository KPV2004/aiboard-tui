use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    pub enabled: bool,
    pub destinations: Vec<ProviderModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModel {
    pub provider: String,
    pub model: String,
}

impl RoutingConfig {
    pub fn decode(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    pub fn encode(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

pub fn supported_provider(provider: &str) -> bool {
    aiboard_core::SUPPORTED_AGENTS.contains(&provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_settings_round_trip() {
        let config = RoutingConfig {
            enabled: true,
            destinations: vec![ProviderModel {
                provider: "codex".into(),
                model: "gpt-5-codex".into(),
            }],
        };
        assert_eq!(
            RoutingConfig::decode(&config.encode().expect("encode")).expect("decode"),
            config
        );
    }
}

/// A routed process waits for its destination to appear in a completed frame.
#[derive(Default)]
pub(crate) struct RouteAnnouncements {
    pending: std::collections::VecDeque<(String, std::sync::mpsc::Sender<()>)>,
    shown: Option<std::time::Instant>,
}

impl RouteAnnouncements {
    pub fn enqueue(&mut self, label: String) -> std::sync::mpsc::Receiver<()> {
        let (send, receive) = std::sync::mpsc::channel();
        self.pending.push_back((label, send));
        receive
    }
    pub fn current(&self) -> Option<&str> {
        self.pending.front().map(|(label, _)| label.as_str())
    }
    pub fn rendered(&mut self, now: std::time::Instant) {
        if self.pending.is_empty() {
            return;
        }
        let start = *self.shown.get_or_insert(now);
        if now.duration_since(start) >= std::time::Duration::from_secs(1)
            && let Some((_, send)) = self.pending.pop_front()
        {
            let _ = send.send(());
            self.shown = None;
        }
    }
}

#[test]
fn routing_announces_each_destination_before_single_dispatch() {
    let mut previews = RouteAnnouncements::default();
    let first = previews.enqueue("Chat → codex".into());
    let second = previews.enqueue("Task → agy".into());
    let now = std::time::Instant::now();
    assert_eq!(previews.current(), Some("Chat → codex"));
    previews.rendered(now);
    assert!(first.try_recv().is_err());
    previews.rendered(now + std::time::Duration::from_secs(1));
    assert!(first.try_recv().is_ok());
    assert!(first.try_recv().is_err());
    assert!(second.try_recv().is_err());
    assert_eq!(previews.current(), Some("Task → agy"));
}
