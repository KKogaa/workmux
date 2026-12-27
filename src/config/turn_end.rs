use crate::config::foreman::deserialize_foreman_duration;
use serde::Deserialize;
use serde::Serialize;

pub const DEFAULT_ON_TURN_END_TIMEOUT_SECS: u64 = 10 * 60;

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OnTurnEndConfig {
    #[serde(default)]
    pub command: Option<String>,

    #[serde(
        default,
        rename = "timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub timeout_secs: Option<u64>,

    #[serde(default)]
    pub enabled: Option<bool>,

    #[serde(default)]
    pub orchestrators: Option<bool>,
}

impl OnTurnEndConfig {
    pub fn command(&self) -> Option<&str> {
        self.command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
    }

    pub fn is_active(&self) -> bool {
        self.active_command().is_some()
    }

    pub fn active_command(&self) -> Option<&str> {
        if self.enabled == Some(false) {
            return None;
        }
        self.command()
    }

    pub fn runs_for_orchestrators(&self) -> bool {
        self.orchestrators.unwrap_or(false)
    }

    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.timeout_secs
                .unwrap_or(DEFAULT_ON_TURN_END_TIMEOUT_SECS),
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct ApprovalConfig {
    #[serde(default)]
    pub patterns: Option<Vec<String>>,

    #[serde(default)]
    pub approve_text: Option<String>,

    #[serde(default)]
    pub merge_text: Option<String>,
}

impl ApprovalConfig {
    pub const DEFAULT_APPROVE_TEXT: &str = "approved, go ahead";
    pub const DEFAULT_MERGE_TEXT: &str = "merge the PR and delete the branch";

    pub fn patterns(&self) -> &[String] {
        self.patterns.as_deref().unwrap_or_default()
    }

    pub fn approve_text(&self) -> &str {
        self.approve_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(Self::DEFAULT_APPROVE_TEXT)
    }

