use crate::command::foreman_window::RunWindow;
use crate::command::foreman_window::parse_clock;
use crate::config::durations::deserialize_stale_after;
use serde::Deserialize;
use serde::Serialize;
use std::num::NonZeroU32;

pub const DEFAULT_FOREMAN_CYCLE_INTERVAL_SECS: u64 = 10 * 60;

pub const DEFAULT_FOREMAN_WATCHDOG_INTERVAL_SECS: u64 = 5 * 60;

pub const DEFAULT_FOREMAN_BOUNDARY_POLL_SECS: u64 = 1;

pub const DEFAULT_FOREMAN_HANDOVER_TIMEOUT_SECS: u64 = 10;

pub const DEFAULT_FOREMAN_MAX_ORCHESTRATORS: usize = 1;

pub const DEFAULT_FOREMAN_IDLE_AFTER_SECS: u64 = 30 * 60;

pub const DEFAULT_FOREMAN_DIGEST_AT: &str = "07:30";

pub const DEFAULT_FOREMAN_POLICY_COMMAND: &str = "fleet-route foreman-cycle";

pub const DEFAULT_FOREMAN_POLICY_TIMEOUT_SECS: u64 = 5 * 60;

pub const DEFAULT_FOREMAN_BREAKER_MAX_ATTEMPTS: u32 = 2;

pub const DEFAULT_FOREMAN_BREAKER_LOOP_FAILURES: u32 = 3;

pub const DEFAULT_FOREMAN_THRASH_SAME_OUTPUT: u32 = 3;

pub const DEFAULT_FOREMAN_THRASH_CYCLES_WITHOUT_MERGE: u32 = 12;

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct BreakerConfig {
    #[serde(default)]
    pub max_attempts: Option<NonZeroU32>,

    #[serde(default)]
    pub loop_failures: Option<NonZeroU32>,
}

impl BreakerConfig {
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
            .map_or(DEFAULT_FOREMAN_BREAKER_MAX_ATTEMPTS, NonZeroU32::get)
    }

    pub fn loop_failures(&self) -> u32 {
        self.loop_failures
            .map_or(DEFAULT_FOREMAN_BREAKER_LOOP_FAILURES, NonZeroU32::get)
    }

    pub(super) fn tightened_by(&self, project: &Self) -> Self {
        let lower = |global: u32, project: Option<NonZeroU32>| {
            NonZeroU32::new(project.map_or(global, |value| value.get().min(global)))
        };
        Self {
            max_attempts: lower(self.max_attempts(), project.max_attempts),
            loop_failures: lower(self.loop_failures(), project.loop_failures),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq)]
pub struct ThrashConfig {
    #[serde(default)]
    pub same_output: Option<NonZeroU32>,

    #[serde(default)]
    pub cycles_without_merge: Option<NonZeroU32>,

    #[serde(default, deserialize_with = "deserialize_positive_f64")]
    pub max_quota_per_merge: Option<f64>,
}

fn deserialize_positive_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<f64>::deserialize(deserializer)?;
    match value {
        Some(n) if !n.is_finite() || n <= 0.0 => Err(serde::de::Error::custom(
            "foreman.thrash.max_quota_per_merge must be a positive finite number",
        )),
        other => Ok(other),
    }
}

impl ThrashConfig {
    pub fn same_output(&self) -> u32 {
        self.same_output
            .map_or(DEFAULT_FOREMAN_THRASH_SAME_OUTPUT, NonZeroU32::get)
    }

    pub fn cycles_without_merge(&self) -> u32 {
        self.cycles_without_merge
            .map_or(DEFAULT_FOREMAN_THRASH_CYCLES_WITHOUT_MERGE, NonZeroU32::get)
    }

    pub(super) fn tightened_by(&self, project: &Self) -> Self {
        let lower = |global: u32, project: Option<NonZeroU32>| {
            NonZeroU32::new(project.map_or(global, |value| value.get().min(global)))
        };
        let max_quota_per_merge = match (self.max_quota_per_merge, project.max_quota_per_merge) {
            (Some(global), Some(proj)) => Some(global.min(proj)),
            (global, proj) => global.or(proj),
        };
        Self {
            same_output: lower(self.same_output(), project.same_output),
            cycles_without_merge: lower(self.cycles_without_merge(), project.cycles_without_merge),
            max_quota_per_merge,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq)]
pub struct ForemanConfig {
    #[serde(
        default,
        rename = "cycle_interval",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub cycle_interval_secs: Option<u64>,

    #[serde(
        default,
        rename = "watchdog_interval",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub watchdog_interval_secs: Option<u64>,

    #[serde(
        default,
        rename = "boundary_poll",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub boundary_poll_secs: Option<u64>,

