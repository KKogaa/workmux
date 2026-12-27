use crate::card::{age, state_text};
use crate::data::Team;
use crate::layout::{Card, Kind};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Line,
    widgets::{Block, Clear, Paragraph, Widget, Wrap},
};

pub fn draw(teams: &[Team], card: &Card, area: Rect, buf: &mut Buffer) {
    let team = &teams[card.team];
    let (run, index) = match card.kind {
        Kind::Agent(i) => (&team.agents[i], Some(i)),
        Kind::Orchestrator => match &team.orchestrator {
            Some(run) => (run, None),
            None => return,
        },
        _ => return,
    };
    let dim = Style::default().fg(Color::DarkGray);
    let mut lines = vec![
        Line::styled(
            format!("{} {}", run.status.icon(), state_text(run)),
            Style::default().fg(run.status.color()),
        ),
        Line::from(run.task),
    ];
    if !run.question.is_empty() {
        lines.push(Line::styled(
            run.question,
            Style::default().add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::from(" 1 Yes, keep it   2 No, drop it"));
    }
    lines.push(Line::from("[o] Open agent   [s] Send prompt"));
    if !run.pr.is_empty() {
        lines.push(Line::from(format!("PR        {}", run.pr)));
    }
    lines.push(Line::from(format!(
        "Agent     {} · opus · high",
        if index.is_some() {
            run.role
        } else {
            "orchestrator"
        }
    )));
    lines.push(Line::from(format!("Project   {}", run.project)));
    if let (Some(index), Some(parent)) = (index, &team.orchestrator) {
        lines.push(Line::from(format!(
            "Spawned   by {}, {} of {}",
            parent.name,
            index + 1,
            team.agents.len()
        )));
        lines.push(Line::from(format!("Started   {} ago", age(run.minutes))));
    }
    if index.is_none() {
        lines.push(Line::styled("Agents in spawn order", dim));
        lines.extend(
            team.agents
                .iter()
                .enumerate()
                .map(|(i, a)| Line::from(format!("{:>2} {} {}", i + 1, a.status.icon(), a.name))),
        );
    }
    Clear.render(area, buf);
    Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::bordered()
                .title(format!(" {} ", run.name))
                .title_bottom(" Esc close "),
        )
        .render(area, buf);
}
