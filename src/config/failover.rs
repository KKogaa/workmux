use crate::config::foreman::deserialize_foreman_duration;
use serde::Deserialize;
use serde::Serialize;

pub const DEFAULT_FAILOVER_ROUTE_COMMAND: &str = "fleet-route failover";

pub const DEFAULT_FAILOVER_ROUTE_TIMEOUT_SECS: u64 = 60;

pub const DEFAULT_FAILOVER_MAX_FAILOVERS: u32 = 2;

pub const DEFAULT_FAILOVER_TRANSCRIPT_MESSAGES: usize = 12;

pub const DEFAULT_FAILOVER_TRANSCRIPT_CHARS: usize = 4000;

pub const DEFAULT_FAILOVER_PANE_TAIL_LINES: u16 = 40;

pub const DEFAULT_FAILOVER_REASON_CHARS: usize = 500;

pub const DEFAULT_FAILOVER_ROUTE_POLL_MS: u64 = 200;

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct FailoverConfig {
    #[serde(default)]
    pub enabled: Option<bool>,

    #[serde(default)]
    pub route_command: Option<String>,

    #[serde(
        default,
        rename = "route_timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub route_timeout_secs: Option<u64>,

    #[serde(default)]
    pub max_failovers: Option<u32>,

    #[serde(default)]
    pub transcript_messages: Option<usize>,

    #[serde(default)]
    pub transcript_chars: Option<usize>,

    #[serde(default)]
    pub pane_tail_lines: Option<u16>,

    #[serde(default)]
    pub reason_chars: Option<usize>,

    #[serde(default)]
    pub route_poll_ms: Option<u64>,
}

impl FailoverConfig {
    pub fn applies_to(&self, codemaxxing: bool) -> bool {
        self.enabled.unwrap_or(codemaxxing)
    }

    pub fn route_command(&self) -> &str {
        self.route_command
            .as_deref()
            .unwrap_or(DEFAULT_FAILOVER_ROUTE_COMMAND)
    }

    pub fn route_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.route_timeout_secs
                .unwrap_or(DEFAULT_FAILOVER_ROUTE_TIMEOUT_SECS),
        )
    }

    pub fn max_failovers(&self) -> u32 {
        self.max_failovers.unwrap_or(DEFAULT_FAILOVER_MAX_FAILOVERS)
    }

    pub fn transcript_messages(&self) -> usize {
        self.transcript_messages
            .unwrap_or(DEFAULT_FAILOVER_TRANSCRIPT_MESSAGES)
    }

    pub fn transcript_chars(&self) -> usize {
        self.transcript_chars
            .unwrap_or(DEFAULT_FAILOVER_TRANSCRIPT_CHARS)
    }

    pub fn pane_tail_lines(&self) -> u16 {
        self.pane_tail_lines
            .unwrap_or(DEFAULT_FAILOVER_PANE_TAIL_LINES)
    }

    pub fn reason_chars(&self) -> usize {
        self.reason_chars.unwrap_or(DEFAULT_FAILOVER_REASON_CHARS)
    }

    pub fn route_poll(&self) -> std::time::Duration {
        std::time::Duration::from_millis(
            self.route_poll_ms
                .unwrap_or(DEFAULT_FAILOVER_ROUTE_POLL_MS)
                .max(1),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn failover_is_on_only_for_codemaxxing_unless_configured() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let default = Config::default().failover;
        assert!(default.applies_to(true));
        assert!(!default.applies_to(false));
        assert_eq!(default.max_failovers(), 2);
        assert_eq!(default.route_command(), "fleet-route failover");

        let on =
            parse("failover:\n  enabled: true\n  max_failovers: 5\n  route_timeout: 2m").failover;
        assert!(on.applies_to(false));
        assert_eq!(on.max_failovers(), 5);
        assert_eq!(on.route_timeout().as_secs(), 120);
        assert!(
            !parse("failover:\n  enabled: false")
                .failover
                .applies_to(true)
        );

        let merged = parse("failover:\n  route_command: mine").merge(parse(
            "failover:\n  route_command: theirs\n  enabled: false",
        ));
        assert_eq!(merged.failover.route_command(), "mine");
        assert_eq!(default.reason_chars(), 500);
        assert_eq!(default.route_poll().as_millis(), 200);
        let tuned = parse("failover:\n  reason_chars: 80\n  route_poll_ms: 50").failover;
        assert_eq!(
            (tuned.reason_chars(), tuned.route_poll().as_millis()),
            (80, 50)
        );
        assert!(merged.failover.applies_to(true));
    }
}