    #[serde(
        default,
        rename = "handover_timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub handover_timeout_secs: Option<u64>,

    #[serde(
        default,
        rename = "idle_after",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub idle_after_secs: Option<u64>,

    #[serde(default, deserialize_with = "deserialize_digest_at")]
    pub digest_at: Option<String>,

    #[serde(default)]
    pub window: Option<RunWindow>,

    #[serde(default)]
    pub max_orchestrators: Option<usize>,

    #[serde(default)]
    pub policy_command: Option<String>,

    #[serde(
        default,
        rename = "policy_timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub policy_timeout_secs: Option<u64>,

    #[serde(default)]
    pub breaker: BreakerConfig,

    #[serde(default)]
    pub thrash: ThrashConfig,
}

fn deserialize_digest_at<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    match value.as_deref().map(parse_clock) {
        Some(None) => Err(serde::de::Error::custom("foreman.digest_at must be HH:MM")),
        _ => Ok(value),
    }
}

impl ForemanConfig {
    pub fn digest_at(&self) -> time::Time {
        parse_clock(
            self.digest_at
                .as_deref()
                .unwrap_or(DEFAULT_FOREMAN_DIGEST_AT),
        )
        .unwrap_or(time::Time::MIDNIGHT)
    }

    pub fn window(&self) -> RunWindow {
        self.window.unwrap_or_default()
    }

    pub fn cycle_interval_secs(&self) -> u64 {
        self.cycle_interval_secs
            .unwrap_or(DEFAULT_FOREMAN_CYCLE_INTERVAL_SECS)
    }

    pub fn watchdog_interval_secs(&self) -> u64 {
        self.watchdog_interval_secs
            .unwrap_or(DEFAULT_FOREMAN_WATCHDOG_INTERVAL_SECS)
    }

    pub fn boundary_poll_secs(&self) -> u64 {
        self.boundary_poll_secs
            .unwrap_or(DEFAULT_FOREMAN_BOUNDARY_POLL_SECS)
    }

    pub fn idle_after(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.idle_after_secs
                .unwrap_or(DEFAULT_FOREMAN_IDLE_AFTER_SECS),
        )
    }

    pub fn max_orchestrators(&self) -> usize {
        self.max_orchestrators
            .unwrap_or(DEFAULT_FOREMAN_MAX_ORCHESTRATORS)
    }

    pub fn policy_command(&self) -> &str {
        self.policy_command
            .as_deref()
            .unwrap_or(DEFAULT_FOREMAN_POLICY_COMMAND)
    }

    pub fn policy_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.policy_timeout_secs
                .unwrap_or(DEFAULT_FOREMAN_POLICY_TIMEOUT_SECS),
        )
    }

    pub fn handover_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.handover_timeout_secs
                .unwrap_or(DEFAULT_FOREMAN_HANDOVER_TIMEOUT_SECS),
        )
    }
}

