use std::fmt;
use std::str::FromStr;

use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IssueRef {
    slug: String,
    number: u64,
}

impl IssueRef {
    pub fn url(&self) -> String {
        format!("https://github.com/{}/issues/{}", self.slug, self.number)
    }
}

impl fmt::Display for IssueRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.slug, self.number)
    }
}

impl FromStr for IssueRef {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let Some((slug, raw_number)) = value.split_once('#') else {
            bail!("Invalid issue '{value}': expected owner/repo#number");
        };
        let mut parts = slug.split('/');
        let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else {
            bail!("Invalid issue '{value}': expected owner/repo#number");
        };
        ensure!(
            is_slug_part(owner) && is_slug_part(repo),
            "Invalid issue '{value}': owner and repo may only contain letters, digits, '.', '_' and '-'"
        );
        ensure!(
            !raw_number.is_empty()
                && !raw_number.starts_with('0')
                && raw_number.bytes().all(|byte| byte.is_ascii_digit()),
            "Invalid issue '{value}': number must be a positive integer"
        );
        let number: u64 = raw_number
            .parse()
            .map_err(|_| anyhow!("Invalid issue '{value}': number is out of range"))?;
        Ok(Self {
            slug: format!(
                "{}/{}",
                owner.to_ascii_lowercase(),
                repo.to_ascii_lowercase()
            ),
            number,
        })
    }
}

fn is_slug_part(part: &str) -> bool {
    !part.is_empty()
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl Serialize for IssueRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for IssueRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lowercases_and_formats_issue_refs() {
        let issue: IssueRef = "Acme/My_App.1-2#42".parse().unwrap();
        assert_eq!(issue.to_string(), "acme/my_app.1-2#42");
        assert_eq!(issue, "acme/my_app.1-2#42".parse().unwrap());
        assert_eq!(
            serde_json::to_string(&issue).unwrap(),
            "\"acme/my_app.1-2#42\""
        );
        assert_eq!(
            serde_json::from_str::<IssueRef>("\"ACME/MY_APP.1-2#42\"").unwrap(),
            issue
        );
    }

    #[test]
    fn rejects_invalid_issue_refs() {
        [
            "",
            "acme/app",
            "acme/app#",
            "acme/app#0",
            "acme/app#01",
            "acme/app#-1",
            "acme/app#12a",
            "acme/app#12 ",
            " acme/app#12",
            "acme/app#12:extra",
            "acme#12",
            "a/b/c#12",
            "/app#12",
            "acme/#12",
            "acme/app$#12",
            "acme/a b#12",
            "acme/app#99999999999999999999999999",
        ]
        .into_iter()
        .for_each(|raw| assert!(raw.parse::<IssueRef>().is_err(), "accepted {raw:?}"));
    }
}
