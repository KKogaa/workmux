use crate::config::AgentIcons;
use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct TemplatesConfig {
    pub compact: Option<String>,
    pub tiles: Option<Vec<String>>,
    #[serde(alias = "top")]
    pub horizontal: Option<Vec<String>>,
    pub grouped: Option<GroupedTemplatesConfig>,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GroupedTemplatesConfig {
    pub compact: Option<String>,
    pub tiles: Option<Vec<String>>,
    pub header: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct HorizontalSidebarConfig {
    pub item_width: Option<u16>,
}

impl HorizontalSidebarConfig {
    pub fn item_width(&self) -> usize {
        self.item_width.unwrap_or(24).clamp(12, 80) as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarEnterAction {
    #[default]
    Focus,
    Select,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidebarView {
    pub name: String,
    #[serde(default)]
    pub sessions: Vec<String>,
    #[serde(default)]
    pub project_dirs: Vec<String>,
    #[serde(default)]
    pub other: bool,
}

pub fn validate_sidebar_views(views: &[SidebarView]) -> anyhow::Result<()> {
    let mut names = std::collections::HashSet::new();
    let mut other = false;
    for view in views {
        anyhow::ensure!(
            !view.name.trim().is_empty()
                && view.name == view.name.trim()
                && !view.name.chars().any(char::is_control)
                && view.name != "All"
                && names.insert(&view.name),
            "sidebar view names must be unique, nonempty, single-line, trimmed and not All"
        );
        let has_filters = !view.sessions.is_empty() || !view.project_dirs.is_empty();
        anyhow::ensure!(
            view.other != has_filters,
            "sidebar view {:?}: use filters or other: true, exclusively",
            view.name
        );
        anyhow::ensure!(
            !view.other || !other,
            "only one sidebar Other view is allowed"
        );
        other |= view.other;
        for dir in &view.project_dirs {
            anyhow::ensure!(
                crate::util::expand_tilde(dir).is_absolute(),
                "sidebar project_dirs must be absolute or start with ~/: {dir}"
            );
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct SidebarConfig {
    pub views: Option<Vec<SidebarView>>,
    pub position: Option<SidebarPosition>,

    pub width: Option<SidebarWidth>,

    pub height: Option<SidebarHeight>,

    pub layout: Option<String>,

    pub enter_action: Option<SidebarEnterAction>,

    #[serde(default)]
    pub horizontal: HorizontalSidebarConfig,

    pub templates: Option<TemplatesConfig>,

    pub git_status: Option<bool>,

    pub agent_icons: Option<AgentIcons>,

    pub sort: Option<SidebarSort>,

    pub group_by: Option<SidebarGroupBy>,

    pub dim_stale: Option<bool>,

    pub collapse_stale: Option<bool>,
}

impl SidebarConfig {
    pub fn enter_action(&self) -> SidebarEnterAction {
        self.enter_action.unwrap_or_default()
    }

    pub fn git_status(&self) -> bool {
        self.git_status.unwrap_or(true)
    }

    pub fn dim_stale(&self) -> bool {
        self.dim_stale.unwrap_or(true)
    }

    pub fn collapse_stale(&self) -> bool {
        self.collapse_stale.unwrap_or(true)
    }

    pub fn group_by(&self) -> Option<SidebarGroupBy> {
        match self.group_by? {
            SidebarGroupBy::None => None,
            mode => Some(mode),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarSort {
    #[default]
    Recency,
    Priority,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarGroupBy {
    #[serde(alias = "off")]
    None,
    Project,
    Session,
}

/// Sidebar pane position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarPosition {
    #[default]
    Left,
    Top,
}

/// Sidebar width: either absolute columns or a percentage of terminal width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarWidth {
    Absolute(u16),
    Percent(u16),
}

impl SidebarWidth {
    /// Resolve to an absolute column count given the terminal width.
    pub fn resolve(&self, terminal_width: u16) -> u16 {
        match self {
            SidebarWidth::Absolute(w) => *w,
            SidebarWidth::Percent(p) => {
                if terminal_width == 0 {
                    25
                } else {
                    terminal_width * p / 100
                }
            }
        }
    }
}

impl Serialize for SidebarWidth {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SidebarWidth::Absolute(w) => serializer.serialize_u16(*w),
            SidebarWidth::Percent(p) => serializer.serialize_str(&format!("{}%", p)),
        }
    }
}

macro_rules! impl_dimension_deserialize {
    ($name:ident, $dimension:literal, $expect:literal) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                use serde::de;

                struct Visitor;

                impl<'de> de::Visitor<'de> for Visitor {
                    type Value = $name;

                    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                        formatter.write_str($expect)
                    }

                    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                        Ok($name::Absolute(v as u16))
                    }

                    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                        if v < 0 {
                            return Err(de::Error::custom(concat!(
                                $dimension,
                                " cannot be negative"
                            )));
                        }
                        Ok($name::Absolute(v as u16))
                    }

                    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                        if let Some(pct) = v.strip_suffix('%') {
                            let p: u16 = pct
                                .trim()
                                .parse()
                                .map_err(|_| de::Error::custom("invalid percentage"))?;
                            if p == 0 || p > 100 {
                                return Err(de::Error::custom("percentage must be 1-100"));
                            }
                            Ok($name::Percent(p))
                        } else {
                            let val: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| de::Error::custom(concat!("invalid ", $dimension)))?;
                            Ok($name::Absolute(val))
                        }
                    }
                }

                deserializer.deserialize_any(Visitor)
            }
        }
    };
}