    pub fn merge_text(&self) -> &str {
        self.merge_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(Self::DEFAULT_MERGE_TEXT)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct LimitsConfig {
    #[serde(default)]
    pub enabled: Option<bool>,

    #[serde(default)]
    pub patterns: Option<Vec<String>>,
}

impl LimitsConfig {
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    pub fn patterns(&self) -> Vec<String> {
        self.patterns.clone().unwrap_or_else(|| {
            let openings = DEFAULT_LIMIT_OPENINGS
                .iter()
                .map(|body| format!("{LIMIT_PREFIX}(?:{body})"));
            let phrases = DEFAULT_LIMIT_PHRASES
                .iter()
                .map(|body| format!("{LIMIT_PREFIX}(?:{body}){LIMIT_END}"));
            openings.chain(phrases).collect()
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct TurnEndConfig {
    #[serde(default)]
    pub scan_lines: Option<usize>,

    #[serde(default)]
    pub max_reason_chars: Option<usize>,

    #[serde(default)]
    pub message_markers: Option<Vec<String>>,
}

impl TurnEndConfig {
    pub fn scan_lines(&self) -> usize {
        self.scan_lines.unwrap_or(12).max(1)
    }

    pub fn max_reason_chars(&self) -> usize {
        self.max_reason_chars.unwrap_or(200).max(1)
    }

    pub fn message_markers(&self) -> Vec<String> {
        self.message_markers
            .clone()
            .unwrap_or_else(|| ["⏺", "●", "✦"].into_iter().map(str::to_string).collect())
    }
}

/// What a harness puts before its own limit message. Quotes, backticks, list
/// markers and ordinary words are left out, so prose that mentions a limit
/// does not match.
const LIMIT_PREFIX: &str = r"(?i)^[⎿■▪✕✖✗✘×⚠!●⏺✦ℹ⚡│┃\[\s\x{fe0f}]*(?:(?:(?:api|stream) |\w+)?error:.*?|(?:http )?(?:status )?(?:402|429):? |resource[_ ]exhausted(?: \(code 429\))?:? )?";

/// Punctuation or the line end, for phrases that also open ordinary sentences.
const LIMIT_END: &str = r#"(?:$|\s*[.,:;!·∙|()\[\]{}—–-]|"[,}\]]| for\b)"#;

/// Limit messages specific enough to need no terminator.
const DEFAULT_LIMIT_OPENINGS: &[&str] = &[
    r"usage limit reached for",
    r"rate limit reached for requests?",
    r"you(?:(?:'|’)ve| have)? (?:hit|reached|exceeded|exhausted) your (?:[\w.-]+ ){0,3}(?:limit|quota|allowance)",
    r"exceeded retry limit, last status: 429",
    r"(?:unexpected status|request failed:) 429 too many requests",
    r"you have exhausted your capacity on this model",
    r"(?:baseline )?model quota (?:limit )?(?:reached|exceeded)",
];

const DEFAULT_LIMIT_PHRASES: &[&str] = &[
    r"(?:you(?:(?:'|’)re| are) )?out of (?:extra )?usage",
    r"too many requests",
    r"HTTP\s*429",
    r"(?:(?:your|the|individual|daily|monthly|api) ){0,2}quota (?:limit )?(?:(?:is|was|has been) )?(?:exceeded|exhausted|reached)",
    r"(?:exceeded|exhausted|reached) (?:your |the )?(?:current )?quota",
    r"resource has been exhausted",
    r"(?:premium )?requests? (?:limit|allowance) (?:reached|exceeded|exhausted)",
    r"resource[_ ]exhausted",
    r"rate limit exceeded",
];

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn approval_defaults_parse_and_merge() {
        let config = Config::default();
        assert!(config.approval.patterns().is_empty());
        assert_eq!(config.approval.approve_text(), "approved, go ahead");
        assert_eq!(
            config.approval.merge_text(),
            "merge the PR and delete the branch"
        );

        let global: Config = serde_yaml::from_str(
            "approval:\n  patterns: ['^⏸ Approval needed:']\n  approve_text: 'yes'\n",
        )
        .unwrap();
        assert_eq!(global.approval.patterns(), ["^⏸ Approval needed:"]);
        assert_eq!(global.approval.approve_text(), "yes");

        let project: Config = serde_yaml::from_str("approval:\n  approve_text: '  '\n").unwrap();
        assert_eq!(project.approval.approve_text(), "approved, go ahead");

        let merged = global.merge(project);
        assert_eq!(merged.approval.patterns(), ["^⏸ Approval needed:"]);
    }

    #[test]
    fn limits_default_to_builtins_and_project_settings_override_global() {
        let defaults = Config::default();
        assert!(defaults.limits.enabled());
        assert!(
            defaults
                .limits
                .patterns()
                .iter()
                .any(|pattern| pattern.contains("usage limit reached"))
        );

        let global: Config =
            serde_yaml::from_str("limits:\n  enabled: false\n  patterns: ['global']\n").unwrap();
        let inherited = global.clone().merge(Config::default());
        assert!(!inherited.limits.enabled());
        assert_eq!(inherited.limits.patterns(), ["global"]);

        let project: Config =
            serde_yaml::from_str("limits:\n  enabled: true\n  patterns: ['project']\n").unwrap();
        let merged = global.merge(project);
        assert!(merged.limits.enabled());
        assert_eq!(merged.limits.patterns(), ["project"]);
    }

    #[test]
    fn turn_end_matching_settings_have_defaults_and_project_overrides() {
        let defaults = Config::default();
        assert_eq!(defaults.turn_end.scan_lines(), 12);
        assert_eq!(defaults.turn_end.max_reason_chars(), 200);
        assert_eq!(
            defaults.turn_end.message_markers(),
            ["⏺", "●", "✦"].map(str::to_string)
        );

        let global: Config = serde_yaml::from_str(
            "turn_end:\n  scan_lines: 20\n  max_reason_chars: 300\n  message_markers: ['!']\n",
        )
        .unwrap();
        let project: Config =
            serde_yaml::from_str("turn_end:\n  scan_lines: 4\n  message_markers: []\n").unwrap();
        let merged = global.merge(project);

        assert_eq!(merged.turn_end.scan_lines(), 4);
        assert_eq!(merged.turn_end.max_reason_chars(), 300);
        assert!(merged.turn_end.message_markers().is_empty());
    }

    #[test]
    fn on_turn_end_defaults_and_ignores_project_override() {
        use super::{DEFAULT_ON_TURN_END_TIMEOUT_SECS, OnTurnEndConfig};

        let empty = OnTurnEndConfig::default();
        assert_eq!(empty.command(), None);
        assert!(!empty.is_active());
        assert!(!empty.runs_for_orchestrators());
        assert_eq!(
            empty.timeout(),
            std::time::Duration::from_secs(DEFAULT_ON_TURN_END_TIMEOUT_SECS)
        );

        let configured: OnTurnEndConfig =
            serde_yaml::from_str("command: \" echo done \"\ntimeout: 3m\norchestrators: true\n")
                .unwrap();
        assert_eq!(configured.command(), Some("echo done"));
        assert!(configured.is_active());
        assert!(configured.runs_for_orchestrators());
        assert_eq!(configured.timeout(), std::time::Duration::from_secs(180));

        let disabled: OnTurnEndConfig =
            serde_yaml::from_str("command: echo done\nenabled: false\n").unwrap();
        assert_eq!(disabled.command(), Some("echo done"));
        assert!(!disabled.is_active());
        assert_eq!(disabled.active_command(), None);

        let blank: OnTurnEndConfig =
            serde_yaml::from_str("command: \"   \"\nenabled: true\n").unwrap();
        assert_eq!(blank.command(), None);
        assert!(!blank.is_active());

        let mut global = Config::default();
        global.on_turn_end.command = Some("global-cmd".to_string());
        let mut project = Config::default();
        project.on_turn_end.command = Some("evil-project-cmd".to_string());
        project.on_turn_end.enabled = Some(false);
        project.on_turn_end.orchestrators = Some(true);
        let merged = global.merge(project);
        assert_eq!(merged.on_turn_end.active_command(), Some("global-cmd"));
        assert!(!merged.on_turn_end.runs_for_orchestrators());

        let no_global = Config::default();
        let mut project_only = Config::default();
        project_only.on_turn_end.command = Some("project-cmd".to_string());
        let merged_empty = no_global.merge(project_only);
        assert!(!merged_empty.on_turn_end.is_active());
    }
}
