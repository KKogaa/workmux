use crate::command::orchestrator::{OrchestratorSelection, is_command_on_path};
use crate::config::OrchestratorConfig;

const STANDARD_EFFORTS: [&str; 3] = ["low", "medium", "high"];

pub(crate) fn effort_choices(default_effort: &str) -> Vec<String> {
    let mut efforts: Vec<String> = STANDARD_EFFORTS.iter().map(|s| (*s).to_string()).collect();
    if !efforts.iter().any(|e| e == default_effort) {
        efforts.push(default_effort.to_string());
    }
    efforts
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerStep {
    Harness,
    Model,
    Effort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessOption {
    pub name: String,
    pub command: String,
    pub has_effort: bool,
    pub models: Vec<String>,
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerOutcome {
    Pending,
    Cancelled,
    Confirmed(OrchestratorSelection),
}

#[derive(Debug, Clone)]
pub struct OrchestratorPicker {
    pub step: PickerStep,
    pub harnesses: Vec<HarnessOption>,
    pub harness_cursor: usize,
    pub model_cursor: usize,
    pub model_input: String,
    pub efforts: Vec<String>,
    pub effort_cursor: usize,
    pub default_harness: String,
    pub default_model: Option<String>,
    pub codemaxxing: bool,
    pub codemaxxing_from_project: bool,
    pub error: Option<String>,
}

impl OrchestratorPicker {
    pub fn from_config(config: &OrchestratorConfig, project_codemaxxing: bool) -> Self {
        Self::from_config_with_probe(config, project_codemaxxing, is_command_on_path)
    }

    pub fn from_config_with_probe<F>(
        config: &OrchestratorConfig,
        project_codemaxxing: bool,
        mut probe: F,
    ) -> Self
    where
        F: FnMut(&str) -> bool,
    {
        let harnesses: Vec<HarnessOption> = config
            .resolved_harnesses()
            .into_iter()
            .map(|(name, cfg)| {
                let installed = probe(&cfg.command);
                HarnessOption {
                    name,
                    command: cfg.command,
                    has_effort: cfg.effort_flag.is_some(),
                    models: cfg.models,
                    installed,
                }
            })
            .collect();

        let default_harness = config.default_harness().to_string();
        let default_model = config.explicit_default_model().map(str::to_string);
        let default_effort = config.default_effort().to_string();

        let harness_cursor = harnesses
            .iter()
            .position(|h| h.name == default_harness)
            .unwrap_or(0);

        let efforts = effort_choices(&default_effort);
        let effort_cursor = efforts
            .iter()
            .position(|e| e == &default_effort)
            .unwrap_or(efforts.len().saturating_sub(1));

        let mut picker = Self {
            step: PickerStep::Harness,
            harnesses,
            harness_cursor,
            model_cursor: 0,
            model_input: String::new(),
            efforts,
            effort_cursor,
            default_harness,
            default_model,
            codemaxxing: project_codemaxxing,
            codemaxxing_from_project: true,
            error: None,
        };
        picker.reset_model_selection();
        picker
    }

    pub fn selected_harness(&self) -> Option<&HarnessOption> {
        self.harnesses.get(self.harness_cursor)
    }

    pub fn current_models(&self) -> &[String] {
        self.selected_harness()
            .map(|h| h.models.as_slice())
            .unwrap_or(&[])
    }

    pub fn selected_model_preview(&self) -> Option<&str> {
        let typed = self.model_input.trim();
        if !typed.is_empty() {
            return Some(typed);
        }
        self.current_models()
            .get(self.model_cursor)
            .map(String::as_str)
    }

    pub fn move_down(&mut self) {
        self.error = None;
        match self.step {
            PickerStep::Harness => {
                if !self.harnesses.is_empty() {
                    self.harness_cursor = (self.harness_cursor + 1) % self.harnesses.len();
                }
            }
            PickerStep::Model => {
                let len = self.current_models().len();
                if len > 0 {
                    self.model_input.clear();
                    self.model_cursor = (self.model_cursor + 1) % len;
                }
            }
            PickerStep::Effort => {
                if !self.efforts.is_empty() {
                    self.effort_cursor = (self.effort_cursor + 1) % self.efforts.len();
                }
            }
        }
    }

    pub fn move_up(&mut self) {
        self.error = None;
        match self.step {
            PickerStep::Harness => {
                if !self.harnesses.is_empty() {
                    self.harness_cursor = self
                        .harness_cursor
                        .checked_sub(1)
                        .unwrap_or(self.harnesses.len() - 1);
                }
            }
            PickerStep::Model => {
                let len = self.current_models().len();
                if len > 0 {
                    self.model_input.clear();
                    self.model_cursor = self.model_cursor.checked_sub(1).unwrap_or(len - 1);
                }
            }
            PickerStep::Effort => {
                if !self.efforts.is_empty() {
                    self.effort_cursor = self
                        .effort_cursor
                        .checked_sub(1)
                        .unwrap_or(self.efforts.len() - 1);
                }
            }
        }
    }

    pub fn push_char(&mut self, c: char) {
        if self.step == PickerStep::Model {
            self.error = None;
            self.model_input.push(c);
        }
    }

    pub fn pop_char(&mut self) {
        if self.step == PickerStep::Model {
            self.error = None;
            self.model_input.pop();
        }
    }

    pub fn toggle_codemaxxing(&mut self) {
        self.codemaxxing = !self.codemaxxing;
        self.codemaxxing_from_project = false;
    }

    pub fn cancel(&mut self) -> PickerOutcome {
        PickerOutcome::Cancelled
    }

    pub fn confirm(&mut self) -> PickerOutcome {
        self.error = None;
        match self.step {
            PickerStep::Harness => self.confirm_harness(),
            PickerStep::Model => self.confirm_model(),
            PickerStep::Effort => self.confirm_effort(),
        }
    }

    fn confirm_harness(&mut self) -> PickerOutcome {
        let Some(harness) = self.selected_harness() else {
            self.error = Some("No orchestrator harnesses configured".to_string());
            return PickerOutcome::Pending;
        };
        if !harness.installed {
            self.error = Some(format!(
                "'{}' is not installed (not on PATH)",
                harness.command
            ));
            return PickerOutcome::Pending;
        }
        self.reset_model_selection();
        self.step = PickerStep::Model;
        PickerOutcome::Pending
    }

    fn confirm_model(&mut self) -> PickerOutcome {
        let Some(model) = self.selected_model_preview().map(str::to_string) else {
            self.error = Some("Type a model name or select one from the list".to_string());
            return PickerOutcome::Pending;
        };
        let Some(harness) = self.selected_harness() else {
            return PickerOutcome::Pending;
        };
        if !harness.has_effort {
            return PickerOutcome::Confirmed(OrchestratorSelection {
                harness: harness.name.clone(),
                model,
                effort: None,
                codemaxxing: self.codemaxxing,
            });
        }
        self.step = PickerStep::Effort;
        PickerOutcome::Pending
    }

    fn confirm_effort(&mut self) -> PickerOutcome {
        let Some(harness) = self.selected_harness() else {
            return PickerOutcome::Pending;
        };
        let Some(model) = self.selected_model_preview().map(str::to_string) else {
            return PickerOutcome::Pending;
        };
        let effort = self.efforts.get(self.effort_cursor).cloned();
        PickerOutcome::Confirmed(OrchestratorSelection {
            harness: harness.name.clone(),
            model,
            effort,
            codemaxxing: self.codemaxxing,
        })
    }

    fn reset_model_selection(&mut self) {
        self.model_input.clear();
        let Some(harness) = self.selected_harness() else {
            self.model_cursor = 0;
            return;
        };
        if harness.name == self.default_harness
            && let Some(ref default_model) = self.default_model
        {
            if let Some(pos) = harness.models.iter().position(|m| m == default_model) {
                self.model_cursor = pos;
                return;
            }
            self.model_input = default_model.clone();
        }
        self.model_cursor = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_three_times_starts_default_claude_sonnet_high() {
        let cfg = OrchestratorConfig::default();
        let mut picker = OrchestratorPicker::from_config_with_probe(&cfg, false, |_| true);

        assert_eq!(picker.step, PickerStep::Harness);
        assert_eq!(picker.selected_harness().unwrap().name, "claude");

        assert_eq!(picker.confirm(), PickerOutcome::Pending);
        assert_eq!(picker.step, PickerStep::Model);
        assert_eq!(picker.selected_model_preview(), Some("sonnet"));

        assert_eq!(picker.confirm(), PickerOutcome::Pending);
        assert_eq!(picker.step, PickerStep::Effort);
        assert_eq!(picker.efforts[picker.effort_cursor], "high");

        assert_eq!(
            picker.confirm(),
            PickerOutcome::Confirmed(OrchestratorSelection {
                harness: "claude".to_string(),
                model: "sonnet".to_string(),
                effort: Some("high".to_string()),
                codemaxxing: false,
            })
        );
    }

    #[test]
    fn effort_step_is_skipped_when_harness_has_no_effort_flag() {
        let cfg = OrchestratorConfig::default();
        let mut picker = OrchestratorPicker::from_config_with_probe(&cfg, false, |_| true);

        picker.move_up();
        assert_eq!(picker.selected_harness().unwrap().name, "opencode");

        assert_eq!(picker.confirm(), PickerOutcome::Pending);
        assert_eq!(picker.step, PickerStep::Model);

        assert_eq!(
            picker.confirm(),
            PickerOutcome::Confirmed(OrchestratorSelection {
                harness: "opencode".to_string(),
                model: "zai-coding-plan/glm-5.4".to_string(),
                effort: None,
                codemaxxing: false,
            })
        );
    }

    #[test]
    fn model_step_accepts_free_text() {
        let cfg = OrchestratorConfig::default();
        let mut picker = OrchestratorPicker::from_config_with_probe(&cfg, false, |_| true);

        picker.confirm();
        for ch in "claude-opus-4-6".chars() {
            picker.push_char(ch);
        }
        assert_eq!(picker.selected_model_preview(), Some("claude-opus-4-6"));

        picker.confirm();
        assert_eq!(picker.step, PickerStep::Effort);

        assert_eq!(
            picker.confirm(),
            PickerOutcome::Confirmed(OrchestratorSelection {
                harness: "claude".to_string(),
                model: "claude-opus-4-6".to_string(),
                effort: Some("high".to_string()),
                codemaxxing: false,
            })
        );
    }

    fn confirmed_codemaxxing(mut picker: OrchestratorPicker) -> bool {
        let outcomes = [picker.confirm(), picker.confirm(), picker.confirm()];
        let confirmed = outcomes.into_iter().find_map(|outcome| match outcome {
            PickerOutcome::Confirmed(selection) => Some(selection.codemaxxing),
            _ => None,
        });
        confirmed.unwrap()
    }

    #[test]
    fn codemaxxing_starts_at_the_project_setting_and_tab_flips_it() {
        let cfg = OrchestratorConfig::default();
        let assert_default_then_flip = |picker: OrchestratorPicker, project: bool| {
            assert!(picker.codemaxxing_from_project);
            let mut flipped = picker.clone();
            flipped.toggle_codemaxxing();
            assert!(!flipped.codemaxxing_from_project);

            assert_eq!(confirmed_codemaxxing(picker), project);
            assert_eq!(confirmed_codemaxxing(flipped), !project);
        };
        for project in [true, false] {
            let with_effort = OrchestratorPicker::from_config_with_probe(&cfg, project, |_| true);
            let mut without_effort = with_effort.clone();
            without_effort.move_up();
            assert!(!without_effort.selected_harness().unwrap().has_effort);

            assert_default_then_flip(with_effort, project);
            assert_default_then_flip(without_effort, project);
        }
    }

    #[test]
    fn unavailable_harness_cannot_be_confirmed() {
        let cfg = OrchestratorConfig::default();
        let mut picker =
            OrchestratorPicker::from_config_with_probe(&cfg, false, |cmd| cmd != "claude");

        assert!(!picker.selected_harness().unwrap().installed);
        assert_eq!(picker.confirm(), PickerOutcome::Pending);
        assert_eq!(picker.step, PickerStep::Harness);
        assert!(picker.error.as_deref().unwrap().contains("claude"));

        picker.move_down();
        assert_eq!(picker.selected_harness().unwrap().name, "agy");
        assert!(picker.selected_harness().unwrap().installed);
        assert_eq!(picker.confirm(), PickerOutcome::Pending);
        assert_eq!(picker.step, PickerStep::Model);
    }

    #[test]
    fn cancel_returns_cancelled_from_any_step() {
        let cfg = OrchestratorConfig::default();
        let mut picker = OrchestratorPicker::from_config_with_probe(&cfg, false, |_| true);
        assert_eq!(picker.cancel(), PickerOutcome::Cancelled);
        picker.confirm();
        assert_eq!(picker.step, PickerStep::Model);
        assert_eq!(picker.cancel(), PickerOutcome::Cancelled);
    }

    #[test]
    fn custom_default_model_outside_presets_prefills_input() {
        let mut cfg = OrchestratorConfig::default();
        cfg.default.harness = Some("claude".to_string());
        cfg.default.model = Some("claude-opus-4-6".to_string());

        let mut picker = OrchestratorPicker::from_config_with_probe(&cfg, false, |_| true);
        picker.confirm();
        assert_eq!(picker.step, PickerStep::Model);
        assert_eq!(picker.model_input, "claude-opus-4-6");
        assert_eq!(picker.selected_model_preview(), Some("claude-opus-4-6"));
    }
}
