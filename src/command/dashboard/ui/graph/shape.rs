//! The marks and colors of the agent states, shared by every part of the tab.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

use crate::multiplexer::{AgentPane, AgentStatus};

use super::super::super::app::App;
use super::super::super::graph::{Root, RootKind};

pub const SPAWN_ORDER: (&str, &str) = ("1 2 3", "spawn order");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Working,
    Waiting,
    Check,
    Done,
    Idle,
    Ended,
}

impl Shape {
    pub const ALL: [Shape; 6] = [
        Shape::Working,
        Shape::Waiting,
        Shape::Check,
        Shape::Done,
        Shape::Idle,
        Shape::Ended,
    ];

    pub fn mark(self) -> &'static str {
        match self {
            Shape::Working => "●",
            Shape::Waiting => "◆",
            Shape::Check => "▲",
            Shape::Done => "✓",
            Shape::Idle => "◌",
            Shape::Ended => "○",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Shape::Working => "working",
            Shape::Waiting => "waiting",
            Shape::Check => "check",
            Shape::Done => "done",
            Shape::Idle => "idle",
            Shape::Ended => "ended",
        }
    }

    pub fn color(self, app: &App) -> Color {
        match self {
            Shape::Working => app.palette.info,
            Shape::Waiting => app.palette.accent,
            Shape::Check => app.palette.warning,
            Shape::Done => app.palette.success,
            Shape::Idle | Shape::Ended => app.palette.dimmed,
        }
    }

    pub fn name_style(self, app: &App) -> Style {
        match self {
            Shape::Waiting | Shape::Check => Style::default()
                .fg(self.color(app))
                .add_modifier(Modifier::BOLD),
            Shape::Idle | Shape::Ended => Style::default()
                .fg(app.palette.text)
                .add_modifier(Modifier::DIM),
            Shape::Working | Shape::Done => Style::default().fg(app.palette.text),
        }
    }
}

/// The color of an ended agent's mark: green only when it was done at the end.
pub fn ended_style(app: &App, done: bool) -> Style {
    if done {
        return Style::default().fg(app.palette.success);
    }
    Style::default()
        .fg(app.palette.text)
        .add_modifier(Modifier::DIM)
}

/// The entries of the shape legend, in order.
pub fn legend(app: &App) -> impl Iterator<Item = (&'static str, &'static str, Style)> {
    let live = Shape::ALL
        .into_iter()
        .filter(|shape| *shape != Shape::Ended)
        .map(|shape| {
            let style = Style::default().fg(shape.color(app));
            (shape.mark(), shape.word(), style)
        });
    let mark = Shape::Ended.mark();
    live.chain([
        (mark, "ended, done", ended_style(app, true)),
        (mark, Shape::Ended.word(), ended_style(app, false)),
    ])
}

/// A live agent's shape and color. One that stopped reporting is dimmed.
pub fn live(app: &App, agent: &AgentPane) -> (Shape, Color) {
    let idle = crate::command::orchestrator_lifecycle::is_idle(
        agent,
        app.config.orchestrator.window_name(),
    );
    let shape = match agent.status {
        _ if idle => Shape::Idle,
        Some(AgentStatus::Working) => Shape::Working,
        Some(AgentStatus::Waiting) => Shape::Waiting,
        Some(AgentStatus::Check) => Shape::Check,
        Some(AgentStatus::Done) => Shape::Done,
        None => Shape::Idle,
    };
    let disconnected = agent
        .remote
        .as_ref()
        .is_some_and(|remote| !remote.connected);
    let color = if disconnected || app.is_stale(agent) {
        app.palette.dimmed
    } else {
        shape.color(app)
    };
    (shape, color)
}

pub fn hub_state(app: &App, root: &Root) -> (Option<Shape>, Color) {
    match (&root.agent, root.kind) {
        (_, RootKind::Ended) => (Some(Shape::Ended), app.palette.dimmed),
        (Some(agent), _) => {
            let (shape, color) = live(app, agent);
            (Some(shape), color)
        }
        (None, _) => (None, app.palette.dimmed),
    }
}

pub fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    if y < area.y || y >= area.bottom() || x < area.x || x >= area.right() {
        return x;
    }
    // Text takes a cell from an edge, so it must not inherit that edge's dimness.
    let style = match style.add_modifier.contains(Modifier::DIM) {
        true => style,
        false => style.remove_modifier(Modifier::DIM),
    };
    buf.set_stringn(x, y, text, usize::from(area.right() - x), style)
        .0
}
