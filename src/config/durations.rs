use serde::Deserialize;
use std::fmt;

pub const DEFAULT_STALE_AFTER_SECS: u64 = 60 * 60;

pub const DEFAULT_ORCHESTRATOR_PRUNE_AFTER_SECS: u64 = 60 * 60;

pub(crate) fn parse_duration_secs(value: &str) -> Result<u64, String> {
    let value = value.trim();
    let digit_count = value.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 {
        return Err("expected seconds or a duration such as 90m or 5h".to_string());
    }

    let amount = value[..digit_count]
        .parse::<u64>()
        .map_err(|_| "duration is too large".to_string())?;
    let multiplier = match value[digit_count..].trim().to_ascii_lowercase().as_str() {
        "" | "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return Err("duration unit must be s, m, h, or d".to_string()),
    };
    amount
        .checked_mul(multiplier)
        .ok_or_else(|| "duration is too large".to_string())
}

fn parse_prune_after(value: &str) -> Result<u64, String> {
    if value.trim().eq_ignore_ascii_case("off") {
        return Ok(0);
    }
    parse_duration_secs(value)
}

pub(super) fn deserialize_prune_after<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PruneAfter {
        Seconds(u64),
        Duration(String),
    }

    match Option::<PruneAfter>::deserialize(deserializer)? {
        None => Ok(None),
        Some(PruneAfter::Seconds(secs)) => Ok(Some(secs)),
        Some(PruneAfter::Duration(value)) => parse_prune_after(&value)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

pub(super) fn deserialize_stale_after<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct StaleAfterVisitor;

    impl<'de> serde::de::Visitor<'de> for StaleAfterVisitor {
        type Value = Option<u64>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("seconds as an integer or a duration such as 90m or 5h")
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(value))
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            u64::try_from(value)
                .map(Some)
                .map_err(|_| E::custom("stale_after cannot be negative"))
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            parse_duration_secs(value).map(Some).map_err(E::custom)
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            self.visit_str(&value)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }
    }

    deserializer.deserialize_any(StaleAfterVisitor)
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn stale_after_accepts_seconds_and_duration_strings() {
        assert_eq!(Config::default().stale_after_secs(), 60 * 60);
        for (raw, expected) in [
            ("stale_after: 900", 900),
            ("stale_after: 90s", 90),
            ("stale_after: 90m", 90 * 60),
            ("stale_after: 5h", 5 * 60 * 60),
            ("stale_after: 2d", 2 * 24 * 60 * 60),
        ] {
            let config: Config = serde_yaml::from_str(raw).unwrap();
            assert_eq!(config.stale_after_secs(), expected, "{raw}");
        }
    }

    #[test]
    fn stale_after_rejects_negative_invalid_and_overflow_values() {
        for raw in [
            "stale_after: -1",
            "stale_after: 1w",
            "stale_after: 18446744073709551615h",
        ] {
            assert!(serde_yaml::from_str::<Config>(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn stale_after_project_value_overrides_global_value() {
        let global: Config = serde_yaml::from_str("stale_after: 5h\n").unwrap();
        let project: Config = serde_yaml::from_str("stale_after: 90m\n").unwrap();
        assert_eq!(global.merge(project).stale_after_secs(), 90 * 60);

        let global: Config = serde_yaml::from_str("stale_after: 5h\n").unwrap();
        let project: Config = serde_yaml::from_str("{}\n").unwrap();
        assert_eq!(global.merge(project).stale_after_secs(), 5 * 60 * 60);
    }

    #[test]
    fn orchestrator_prune_after_parses_durations_and_off() {
        let cases = [
            ("1h", Some(3600)),
            ("30m", Some(1800)),
            ("90", Some(90)),
            ("off", None),
            ("\"0\"", None),
            ("0", None),
            ("~", Some(3600)),
        ];
        for (value, expected) in cases {
            let yaml = format!("orchestrator:\n  prune_after: {value}\n");
            let config: Config = serde_yaml::from_str(&yaml).unwrap();
            assert_eq!(config.orchestrator.prune_after(), expected, "{value}");
        }
    }

    #[test]
    fn orchestrator_prune_after_defaults_to_one_hour_and_rejects_invalid_values() {
        assert_eq!(Config::default().orchestrator.prune_after(), Some(3600));
        assert!(Config::default().orchestrator.is_empty());

        let set: Config = serde_yaml::from_str("orchestrator:\n  prune_after: off\n").unwrap();
        assert!(!set.orchestrator.is_empty());

        for value in ["soon", "-1", "5w"] {
            let yaml = format!("orchestrator:\n  prune_after: {value}\n");
            assert!(serde_yaml::from_str::<Config>(&yaml).is_err(), "{value}");
        }
    }
}
