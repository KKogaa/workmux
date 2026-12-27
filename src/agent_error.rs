use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentErrorKind {
    Waiting,
    AmbiguousTarget,
    NotFound,
    Stalled,
    Gone,
    Unsubmitted,
    StatusUnknown,
    Timeout,
    SkillUnsupported,
    Busy,
}

impl AgentErrorKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Waiting => "agent_waiting",
            Self::AmbiguousTarget => "ambiguous_target",
            Self::NotFound => "agent_not_found",
            Self::Stalled => "send_stalled",
            Self::Gone => "agent_gone",
            Self::StatusUnknown => "agent_status_unknown",
            Self::Unsubmitted => "send_unsubmitted",
            Self::Timeout => "timeout",
            Self::SkillUnsupported => "skill_unsupported",
            Self::Busy => "agent_busy",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            Self::Waiting => 3,
            Self::AmbiguousTarget => 4,
            Self::NotFound => 5,
            Self::Stalled => 6,
            Self::Gone => 7,
            Self::StatusUnknown => 8,
            Self::Timeout => 124,
            Self::SkillUnsupported => 9,
            Self::Unsubmitted => 10,
            Self::Busy => 11,
        }
    }
}

#[derive(Debug)]
pub struct AgentError {
    pub kind: AgentErrorKind,
    message: String,
}

impl AgentError {
    pub fn error(kind: AgentErrorKind, message: impl Into<String>) -> anyhow::Error {
        Self {
            kind,
            message: message.into(),
        }
        .into()
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AgentError {}

pub fn kind_of(err: &anyhow::Error) -> Option<AgentErrorKind> {
    err.downcast_ref::<AgentError>().map(|err| err.kind)
}
