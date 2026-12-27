//! rataflow, fed the same positions through its custom-node trait.
use crate::card;
use crate::data::Team;
use crate::layout::{Density, Kind, Options, layout};
use rataflow::{
    Edge, EdgeStyle, Flow, Handle, HandlePosition, Node, NodeContent, NodeRenderContext, StepEdge,
};
use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Debug)]
pub struct CardNode {
    teams: Rc<Vec<Team>>,
    team: usize,
    kind: Kind,
}

impl std::fmt::Debug for Team {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Team")
    }
}

impl NodeContent for CardNode {
    fn render(&self, ctx: &NodeRenderContext, buf: &mut Buffer) {
        card::draw(
            &self.teams,
            self.team,
            self.kind,
            ctx.area,
            buf,
            ctx.selected,
            false,
        );
    }
}

pub struct App {
    pub flow: Flow<CardNode, StepEdge>,
}

impl App {
    pub fn new(teams: Vec<Team>, width: u16, height: u16) -> Result<Self, rataflow::Error> {
        let open = HashSet::new();
        let graph = layout(
            &teams,
            &Options {
                width: width.into(),
                height: height.into(),
                density: Density::Fit,
                show_ended: true,
                open: &open,
            },
        );
        let teams = Rc::new(teams);
        let nodes = graph
            .cards
            .iter()
            .map(|c| {
                let content = CardNode {
                    teams: teams.clone(),
                    team: c.team,
                    kind: c.kind,
                };
                Node::new(
                    c.id.clone(),
                    (f64::from(c.x), f64::from(c.y)),
                    (f64::from(c.w), f64::from(c.h)),
                    content,
                )
                .with_draggable(false)
                .with_connectable(false)
                .with_deletable(false)
                .with_handles(vec![
                    Handle::source(HandlePosition::Right).with_hidden(true),
                    Handle::target(HandlePosition::Left).with_hidden(true),
                ])
            })
            .collect();
        let edges: Vec<Edge<StepEdge>> = graph
            .links
            .iter()
            .map(|&(a, b)| {
                let (a, b) = (&graph.cards[a], &graph.cards[b]);
                Edge::new(format!("{}>{}", a.id, b.id), a.id.clone(), b.id.clone())
                    .with_content(StepEdge::default().with_style(EdgeStyle::without_markers()))
            })
            .collect();
        let flow = Flow::with_graph(nodes, edges)?;
        Ok(App { flow })
    }

    pub fn key(&mut self, code: char) {
        match code {
            '+' => self.flow.zoom_in(),
            '-' => self.flow.zoom_out(),
            '0' => self.flow.request_fit_view(),
            'j' => {
                self.flow
                    .handle_key_event(rataflow::KeyEvent::new(rataflow::KeyCode::Tab));
            }
            _ => {}
        }
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        (&mut self.flow).render(area, buf);
    }
}
