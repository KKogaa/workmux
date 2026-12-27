//! tui-nodes: its own layout, cards painted into the rectangles it hands back.
use crate::card;
use crate::data::Team;
use crate::layout::Kind;
use ratatui::{buffer::Buffer, layout::Rect, widgets::StatefulWidget};
use tui_nodes::{Connection, NodeGraph, NodeLayout};

pub fn render(teams: &[Team], area: Rect, buf: &mut Buffer) {
    let mut nodes = Vec::new();
    let mut who = Vec::new();
    let mut connections = Vec::new();
    for (t, team) in teams.iter().enumerate() {
        let head = team.orchestrator.as_ref().map(|_| {
            nodes.push(NodeLayout::new((24, (team.agents.len() as u16 + 2).max(5))));
            who.push((t, Kind::Orchestrator));
            nodes.len() - 1
        });
        for i in 0..team.agents.len() {
            nodes.push(NodeLayout::new((36, 4)));
            who.push((t, Kind::Agent(i)));
            if let Some(head) = head {
                connections.push(Connection::new(nodes.len() - 1, 0, head, i));
            }
        }
    }
    let mut graph = NodeGraph::new(
        nodes,
        connections,
        usize::from(area.width),
        usize::from(area.height),
    );
    graph.calculate();
    let rects = graph.split(area);
    graph.render(area, buf, &mut ());
    let mut drawn = 0;
    for (rect, &(t, kind)) in rects.iter().zip(&who) {
        if rect.width == 0 {
            continue;
        }
        drawn += 1;
        // split() returns the inside of the node's border.
        let outer = Rect::new(
            rect.x.saturating_sub(1),
            rect.y.saturating_sub(1),
            rect.width + 2,
            rect.height + 2,
        )
        .intersection(area);
        card::draw(teams, t, kind, outer, buf, false, false);
    }
    let note = format!(" {drawn} of {} cards drawn ", who.len());
    buf.set_string(
        area.x,
        area.bottom() - 1,
        note,
        ratatui::style::Style::default(),
    );
}