pub(super) fn deserialize_foreman_duration<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match deserialize_stale_after(deserializer)? {
        Some(0) => Err(serde::de::Error::custom(
            "foreman durations must be greater than zero",
        )),
        value => Ok(value),
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn foreman_cap_defaults_to_one_and_a_project_can_only_lower_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let cap = |global: &str, project: &str| {
            parse(global)
                .merge(parse(project))
                .foreman
                .max_orchestrators()
        };
        let three = "foreman:\n  max_orchestrators: 3";
        let five = "foreman:\n  max_orchestrators: 5";
        let dry = "foreman:\n  max_orchestrators: 0";

        assert_eq!(cap("{}", "{}"), 1);
        assert_eq!(cap(three, "{}"), 3);
        assert_eq!(cap("{}", five), 1);
        assert_eq!(cap(three, five), 3);
        assert_eq!(cap(three, dry), 0);
        assert_eq!(cap(dry, three), 0);
    }

    #[test]
    fn foreman_cycle_interval_defaults_to_ten_minutes_and_project_wins() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        assert_eq!(Config::default().foreman.cycle_interval_secs(), 600);

        assert_eq!(Config::default().foreman.boundary_poll_secs(), 1);
        assert_eq!(Config::default().foreman.idle_after().as_secs(), 30 * 60);
        assert_eq!(
            parse("foreman:\n  idle_after: 1h")
                .foreman
                .idle_after()
                .as_secs(),
            3600
        );
        assert_eq!(Config::default().foreman.handover_timeout().as_secs(), 10);

        let merged = parse("foreman:\n  cycle_interval: 1h\n  handover_timeout: 30s")
            .merge(parse("foreman:\n  cycle_interval: 90s\n  boundary_poll: 2"));

        assert_eq!(merged.foreman.cycle_interval_secs(), 90);
        assert_eq!(merged.foreman.boundary_poll_secs(), 2);
        assert_eq!(merged.foreman.handover_timeout().as_secs(), 30);
        assert!(serde_yaml::from_str::<Config>("foreman:\n  cycle_interval: 0").is_err());

        let policy = parse("foreman:\n  policy_command: mine").merge(parse(
            "foreman:\n  policy_command: theirs\n  policy_timeout: 1m",
        ));
        assert_eq!(policy.foreman.policy_command(), "mine");

        assert_eq!(Config::default().foreman.watchdog_interval_secs(), 300);
        assert_eq!(
            parse("foreman:\n  watchdog_interval: 15m")
                .foreman
                .watchdog_interval_secs(),
            900
        );
        let global_watchdog = parse("foreman:\n  watchdog_interval: 10m")
            .merge(parse("foreman:\n  watchdog_interval: 2m"));
        assert_eq!(global_watchdog.foreman.watchdog_interval_secs(), 600);
        assert!(serde_yaml::from_str::<Config>("foreman:\n  watchdog_interval: 0").is_err());
        assert_eq!(policy.foreman.policy_timeout().as_secs(), 60);
    }

    #[test]
    fn foreman_window_defaults_to_nights_and_only_the_global_config_sets_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let window = |global: &str, project: &str| {
            let merged = parse(global).merge(parse(project));
            merged.foreman.window().to_string()
        };
        let day = "foreman:\n  window: 09:00-17:00";
        let always = "foreman:\n  window: always";

        assert_eq!(window("{}", "{}"), "23:00-07:00");
        assert_eq!(window(day, always), "09:00-17:00");
        assert_eq!(window("{}", always), "23:00-07:00");
        let error = serde_yaml::from_str::<Config>("foreman:\n  window: nights").unwrap_err();
        assert!(error.to_string().contains("got 'nights'"), "{error}");
    }

    #[test]
    fn foreman_breaker_defaults_and_a_project_can_only_tighten_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let limits = |global: &str, project: &str| {
            let breaker = parse(global).merge(parse(project)).foreman.breaker;
            (breaker.max_attempts(), breaker.loop_failures())
        };
        let loose = "foreman:\n  breaker:\n    max_attempts: 5\n    loop_failures: 9";
        let tight = "foreman:\n  breaker:\n    max_attempts: 1\n    loop_failures: 2";

        assert_eq!(limits("{}", "{}"), (2, 3));
        assert_eq!(limits(loose, "{}"), (5, 9));
        assert_eq!(limits("{}", loose), (2, 3));
        assert_eq!(limits(loose, tight), (1, 2));
        let zero = "foreman:\n  breaker:\n    max_attempts: 0";
        assert!(serde_yaml::from_str::<Config>(zero).is_err());
    }

    #[test]
    fn foreman_thrash_defaults_and_a_project_can_only_tighten_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let limits = |global: &str, project: &str| {
            let thrash = parse(global).merge(parse(project)).foreman.thrash;
            (
                thrash.same_output(),
                thrash.cycles_without_merge(),
                thrash.max_quota_per_merge,
            )
        };
        let loose = "foreman:\n  thrash:\n    same_output: 5\n    cycles_without_merge: 20\n    max_quota_per_merge: 50.0";
        let tight = "foreman:\n  thrash:\n    same_output: 2\n    cycles_without_merge: 6\n    max_quota_per_merge: 15.0";

        assert_eq!(limits("{}", "{}"), (3, 12, None));
        assert_eq!(limits(loose, "{}"), (5, 20, Some(50.0)));
        assert_eq!(limits("{}", loose), (3, 12, Some(50.0)));
        assert_eq!(limits(loose, tight), (2, 6, Some(15.0)));
        assert_eq!(limits(tight, loose), (2, 6, Some(15.0)));
        assert!(serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    same_output: 0").is_err());
        assert!(
            serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    cycles_without_merge: 0")
                .is_err()
        );
        assert!(
            serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    max_quota_per_merge: 0")
                .is_err()
        );
        assert!(
            serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    max_quota_per_merge: -1.5")
                .is_err()
        );
    }

    #[test]
    fn foreman_digest_at_defaults_to_half_past_seven() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml);
        let at = |config: Config| config.foreman.digest_at().as_hms();
        assert_eq!(at(Config::default()), (7, 30, 0));

        let global = parse("foreman:\n  digest_at: '06:00'").unwrap();
        assert_eq!(
            at(global.merge(parse("foreman:\n  digest_at: '8:15'").unwrap())),
            (8, 15, 0)
        );
        assert!(parse("foreman:\n  digest_at: '25:00'").is_err());
        assert!(parse("foreman:\n  digest_at: soon").is_err());
    }
}
