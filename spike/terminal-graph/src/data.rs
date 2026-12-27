use ratatui::style::Color;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Working,
    Waiting,
    Check,
    Done,
    Idle,
    Stale,
    Ended,
}

impl Status {
    pub fn icon(self) -> &'static str {
        match self {
            Status::Working => "●",
            Status::Waiting => "◆",
            Status::Check => "▲",
            Status::Done => "✓",
            Status::Idle | Status::Stale => "◌",
            Status::Ended => "○",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Status::Working => "working",
            Status::Waiting => "waiting",
            Status::Check => "check",
            Status::Done => "done",
            Status::Idle => "idle",
            Status::Stale => "stale",
            Status::Ended => "ended",
        }
    }

    pub fn color(self) -> Color {
        match self {
            Status::Working => Color::Blue,
            Status::Waiting => Color::Yellow,
            Status::Check => Color::Magenta,
            Status::Done => Color::Green,
            _ => Color::DarkGray,
        }
    }
}

#[derive(Clone)]
pub struct Run {
    pub name: String,
    pub project: &'static str,
    pub status: Status,
    pub minutes: u32,
    pub role: &'static str,
    pub pr: &'static str,
    pub task: &'static str,
    pub question: &'static str,
    /// Start and end as percentages of the orchestrator's life.
    pub span: (u16, u16),
}

#[derive(Clone)]
pub struct Team {
    pub orchestrator: Option<Run>,
    pub agents: Vec<Run>,
}

fn run(
    name: &str,
    project: &'static str,
    status: Status,
    minutes: u32,
    pr: &'static str,
    span: (u16, u16),
) -> Run {
    Run {
        name: name.to_string(),
        project,
        status,
        minutes,
        role: "developer",
        pr,
        task: "Move the retry queue to the new worker pool and keep old jobs readable.",
        question: if status == Status::Waiting {
            "Keep the old queue for one release?"
        } else {
            ""
        },
        span,
    }
}

pub fn fleet() -> Vec<Team> {
    use Status::*;
    let atlas = Team {
        orchestrator: Some(run("atlas", "harbor", Working, 74, "", (0, 100))),
        agents: vec![
            run("cache-old-pages", "harbor", Ended, 190, "", (2, 20)),
            run("tidy-config", "harbor", Ended, 160, "#201 merged", (5, 31)),
            run(
                "fix-login-redirect",
                "harbor",
                Working,
                5,
                "#212 ✓",
                (30, 100),
            ),
            run(
                "migrate-billing-webhooks-to-the-new-queue-v2",
                "harbor",
                Waiting,
                22,
                "#214 1 failing",
                (38, 100),
            ),
            run("search-index", "harbor", Check, 3, "#215 draft", (45, 100)),
            run("docs-pass", "harbor", Done, 41, "#209 ✓", (50, 100)),
            run("flaky-timeouts", "harbor", Stale, 7, "", (62, 100)),
            run("probe-memory", "harbor", Ended, 58, "", (64, 70)),
        ],
    };
    let birch_names = [
        "api-pagination",
        "audit-log",
        "bulk-export",
        "cli-flags",
        "dark-mode",
        "email-digest",
        "feature-toggles",
        "graph-labels",
        "health-checks",
        "i18n-dates",
        "job-backoff",
        "key-rotation",
    ];
    let birch = Team {
        orchestrator: Some(run("birch", "lantern", Idle, 9, "", (0, 100))),
        agents: birch_names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let status = [Working, Working, Done, Waiting, Working, Idle][i % 6];
                run(
                    name,
                    "lantern",
                    status,
                    2 + 3 * i as u32,
                    "",
                    (5 + 6 * i as u16, 100),
                )
            })
            .collect(),
    };
    let cedar = Team {
        orchestrator: Some(run("cedar", "meadow", Done, 130, "", (0, 100))),
        agents: vec![
            run("schema-spike", "meadow", Ended, 300, "", (3, 40)),
            run("seed-data", "meadow", Ended, 240, "#77 merged", (20, 66)),
        ],
    };
    let loose = Team {
        orchestrator: None,
        agents: vec![
            run("scratch-notes", "meadow", Idle, 120, "", (0, 0)),
            run("hotfix-header", "harbor", Waiting, 48, "#216 ✓", (0, 0)),
        ],
    };
    vec![atlas, birch, cedar, loose]
}