impl_dimension_deserialize!(
    SidebarWidth,
    "width",
    "a number (columns) or a string like \"15%\""
);

impl std::str::FromStr for SidebarWidth {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        parse_sidebar_dimension(value, "width").map(|value| match value {
            SidebarDimension::Absolute(value) => Self::Absolute(value),
            SidebarDimension::Percent(value) => Self::Percent(value),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarHeight {
    Absolute(u16),
    Percent(u16),
}

impl SidebarHeight {
    pub fn resolve(&self, terminal_height: u16) -> u16 {
        match self {
            SidebarHeight::Absolute(h) => *h,
            SidebarHeight::Percent(p) => terminal_height * p / 100,
        }
    }
}

impl Serialize for SidebarHeight {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SidebarHeight::Absolute(h) => serializer.serialize_u16(*h),
            SidebarHeight::Percent(p) => serializer.serialize_str(&format!("{}%", p)),
        }
    }
}

impl_dimension_deserialize!(
    SidebarHeight,
    "height",
    "a number (rows) or a string like \"10%\""
);

impl std::str::FromStr for SidebarHeight {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        parse_sidebar_dimension(value, "height").map(|value| match value {
            SidebarDimension::Absolute(value) => Self::Absolute(value),
            SidebarDimension::Percent(value) => Self::Percent(value),
        })
    }
}

fn parse_sidebar_dimension(value: &str, name: &str) -> Result<SidebarDimension, String> {
    if let Some(percent) = value.strip_suffix('%') {
        let percent = percent
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("invalid {name} percentage"))?;
        if percent == 0 || percent > 100 {
            return Err(format!("{name} percentage must be 1-100"));
        }
        Ok(SidebarDimension::Percent(percent))
    } else {
        let value = value
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("invalid {name}"))?;
        Ok(SidebarDimension::Absolute(value))
    }
}

enum SidebarDimension {
    Absolute(u16),
    Percent(u16),
}

pub(super) fn merge_sidebar_templates(
    global: Option<&TemplatesConfig>,
    project: Option<&TemplatesConfig>,
) -> Option<TemplatesConfig> {
    match (global, project) {
        (None, None) => None,
        (Some(g), None) => Some(g.clone()),
        (None, Some(p)) => Some(p.clone()),
        (Some(g), Some(p)) => Some(TemplatesConfig {
            compact: p.compact.clone().or_else(|| g.compact.clone()),
            tiles: p.tiles.clone().or_else(|| g.tiles.clone()),
            horizontal: p.horizontal.clone().or_else(|| g.horizontal.clone()),
            grouped: merge_grouped_templates(g.grouped.as_ref(), p.grouped.as_ref()),
        }),
    }
}

fn merge_grouped_templates(
    global: Option<&GroupedTemplatesConfig>,
    project: Option<&GroupedTemplatesConfig>,
) -> Option<GroupedTemplatesConfig> {
    match (global, project) {
        (None, None) => None,
        (Some(g), None) => Some(g.clone()),
        (None, Some(p)) => Some(p.clone()),
        (Some(g), Some(p)) => Some(GroupedTemplatesConfig {
            compact: p.compact.clone().or_else(|| g.compact.clone()),
            tiles: p.tiles.clone().or_else(|| g.tiles.clone()),
            header: p.header.clone().or_else(|| g.header.clone()),
        }),
    }
}

#[cfg(test)]
mod tests;
