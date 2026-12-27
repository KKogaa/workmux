mod card;
mod data;
mod flow;
mod layout;
mod nodes;
mod own;
mod panel;

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, layout::Rect};

enum Proto {
    Own(Box<own::App>),
    Flow(Box<flow::App>),
    Nodes,
}

impl Proto {
    fn new(name: &str, width: u16, height: u16) -> Self {
        match name {
            "flow" => Proto::Flow(Box::new(
                flow::App::new(data::fleet(), width, height).expect("graph"),
            )),
            "nodes" => Proto::Nodes,
            _ => Proto::Own(Box::new(own::App::new(data::fleet()))),
        }
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer) {
        match self {
            Proto::Own(app) => app.render(area, buf),
            Proto::Flow(app) => app.render(area, buf),
            Proto::Nodes => nodes::render(&data::fleet()[..teams_for_nodes()], area, buf),
        }
    }
}

fn teams_for_nodes() -> usize {
    std::env::var("NODES_TEAMS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4)
}

fn dump(name: &str, width: u16, height: u16, keys: &str) {
    let mut proto = Proto::new(name, width, height);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    let mut draw = |proto: &mut Proto| {
        terminal
            .draw(|f| proto.render(f.area(), f.buffer_mut()))
            .expect("draw");
        terminal.backend().buffer().clone()
    };
    let mut buffer = draw(&mut proto);
    for key in keys.chars() {
        match &mut proto {
            Proto::Own(app) => {
                let code = match key {
                    's' => KeyCode::Enter,
                    'x' => KeyCode::Char(' '),
                    other => KeyCode::Char(other),
                };
                app.key(code);
            }
            Proto::Flow(app) => app.key(key),
            Proto::Nodes => {}
        }
        buffer = draw(&mut proto);
    }
    for y in 0..height {
        let mut line = String::new();
        let mut skip = 0;
        for x in 0..width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let symbol = buffer[(x, y)].symbol();
            skip = unicode_width::UnicodeWidthStr::width(symbol).saturating_sub(1);
            line.push_str(symbol);
        }
        println!("{}", line.trim_end());
    }
}

fn run(name: &str) -> std::io::Result<()> {
    let mut terminal = ratatui::init();
    crossterm::execute!(std::io::stdout(), EnableMouseCapture)?;
    let size = terminal.size()?;
    let mut proto = Proto::new(name, size.width, size.height);
    loop {
        terminal.draw(|f| proto.render(f.area(), f.buffer_mut()))?;
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => match &mut proto {
                Proto::Own(app) => {
                    if !app.key(key.code) {
                        break;
                    }
                }
                Proto::Flow(app) => match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Char('j') => app.key('j'),
                    KeyCode::Char(c @ ('+' | '-' | '0')) => app.key(c),
                    _ => {
                        app.flow.handle_key_event(key);
                    }
                },
                Proto::Nodes => break,
            },
            Event::Mouse(mouse) => match &mut proto {
                Proto::Own(app) => app.mouse(mouse),
                Proto::Flow(app) => {
                    app.flow.handle_mouse_event(mouse);
                }
                Proto::Nodes => {}
            },
            _ => {}
        }
    }
    crossterm::execute!(std::io::stdout(), DisableMouseCapture)?;
    ratatui::restore();
    Ok(())
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
    match arg(0) {
        "run" => run(arg(1))?,
        _ => dump(
            arg(1),
            arg(2).parse().unwrap_or(160),
            arg(3).parse().unwrap_or(45),
            arg(4),
        ),
    }
    Ok(())
}
