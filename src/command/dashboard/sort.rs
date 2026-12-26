use crate::state::StateStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortMode {
    #[default]
    Priority,
    Project,
    Origin,
    Role,
    Model,
    Recency,
    Natural,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Priority => SortMode::Project,
            SortMode::Project => SortMode::Origin,
            SortMode::Origin => SortMode::Role,
            SortMode::Role => SortMode::Model,
            SortMode::Model => SortMode::Recency,
            SortMode::Recency => SortMode::Natural,
            SortMode::Natural => SortMode::Priority,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SortMode::Priority => "priority",
            SortMode::Project => "project",
            SortMode::Origin => "origin",
            SortMode::Role => "role",
            SortMode::Model => "model",
            SortMode::Recency => "recency",
            SortMode::Natural => "natural",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "project" => SortMode::Project,
            "origin" => SortMode::Origin,
            "role" => SortMode::Role,
            "model" => SortMode::Model,
            "recency" => SortMode::Recency,
            "natural" => SortMode::Natural,
            _ => SortMode::Priority,
        }
    }

    pub fn load_with_default(default: Self) -> Self {
        StateStore::new()
            .ok()
            .and_then(|store| store.load_settings().ok())
            .map(|s| Self::parse(&s.sort_mode))
            .unwrap_or(default)
    }

    pub fn save(&self) {
        if let Ok(store) = StateStore::new()
            && let Ok(mut settings) = store.load_settings()
        {
            settings.sort_mode = self.as_str().to_string();
            let _ = store.save_settings(&settings);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorktreeSortMode {
    #[default]
    Natural,
    Age,
}

impl WorktreeSortMode {
    pub fn next(self) -> Self {
        match self {
            WorktreeSortMode::Natural => WorktreeSortMode::Age,
            WorktreeSortMode::Age => WorktreeSortMode::Natural,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            WorktreeSortMode::Natural => "natural",
            WorktreeSortMode::Age => "age",
        }
    }

    fn as_str(&self) -> &'static str {
        self.label()
    }

    fn from_str(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "age" => WorktreeSortMode::Age,
            _ => WorktreeSortMode::Natural,
        }
    }

    pub fn load() -> Self {
        StateStore::new()
            .ok()
            .and_then(|store| store.load_settings().ok())
            .and_then(|s| s.worktree_sort_mode)
            .map(|s| Self::from_str(&s))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(store) = StateStore::new()
            && let Ok(mut settings) = store.load_settings()
        {
            settings.worktree_sort_mode = Some(self.as_str().to_string());
            let _ = store.save_settings(&settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SortMode;

    #[test]
    fn parse_known_modes() {
        assert_eq!(SortMode::parse("priority"), SortMode::Priority);
        assert_eq!(SortMode::parse("project"), SortMode::Project);
        assert_eq!(SortMode::parse("origin"), SortMode::Origin);
        assert_eq!(SortMode::parse("role"), SortMode::Role);
        assert_eq!(SortMode::parse("model"), SortMode::Model);
        assert_eq!(SortMode::parse("recency"), SortMode::Recency);
        assert_eq!(SortMode::parse("natural"), SortMode::Natural);
    }

    #[test]
    fn next_cycles_through_all_modes() {
        let mut mode = SortMode::Priority;
        let mut seen = vec![mode];
        for _ in 0..7 {
            mode = mode.next();
            seen.push(mode);
        }
        assert_eq!(
            seen,
            vec![
                SortMode::Priority,
                SortMode::Project,
                SortMode::Origin,
                SortMode::Role,
                SortMode::Model,
                SortMode::Recency,
                SortMode::Natural,
                SortMode::Priority,
            ]
        );
    }

    #[test]
    fn parse_is_case_insensitive_and_trims() {
        assert_eq!(SortMode::parse("  Recency "), SortMode::Recency);
    }

    #[test]
    fn parse_unknown_falls_back_to_priority() {
        assert_eq!(SortMode::parse(""), SortMode::Priority);
        assert_eq!(SortMode::parse("bogus"), SortMode::Priority);
    }
}
