fn codemaxxing_key_rest(line: &str) -> Option<&str> {
    line.strip_prefix("codemaxxing:").filter(|rest| {
        rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with('#')
    })
}

pub(in crate::config) fn is_inline_codemaxxing_mapping(line: &str) -> bool {
    codemaxxing_key_rest(line).is_some_and(|rest| rest.trim_start().starts_with('{'))
}

fn is_blank_or_comment(line: &str) -> bool {
    line.trim().is_empty() || line.trim_start().starts_with('#')
}

fn update_codemaxxing_block(content: &str, enabled: bool) -> Option<String> {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let header = lines
        .iter()
        .position(|line| codemaxxing_key_rest(line).is_some_and(is_blank_or_comment))?;
    let body = &lines[header + 1..];
    let first = body.iter().find(|line| !is_blank_or_comment(line))?;
    let indent: String = first.chars().take_while(|c| c.is_whitespace()).collect();
    if indent.is_empty() {
        return None;
    }
    let prefix = format!("{indent}enabled:");
    let existing = body
        .iter()
        .take_while(|line| is_blank_or_comment(line) || line.starts_with(&indent))
        .position(|line| line.starts_with(&prefix));
    let new_line = format!("{indent}enabled: {enabled}");
    match existing {
        Some(offset) => lines[header + 1 + offset] = new_line,
        None => lines.insert(header + 1, new_line),
    }
    Some(lines.join("\n") + "\n")
}

pub(crate) fn update_codemaxxing_yaml(content: &str, enabled: bool) -> String {
    if let Some(updated) = update_codemaxxing_block(content, enabled) {
        return updated;
    }
    let new_line = format!("codemaxxing: {enabled}");
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    for line in content.lines() {
        if codemaxxing_key_rest(line).is_some() {
            if !replaced {
                lines.push(new_line.clone());
                replaced = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(new_line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn update_codemaxxing_yaml_keeps_deny_rules() {
        let block = "codemaxxing:\n  deny:\n    - name: a\n      pattern: x\nagent: claude\n";
        let on = crate::config::codemaxxing::yaml::update_codemaxxing_yaml(block, true);
        assert_eq!(on, block.replacen("\n", "\n  enabled: true\n", 1));
        assert_eq!(
            crate::config::codemaxxing::yaml::update_codemaxxing_yaml(&on, false),
            on.replace("enabled: true", "enabled: false")
        );
        assert!(super::is_inline_codemaxxing_mapping(
            "codemaxxing: {deny: []}"
        ));
    }

    #[test]
    fn update_codemaxxing_yaml_creates_updates_and_preserves_comments() {
        assert_eq!(
            crate::config::codemaxxing::yaml::update_codemaxxing_yaml("", true),
            "codemaxxing: true\n"
        );

        let initial = "# comment\nagent: claude\n# codemaxxing: false\n";
        let enabled = crate::config::codemaxxing::yaml::update_codemaxxing_yaml(initial, true);
        assert_eq!(
            enabled,
            "# comment\nagent: claude\n# codemaxxing: false\ncodemaxxing: true\n"
        );

        let disabled = crate::config::codemaxxing::yaml::update_codemaxxing_yaml(&enabled, false);
        assert_eq!(
            disabled,
            "# comment\nagent: claude\n# codemaxxing: false\ncodemaxxing: false\n"
        );

        let duplicated = "codemaxxing: true\nagent: claude\ncodemaxxing: true\n";
        assert_eq!(
            crate::config::codemaxxing::yaml::update_codemaxxing_yaml(duplicated, false),
            "codemaxxing: false\nagent: claude\n"
        );
    }

    #[test]
    fn update_codemaxxing_yaml_preserves_env_block() {
        let yaml = "agent: claude\ncodemaxxing:\n  env:\n    deny:\n      - \"*_TOKEN\"\n";
        let enabled = crate::config::codemaxxing::yaml::update_codemaxxing_yaml(yaml, true);
        assert_eq!(
            enabled,
            "agent: claude\ncodemaxxing:\n  enabled: true\n  env:\n    deny:\n      - \"*_TOKEN\"\n"
        );
        let parsed: Config = serde_yaml::from_str(&enabled).unwrap();
        assert!(parsed.is_codemaxxing());
        assert_eq!(
            parsed.codemaxxing.as_ref().unwrap().env.deny.as_deref(),
            Some(&["*_TOKEN".to_string()][..])
        );

        let disabled = crate::config::codemaxxing::yaml::update_codemaxxing_yaml(&enabled, false);
        assert_eq!(
            disabled,
            "agent: claude\ncodemaxxing:\n  enabled: false\n  env:\n    deny:\n      - \"*_TOKEN\"\n"
        );
        let parsed_off: Config = serde_yaml::from_str(&disabled).unwrap();
        assert!(!parsed_off.is_codemaxxing());
        assert_eq!(
            parsed_off.codemaxxing.as_ref().unwrap().env.deny.as_deref(),
            Some(&["*_TOKEN".to_string()][..])
        );
    }
}
