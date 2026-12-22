use anyhow::{Result, bail};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedAgentMeta {
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunMetaOverrides {
    pub agent: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub run_id: Option<String>,
    pub parent_run_id: Option<String>,
}

impl RunMetaOverrides {
    pub fn from_pairs(pairs: &[String]) -> Result<Self> {
        let mut overrides = Self::default();
        for pair in pairs {
            overrides.apply_pair(pair)?;
        }
        Ok(overrides)
    }

    fn apply_pair(&mut self, raw: &str) -> Result<()> {
        let Some((key, value)) = raw.split_once('=') else {
            bail!("Invalid --meta value '{raw}': expected KEY=VALUE");
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if value.is_empty() {
            bail!("Invalid --meta value '{raw}': value cannot be empty");
        }
        match key.as_str() {
            "agent" => self.agent = Some(value.to_string()),
            "harness" => {
                self.harness =
                    Some(normalize_harness(value).unwrap_or_else(|| value.to_ascii_lowercase()));
            }
            "model" => self.model = Some(value.to_string()),
            "effort" => self.effort = Some(value.to_string()),
            "run_id" if is_run_id(value) => self.run_id = Some(value.to_string()),
            "run_id" => bail!(
                "Invalid --meta run_id '{value}': expected <lowercase hex unix seconds>-<16 lowercase hex digits>"
            ),
            "parent_run_id" => self.parent_run_id = Some(value.to_string()),
            _ => bail!(
                "Unknown --meta key '{key}': expected agent, harness, model, effort, run_id, or parent_run_id"
            ),
        }
        Ok(())
    }
}

fn is_run_id(value: &str) -> bool {
    let is_lower_hex = |part: &str| {
        !part.is_empty() && part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    value.split_once('-').is_some_and(|(seconds, random)| {
        is_lower_hex(seconds) && random.len() == 16 && is_lower_hex(random)
    })
}

pub fn normalize_harness(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stem = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let canonical = match stem.as_str() {
        "claude" | "claude-code" => "claude-code",
        "agy" | "antigravity" => "agy",
        "opencode" => "opencode",
        "copilot" | "github-copilot" => "copilot",
        "codex" => "codex",
        "gemini" => "gemini",
        "pi" => "pi",
        "omp" => "omp",
        "kiro" | "kiro-cli" => "kiro-cli",
        "vibe" => "vibe",
        "grok" => "grok",
        _ => return None,
    };
    Some(canonical.to_string())
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

fn tokenize_command(command: &str) -> Vec<String> {
    shlex::split(command)
        .unwrap_or_else(|| command.split_whitespace().map(str::to_string).collect())
}

fn strip_command_prefixes(tokens: &[String]) -> &[String] {
    let mut start = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if is_env_assignment(token) || token == "env" {
            start = index + 1;
            continue;
        }
        break;
    }
    &tokens[start..]
}

fn resolve_command_harness(tokens: &[String]) -> (Option<String>, usize) {
    let Some(first) = tokens.first() else {
        return (None, 0);
    };
    let stem = std::path::Path::new(first)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(first)
        .to_ascii_lowercase();
    if stem == "gh" && tokens.get(1).is_some_and(|arg| arg == "copilot") {
        return (Some("copilot".to_string()), 2);
    }
    (normalize_harness(&stem), 1)
}

#[derive(Clone, Copy)]
enum PendingFlag {
    None,
    Model,
    Effort,
    Config,
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_config_effort(value: &str) -> Option<String> {
    value
        .strip_prefix("model_reasoning_effort=")
        .or_else(|| value.strip_prefix("reasoning_effort="))
        .and_then(non_empty)
}

pub fn parse_agent_command(command: &str) -> ParsedAgentMeta {
    let tokens = tokenize_command(command);
    let rest = strip_command_prefixes(&tokens);
    let (harness, arg_offset) = resolve_command_harness(rest);
    if harness.is_none() {
        return ParsedAgentMeta::default();
    }

    let mut meta = ParsedAgentMeta {
        harness,
        ..Default::default()
    };
    let mut pending = PendingFlag::None;

    for token in &rest[arg_offset..] {
        match pending {
            PendingFlag::Model => {
                meta.model = non_empty(token);
                pending = PendingFlag::None;
                continue;
            }
            PendingFlag::Effort => {
                meta.effort = non_empty(token);
                pending = PendingFlag::None;
                continue;
            }
            PendingFlag::Config => {
                if let Some(effort) = extract_config_effort(token) {
                    meta.effort = Some(effort);
                }
                pending = PendingFlag::None;
                continue;
            }
            PendingFlag::None => {}
        }

        if token == "--" {
            break;
        }
        pending = parse_flag_token(token, &mut meta);
    }

    meta
}

fn parse_flag_token(token: &str, meta: &mut ParsedAgentMeta) -> PendingFlag {
    if token == "--model" || token == "-m" {
        return PendingFlag::Model;
    }
    if let Some(val) = token
        .strip_prefix("--model=")
        .or_else(|| token.strip_prefix("-m="))
    {
        meta.model = non_empty(val);
        return PendingFlag::None;
    }
    if token == "--effort" || token == "--reasoning-effort" {
        return PendingFlag::Effort;
    }
    if let Some(val) = token
        .strip_prefix("--effort=")
        .or_else(|| token.strip_prefix("--reasoning-effort="))
    {
        meta.effort = non_empty(val);
        return PendingFlag::None;
    }
    if token == "-c" || token == "--config" {
        return PendingFlag::Config;
    }
    if let Some(val) = token
        .strip_prefix("--config=")
        .or_else(|| token.strip_prefix("-c="))
        && let Some(effort) = extract_config_effort(val)
    {
        meta.effort = Some(effort);
    }
    PendingFlag::None
}

fn is_known_effort_level(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

pub fn parse_label_meta(label: &str) -> ParsedAgentMeta {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return ParsedAgentMeta::default();
    }

    if let Some((left, right)) = trimmed.split_once('·') {
        let agent = non_empty(left);
        let (model, effort) = parse_label_model_effort(right);
        return ParsedAgentMeta {
            harness: None,
            model,
            effort,
            agent,
        };
    }

    if !trimmed.chars().any(char::is_whitespace) {
        return ParsedAgentMeta {
            agent: Some(trimmed.to_string()),
            ..Default::default()
        };
    }

    ParsedAgentMeta::default()
}

pub fn parse_label_model_effort(rhs: &str) -> (Option<String>, Option<String>) {
    let trimmed = rhs.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if let Some((model, effort)) = trimmed.rsplit_once('/')
        && is_known_effort_level(effort.trim())
    {
        return (non_empty(model), non_empty(effort));
    }
    (Some(trimmed.to_string()), None)
}

pub fn resolve_run_meta(
    agent_command: Option<&str>,
    label: Option<&str>,
    overrides: &RunMetaOverrides,
) -> ParsedAgentMeta {
    let from_cmd = agent_command.map(parse_agent_command).unwrap_or_default();
    let from_label = label.map(parse_label_meta).unwrap_or_default();

    ParsedAgentMeta {
        harness: overrides
            .harness
            .clone()
            .or(from_cmd.harness)
            .or(from_label.harness),
        model: overrides
            .model
            .clone()
            .or(from_cmd.model)
            .or(from_label.model),
        effort: overrides
            .effort
            .clone()
            .or(from_cmd.effort)
            .or(from_label.effort),
        agent: overrides.agent.clone().or(from_label.agent),
    }
}

pub fn parse_iso8601_secs(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (date_part, rest) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let (year, month, day) = parse_ymd(date_part)?;
    let (time_part, offset_secs) = split_timezone(rest)?;
    let (hour, minute, second) = parse_hms(time_part)?;

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(offset_secs)?;
    u64::try_from(secs).ok()
}

fn parse_ymd(date: &str) -> Option<(i64, u32, u32)> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if !(1..=max_day).contains(&day) {
        return None;
    }
    Some((year, month, day))
}

fn split_timezone(time_and_tz: &str) -> Option<(&str, i64)> {
    if let Some(time) = time_and_tz
        .strip_suffix('Z')
        .or_else(|| time_and_tz.strip_suffix('z'))
    {
        return Some((time, 0));
    }
    let tz_pos = time_and_tz.rfind(['+', '-'])?;
    let (time, tz) = time_and_tz.split_at(tz_pos);
    let sign: i64 = if tz.starts_with('-') { -1 } else { 1 };
    let digits = &tz[1..];
    let (hours_str, mins_str) = digits.split_once(':')?;
    if hours_str.len() != 2 || mins_str.len() != 2 {
        return None;
    }
    let hours: i64 = hours_str.parse().ok()?;
    let mins: i64 = mins_str.parse().ok()?;
    if !(0..=23).contains(&hours) || !(0..=59).contains(&mins) {
        return None;
    }
    Some((time, sign * (hours * 3_600 + mins * 60)))
}

fn parse_hms(time: &str) -> Option<(u32, u32, u32)> {
    let whole = time.split('.').next()?;
    let mut parts = whole.split(':');
    let hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next()?.parse().ok()?;
    let second: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some((hour, minute, second.min(59)))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_harness_commands_and_flags() {
        assert_eq!(
            parse_agent_command("claude --model sonnet --effort medium"),
            ParsedAgentMeta {
                harness: Some("claude-code".into()),
                model: Some("sonnet".into()),
                effort: Some("medium".into()),
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("/usr/local/bin/agy --model gemini-4-neon-medium"),
            ParsedAgentMeta {
                harness: Some("agy".into()),
                model: Some("gemini-4-neon-medium".into()),
                effort: None,
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("opencode -m zai-coding-plan/glm-5.4"),
            ParsedAgentMeta {
                harness: Some("opencode".into()),
                model: Some("zai-coding-plan/glm-5.4".into()),
                effort: None,
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("opencode --model=zai-coding-plan/glm-5.4"),
            ParsedAgentMeta {
                harness: Some("opencode".into()),
                model: Some("zai-coding-plan/glm-5.4".into()),
                effort: None,
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("copilot --model auto --reasoning-effort high"),
            ParsedAgentMeta {
                harness: Some("copilot".into()),
                model: Some("auto".into()),
                effort: Some("high".into()),
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("codex -m o3 -c model_reasoning_effort=high"),
            ParsedAgentMeta {
                harness: Some("codex".into()),
                model: Some("o3".into()),
                effort: Some("high".into()),
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("FOO=1 env BAR=2 gemini --model=gemini-2.5-pro -- --model ignored"),
            ParsedAgentMeta {
                harness: Some("gemini".into()),
                model: Some("gemini-2.5-pro".into()),
                effort: None,
                agent: None,
            }
        );

        assert_eq!(
            parse_agent_command("vim --model foo"),
            ParsedAgentMeta::default()
        );
    }

    #[test]
    fn parses_agent_model_and_effort_from_fleet_labels() {
        assert_eq!(
            parse_label_meta("developer · sonnet/medium"),
            ParsedAgentMeta {
                harness: None,
                model: Some("sonnet".into()),
                effort: Some("medium".into()),
                agent: Some("developer".into()),
            }
        );

        assert_eq!(
            parse_label_meta("reviewer · zai-coding-plan/glm-5.4"),
            ParsedAgentMeta {
                harness: None,
                model: Some("zai-coding-plan/glm-5.4".into()),
                effort: None,
                agent: Some("reviewer".into()),
            }
        );

        assert_eq!(
            parse_label_meta("reviewer"),
            ParsedAgentMeta {
                harness: None,
                model: None,
                effort: None,
                agent: Some("reviewer".into()),
            }
        );

        assert_eq!(
            parse_label_meta("free form note with spaces"),
            ParsedAgentMeta::default()
        );
    }

    #[test]
    fn resolves_overrides_over_command_and_label() {
        let overrides =
            RunMetaOverrides::from_pairs(&["agent=tech-lead".into(), "effort=high".into()])
                .unwrap();
        let meta = resolve_run_meta(
            Some("claude --model sonnet --effort low"),
            Some("developer · opus/medium"),
            &overrides,
        );
        assert_eq!(meta.harness.as_deref(), Some("claude-code"));
        assert_eq!(meta.model.as_deref(), Some("sonnet"));
        assert_eq!(meta.effort.as_deref(), Some("high"));
        assert_eq!(meta.agent.as_deref(), Some("tech-lead"));
    }

    #[test]
    fn rejects_invalid_meta_pairs() {
        assert!(RunMetaOverrides::from_pairs(&["invalid".into()]).is_err());
        assert!(RunMetaOverrides::from_pairs(&["unknown=val".into()]).is_err());
        assert!(RunMetaOverrides::from_pairs(&["agent= ".into()]).is_err());
    }

    #[test]
    fn accepts_run_id_and_parent_run_id() {
        let overrides = RunMetaOverrides::from_pairs(&[
            "run_id=6750c2a1-0123456789abcdef".into(),
            "parent_run_id=parent-7".into(),
        ])
        .unwrap();
        assert_eq!(
            overrides.run_id.as_deref(),
            Some("6750c2a1-0123456789abcdef")
        );
        assert_eq!(overrides.parent_run_id.as_deref(), Some("parent-7"));
    }

    #[test]
    fn rejects_malformed_run_ids() {
        let malformed = [
            "run-1",
            "6750c2a1",
            "-0123456789abcdef",
            "6750c2a1-0123456789abcde",
            "6750c2a1-0123456789abcdef0",
            "6750C2A1-0123456789abcdef",
            "6750c2a1-0123456789abcdeg",
        ];
        assert!(malformed.iter().all(|id| {
            RunMetaOverrides::from_pairs(&[format!("run_id={id}")])
                .is_err_and(|error| error.to_string().contains("run_id"))
        }));
    }

    #[test]
    fn unknown_key_error_lists_accepted_keys() {
        let error = RunMetaOverrides::from_pairs(&["colour=red".into()])
            .unwrap_err()
            .to_string();
        assert!(error.contains("run_id") && error.contains("parent_run_id"));
    }

    #[test]
    fn parses_iso8601_timestamps_with_zones_and_fractions() {
        assert_eq!(parse_iso8601_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_secs("2026-12-12T18:55:00.123Z"),
            Some(1_797_101_700)
        );
        assert_eq!(
            parse_iso8601_secs("2026-12-12T13:55:00-05:00"),
            Some(1_797_101_700)
        );
        assert_eq!(
            parse_iso8601_secs("2026-12-12T20:55:00+02:00"),
            Some(1_797_101_700)
        );
        assert_eq!(parse_iso8601_secs("not-a-timestamp"), None);
        assert_eq!(parse_iso8601_secs("2026-02-30T00:00:00Z"), None);
    }
}
