use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend, layout::Rect, style::Modifier};
use unicode_width::UnicodeWidthStr;

use crate::command::dashboard::actions::apply_action;
use crate::command::dashboard::app::{App, DashboardTab, FilterEdit, GraphCommand};
use crate::command::dashboard::graph::NodeId;
use crate::command::dashboard::graph::layout::Density;
use crate::command::dashboard::grouping::OrchestratorWindow;
use crate::command::dashboard::keymap::action_for_key;
use crate::command::dashboard::mouse::handle_mouse_event;
use crate::command::dashboard::row_meta::CachedRunsIndex;
use crate::command::dashboard::ui::graph::details::{Field, fields};
use crate::command::dashboard::ui::render_dashboard;
use crate::command::dashboard::ui::ui;
use crate::config::InputExitKey;
use crate::costs::RunRecord;
use crate::dialog::tests::CLAUDE_DIALOG;
use crate::multiplexer::{AgentPane, AgentStatus, OrchestratorRef};
use crate::workflow::create::tests::TestMux;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn agent(pane_id: &str, window_name: &str, path: &str, parent: Option<&str>) -> AgentPane {
    AgentPane {
        name: None,
        session: "acme".to_string(),
        window_name: window_name.to_string(),
        pane_id: pane_id.to_string(),
        window_id: pane_id.replace('%', "@"),
        window_index: Some(1),
        path: PathBuf::from(path),
        pane_title: Some("Add retries to the nightly export job".to_string()),
        status: Some(AgentStatus::Working),
        status_ts: Some(now() - 312),
        activity_ts: Some(now()),
        updated_ts: Some(now()),
        window_cmd: None,
        agent_command: None,
        agent_kind: Some("claude".to_string()),
        label: None,
        codemaxxing: false,
        prompt: None,
        waiting_reason: None,
        parent: parent.map(|window| OrchestratorRef {
            id: window.to_string(),
            name: window.to_string(),
        }),
        remote: None,
    }
}

fn window(id: &str, name: &str, pane: &str, running: bool) -> OrchestratorWindow {
    OrchestratorWindow {
        id: Some(id.to_string()),
        name: name.to_string(),
        session: "acme".to_string(),
        panes: vec![pane.to_string()],
        running,
    }
}

fn empty_app() -> App {
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut app = App::new(std::sync::Arc::new(TestMux::default()), false, tx).unwrap();
    app.all_agents.clear();
    app.orchestrator_candidates.clear();
    app.orchestrator_windows.clear();
    app.git_statuses.clear();
    app.runs_cache = CachedRunsIndex::fake(&[], None);
    app.graph.hide_ended = false;
    app.graph.save_show_ended = None;
    app.graph.density = Density::Cards;
    app.graph.save_density = None;
    app.apply_filters();
    app.active_tab = DashboardTab::Graph;
    app
}

fn graph_app() -> App {
    let mut app = empty_app();
    let main = PathBuf::from("/tmp/webapp");
    let mut agents = vec![
        agent("%1", "webapp-orch", "/tmp/webapp", None),
        agent("%5", "fleet-main", "/tmp/webapp", None),
        agent(
            "%2",
            "wm-design",
            "/tmp/webapp__worktrees/design",
            Some("@1"),
        ),
        agent(
            "%3",
            "wm-review-206",
            "/tmp/webapp__worktrees/review-206",
            Some("@1"),
        ),
        agent(
            "%4",
            "wm-修正-ログイン画面の表示崩れを直す",
            "/tmp/webapp__worktrees/修正-ログイン画面の表示崩れを直す",
            Some("@5"),
        ),
        agent("%6", "wm-solo", "/tmp/webapp__worktrees/solo", None),
    ];
    agents[2].status = Some(AgentStatus::Waiting);
    agents[2].waiting_reason = Some("Permission: run the migration".to_string());
    agents[3].status = Some(AgentStatus::Check);
    for agent in &agents {
        app.main_roots.insert(agent.path.clone(), main.clone());
    }
    app.orchestrator_windows = vec![
        window("@1", "webapp-orch", "%1", true),
        window("@5", "fleet-main", "%5", true),
        window("@9", "mobile-orch", "%9", false),
    ];
    agents.push(agent(
        "%7",
        "wm-orphan",
        "/tmp/webapp__worktrees/orphan",
        Some("@9"),
    ));
    app.main_roots
        .insert(PathBuf::from("/tmp/webapp__worktrees/orphan"), main);
    app.orchestrator_candidates = agents.clone();
    app.all_agents = agents;
    app.apply_filters();
    app
}

fn draw(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    app.terminal_area = Rect::new(0, 0, width, height);
    terminal.draw(|f| render_dashboard(f, app)).unwrap();
    let buffer = terminal.backend().buffer();
    let lines: Vec<String> = (0..height)
        .map(|y| {
            let mut skip = 0;
            (0..width)
                .filter_map(|x| {
                    if skip > 0 {
                        skip -= 1;
                        return None;
                    }
                    let symbol = buffer[(x, y)].symbol();
                    skip = symbol.width().saturating_sub(1);
                    Some(symbol)
                })
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect();
    println!("--- {width}x{height}\n{}", lines.join("\n"));
    lines
}

fn line<'a>(lines: &'a [String], text: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line.contains(text))
        .unwrap_or_else(|| panic!("no {text:?} in {lines:#?}"))
}

fn column(line: &str, text: &str) -> usize {
    line[..line.find(text).unwrap()].width()
}

#[test]
fn a_frame_too_small_names_both_sizes() {
    let mut app = graph_app();
    let screen = draw(&mut app, 36, 8).join("\n");
    assert!(screen.contains("Graph needs 40x10."));
    assert!(screen.contains("This pane is 36x8."));
}

#[test]
fn loading_and_empty_say_so() {
    let mut app = empty_app();
    assert!(
        draw(&mut app, 80, 24)
            .join("\n")
            .contains("No agents are running and none ended in the last 24 hours.")
    );
    app.graph.hide_ended = true;
    let lines = draw(&mut app, 80, 24);
    assert!(
        lines
            .join("\n")
            .contains("No agents are running. f shows ended ones.")
    );
    assert_eq!(
        lines[23].trim_start().split("  ").next(),
        Some("f Finished: off")
    );
    app.graph.tree = None;
    assert!(
        draw(&mut app, 80, 24)
            .join("\n")
            .contains("Loading agents...")
    );
}

#[test]
fn one_tree_view_counts_the_others_and_esc_brings_them_back() {
    let mut app = graph_app();
    draw(&mut app, 80, 30);
    app.graph.selected = Some(NodeId::Agent("%2".to_string()));
    app.graph_command(GraphCommand::ToggleTree);
    let lines = draw(&mut app, 80, 30);
    let screen = lines.join("\n");
    line(
        &lines,
        "1 of 1 need you (n) · 2 agents · 3 agents in 3 other trees",
    );
    assert!(!screen.contains("fleet-main"));
    assert!(lines[29].trim_start().starts_with("Esc All trees"));
    assert!(!lines[29].contains("This tree"));

    app.graph_command(GraphCommand::ShowAll);
    assert!(draw(&mut app, 80, 30).join("\n").contains("fleet-main"));
}

#[test]
fn enter_opens_the_agent_in_the_agents_tab_and_v_comes_back() {
    let mut app = graph_app();
    app.graph.selected = Some(NodeId::Agent("%3".to_string()));
    app.graph_command(GraphCommand::Open);
    assert_eq!(app.active_tab, DashboardTab::Agents);
    let selected = app.table_state.selected().unwrap();
    assert_eq!(app.agents[selected].pane_id, "%3");

    app.view_in_graph();
    assert_eq!(app.active_tab, DashboardTab::Graph);
    assert_eq!(app.graph.selected, Some(NodeId::Agent("%3".to_string())));
    assert_eq!(app.graph.only, Some(NodeId::Orchestrator("@1".to_string())));
}

#[test]
fn h_and_l_walk_the_tree_and_the_capitals_fold_every_one() {
    let mut app = graph_app();
    let root = NodeId::Orchestrator("@1".to_string());
    let child = NodeId::Agent("%2".to_string());
    app.graph.selected = Some(child.clone());

    app.graph_command(GraphCommand::Fold);
    assert_eq!(app.graph.selected, Some(root.clone()));
    app.graph_command(GraphCommand::Unfold);
    assert_eq!(app.graph.selected, Some(child));

    app.graph_command(GraphCommand::FoldAll);
    assert!(app.graph.rows().iter().all(|row| row.child().is_none()));
    app.graph_command(GraphCommand::UnfoldAll);
    assert!(app.graph.folded.is_empty());
}

#[test]
fn movement_stops_at_both_ends() {
    let mut app = graph_app();
    app.graph.density = Density::Rows;
    app.graph.view = (80, 3);
    let at = |app: &App| app.graph.selected_index().unwrap();
    let last = app.graph.rows().len() - 1;

    app.graph_command(GraphCommand::First);
    app.graph_command(GraphCommand::Previous);
    assert_eq!(at(&app), 0);
    app.graph_command(GraphCommand::Next);
    assert_eq!(at(&app), 1);
    app.graph_command(GraphCommand::PageDown);
    assert_eq!(at(&app), 4);
    app.graph_command(GraphCommand::PageUp);
    assert_eq!(at(&app), 1);
    app.graph_command(GraphCommand::Last);
    app.graph_command(GraphCommand::Next);
    assert_eq!(at(&app), last);
}

#[test]
fn enter_on_no_orchestrator_folds_and_unfolds_it() {
    let mut app = graph_app();
    app.graph.selected = Some(NodeId::NoOrchestrator);

    app.graph_command(GraphCommand::Open);
    assert!(app.graph.folded.contains(&NodeId::NoOrchestrator));
    app.graph_command(GraphCommand::Open);
    assert!(app.graph.folded.is_empty());
}

#[test]
fn enter_on_a_silent_orchestrator_says_it_is_not_reporting() {
    let mut app = graph_app();
    app.orchestrator_windows
        .push(window("@8", "quiet-orch", "%8", true));
    app.apply_filters();
    app.graph.selected = Some(NodeId::Orchestrator("@8".to_string()));

    app.graph_command(GraphCommand::Open);

    let (message, _) = app.status_message.unwrap();
    assert_eq!(message, "quiet-orch is not reporting yet. Nothing to open.");
}

#[test]
fn enter_on_an_ended_orchestrator_says_there_is_nothing_to_open() {
    let mut app = graph_app();
    app.graph.selected = Some(NodeId::Orchestrator("@9".to_string()));
    app.graph_command(GraphCommand::Open);
    assert_eq!(app.active_tab, DashboardTab::Graph);
    let (message, _) = app.status_message.unwrap();
    assert_eq!(message, "mobile-orch ended. Nothing to open.");
}

const HOUR: u64 = 3600;

fn record(id: &str, handle: &str, spawner: &str, ago: u64) -> RunRecord {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "project": "webapp",
        "worktree_path": format!("/worktrees/{handle}"),
        "branch": format!("feat/{handle}"),
        "handle": handle,
        "agent": "developer",
        "model": "sonnet/medium",
        "started_at": now() - ago - HOUR - 12 * 60,
        "ended_at": now() - ago,
        "last_status": "done",
        "title": format!("Finish {handle}"),
        "spawned_by": { "id": spawner, "name": "webapp-orch" },
    }))
    .unwrap()
}

fn with_history(records: &[RunRecord], error: Option<&str>) -> App {
    let mut app = graph_app();
    app.runs_cache = CachedRunsIndex::fake(records, error);
    app.apply_filters();
    app
}

fn ended_app() -> App {
    with_history(&[record("r1", "split-config", "@1", 5 * HOUR)], None)
}

#[test]
fn an_ended_agent_is_a_row_with_its_details_and_nothing_to_open() {
    let mut app = ended_app();
    app.graph.open_stacks.insert(stack_id("@1"));
    app.graph.arrange();
    app.graph.selected = Some(NodeId::Run("r1".to_string()));
    let lines = draw(&mut app, 80, 15);
    let row = line(&lines, "○ split-config");
    for text in ["developer", "ran 1h", "1"] {
        assert!(row.contains(text), "{text} in {row}");
    }
    press(&mut app, KeyCode::Char(' '));
    let lines = draw(&mut app, 80, 24);
    for text in [
        "○ ended 5h ago · Finish split-config",
        "Branch       feat/split-config",
        "Agent        developer · sonnet/medium · webapp",
        "Spawned by   webapp-orch · 1 of 3 · started",
        "Ran          1h 12m, until",
    ] {
        line(&lines, text);
    }
    assert!(
        lines[23].contains("Space Close │ n Need you"),
        "{}",
        lines[23]
    );
    press(&mut app, KeyCode::Char(' '));

    app.graph_command(GraphCommand::Open);
    let (message, _) = app.status_message.take().unwrap();
    assert_eq!(message, "split-config ended 5h ago. Nothing to open.");

    app.graph.selected = Some(NodeId::Orchestrator("@1".to_string()));
    app.graph_command(GraphCommand::Fold);
    let lines = draw(&mut app, 80, 15);
    let row = line(&lines, "webapp-orch");
    assert!(row.contains("+2"), "{row}");
}

#[test]
fn f_hides_ended_agents_and_moves_the_selection_beside_the_gone_row() {
    let mut app = ended_app();
    app.graph.selected = Some(stack_id("@1"));
    app.graph_command(GraphCommand::Unfold);
    app.graph_command(GraphCommand::Next);
    assert_eq!(app.graph.selected, Some(NodeId::Run("r1".to_string())));

    app.graph_command(GraphCommand::ToggleFinished);
    let lines = draw(&mut app, 120, 24);
    assert!(!lines.join("\n").contains("split-config"));
    assert!(!lines.join("\n").contains("1 ended"));
    assert!(lines[23].contains("f Finished: off"));
    assert!(matches!(app.graph.selected, Some(NodeId::Agent(_))));

    app.graph_command(GraphCommand::ToggleFinished);
    line(&draw(&mut app, 120, 45), "1 ended");
}

#[test]
fn an_ended_orchestrator_keeps_its_age_with_ended_agents_off() {
    let mut orchestrator = record("r9", "mobile-orch", "@1", 2 * HOUR);
    orchestrator.agent = Some("orchestrator".to_string());
    let mut app = with_history(&[orchestrator], None);

    app.graph_command(GraphCommand::ToggleFinished);

    let lines = draw(&mut app, 80, 45);
    line(&lines, "○ mobile-orch");
    line(&lines, "ended 2h");
}

#[test]
fn a_selected_agent_stays_selected_when_its_run_ends() {
    let mut open = record("r2", "design", "@1", 0);
    open.ended_at = None;
    open.worktree_path = "/repo/design".into();
    let mut app = with_history(std::slice::from_ref(&open), None);
    let pane = "%2";
    let path = app
        .all_agents
        .iter()
        .find(|agent| agent.pane_id == pane)
        .unwrap()
        .path
        .clone();
    open.worktree_path = path;
    app.runs_cache = CachedRunsIndex::fake(std::slice::from_ref(&open), None);
    app.apply_filters();
    app.graph.selected = Some(NodeId::Agent(pane.to_string()));

    open.ended_at = Some(now());
    app.runs_cache = CachedRunsIndex::fake(&[open], None);
    app.all_agents.retain(|agent| agent.pane_id != pane);
    app.apply_filters();

    assert_eq!(app.graph.selected, Some(NodeId::Run("r2".to_string())));
}

#[test]
fn an_unreadable_ledger_keeps_the_running_agents_and_offers_a_retry() {
    let mut app = with_history(&[], Some("permission denied"));
    let lines = draw(&mut app, 80, 24);
    line(&lines, "修正");
    line(
        &lines,
        "Ended agents not shown: cannot read runs.jsonl (permission denied). r retries",
    );
    assert!(lines[23].trim_start().starts_with("r Retry │ j/k Move"));
}

fn press(app: &mut App, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    let action = action_for_key(app.keymap_context(), key, InputExitKey::default());
    if let Some(action) = action {
        apply_action(app, action);
    }
}

fn type_filter(app: &mut App, text: &str) {
    app.graph_filter(FilterEdit::Start);
    text.chars()
        .for_each(|c| app.graph_filter(FilterEdit::Push(c)));
}

fn shown(app: &App) -> Vec<NodeId> {
    let tree = app.graph.tree.as_ref().unwrap();
    app.graph.rows().iter().map(|row| tree.id(*row)).collect()
}

fn root_id(window: &str) -> NodeId {
    NodeId::Orchestrator(window.to_string())
}

fn stack_id(window: &str) -> NodeId {
    NodeId::EndedStack(window.to_string())
}

fn pane_id(pane: &str) -> NodeId {
    NodeId::Agent(pane.to_string())
}

#[test]
fn a_filter_keeps_matching_nodes_and_their_orchestrator_row() {
    let mut app = graph_app();
    draw(&mut app, 120, 30);
    type_filter(&mut app, "REVIEW");

    assert_eq!(shown(&app), [pane_id("%3")]);
    assert_eq!(app.graph.selected, Some(pane_id("%3")));
    let lines = draw(&mut app, 120, 15);
    line(&lines, "1 of 5 agents match");
    line(&lines, "● webapp-orch");
    line(&lines, "▲ review-206");
    assert!(lines[14].contains("REVIEW"), "{}", lines[14]);
}

#[test]
fn a_filter_reads_role_project_and_task() {
    let mut app = with_history(&[record("r1", "split-config", "@1", HOUR)], None);
    draw(&mut app, 120, 30);

    type_filter(&mut app, "developer");
    assert_eq!(shown(&app), [NodeId::Run("r1".to_string())]);

    app.graph_filter(FilterEdit::Clear);
    type_filter(&mut app, "finish split");
    assert_eq!(shown(&app), [NodeId::Run("r1".to_string())]);

    app.graph_filter(FilterEdit::Clear);
    type_filter(&mut app, "webapp");
    assert!(shown(&app).contains(&pane_id("%6")));
}

#[test]
fn a_match_in_a_folded_node_shows_until_the_filter_is_cleared() {
    let mut app = graph_app();
    app.graph.folded.insert(root_id("@1"));
    type_filter(&mut app, "design");
    assert_eq!(shown(&app), [pane_id("%2")]);
    assert!(!line(&draw(&mut app, 120, 30), "webapp-orch").contains("+2"));

    app.graph_command(GraphCommand::UnfoldAll);
    app.graph_command(GraphCommand::ShowAll);

    assert!(app.graph.folded.contains(&root_id("@1")));
    assert!(!shown(&app).contains(&pane_id("%2")));
    assert_eq!(app.graph.selected, Some(root_id("@1")));
}

#[test]
fn folding_keys_do_not_change_folds_while_filtering() {
    let mut app = graph_app();
    type_filter(&mut app, "webapp-orch");
    app.graph_filter(FilterEdit::Accept);

    app.graph_command(GraphCommand::Fold);
    app.graph_command(GraphCommand::FoldAll);
    app.graph_command(GraphCommand::Unfold);

    assert!(app.graph.folded.is_empty());
    assert_eq!(app.graph.selected, Some(root_id("@1")));
}

#[test]
fn a_selection_that_still_matches_is_kept_and_clearing_keeps_it() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%3"));
    type_filter(&mut app, "webapp");
    app.graph_filter(FilterEdit::Clear);
    assert_eq!(app.graph.selected, Some(pane_id("%3")));

    type_filter(&mut app, "review");
    app.graph_filter(FilterEdit::Clear);
    assert_eq!(app.graph.selected, Some(pane_id("%3")));
}

#[test]
fn text_that_matches_nothing_says_so_and_keeps_the_selection() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%3"));
    type_filter(&mut app, "zebra");
    app.graph_filter(FilterEdit::Accept);

    let lines = draw(&mut app, 80, 24);
    line(&lines, "No agent matches \"zebra\".");
    assert!(lines[23].trim_start().starts_with("Esc Clear"));

    app.apply_filters();
    app.graph_command(GraphCommand::ShowAll);
    assert_eq!(app.graph.selected, Some(pane_id("%3")));
}

#[test]
fn in_one_tree_the_first_esc_clears_the_filter_and_the_second_shows_all() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%2"));
    app.graph_command(GraphCommand::ToggleTree);
    type_filter(&mut app, "wm-solo");
    app.graph_filter(FilterEdit::Accept);
    assert!(shown(&app).is_empty());

    app.graph_command(GraphCommand::ShowAll);
    assert!(app.graph.filter.is_empty());
    assert_eq!(app.graph.only, Some(root_id("@1")));
    app.graph_command(GraphCommand::ShowAll);
    assert_eq!(app.graph.only, None);
}

#[test]
fn command_keys_type_while_filtering_and_enter_gives_them_back() {
    let mut app = graph_app();
    press(&mut app, KeyCode::Char('/'));
    "hvq"
        .chars()
        .for_each(|c| press(&mut app, KeyCode::Char(c)));
    assert_eq!(app.graph.filter, "hvq");
    assert!(!app.should_quit);

    press(&mut app, KeyCode::Enter);
    assert_eq!(app.graph.filter, "hvq");
    press(&mut app, KeyCode::Char('v'));
    assert_eq!(app.graph.filter, "hvq");
}

#[test]
fn a_kept_filter_shows_in_the_footer_at_80_columns() {
    let mut app = graph_app();
    draw(&mut app, 80, 24);
    type_filter(&mut app, "review");
    app.graph_filter(FilterEdit::Accept);

    let lines = draw(&mut app, 80, 24);

    assert!(lines[23].contains("Esc Clear │ / review"), "{}", lines[23]);
}

#[test]
fn opening_or_keeping_the_filter_leaves_the_selection() {
    let mut app = graph_app();
    type_filter(&mut app, "webapp");
    app.graph_filter(FilterEdit::Accept);
    app.graph.selected = Some(pane_id("%2"));
    app.graph_command(GraphCommand::Next);
    assert_eq!(app.graph.selected, Some(pane_id("%3")));

    press(&mut app, KeyCode::Char('/'));
    press(&mut app, KeyCode::Enter);

    assert_eq!(app.graph.selected, Some(pane_id("%3")));
}

#[test]
fn backspace_widens_the_filter() {
    let mut app = graph_app();
    type_filter(&mut app, "designz");
    assert!(shown(&app).is_empty());

    press(&mut app, KeyCode::Backspace);

    assert_eq!(shown(&app), [pane_id("%2")]);
}

#[test]
fn v_in_agents_clears_a_kept_graph_filter() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%3"));
    app.graph_command(GraphCommand::Open);
    app.graph_filter(FilterEdit::Push('z'));

    app.view_in_graph();

    assert!(app.graph.filter.is_empty());
    assert_eq!(app.graph.selected, Some(pane_id("%3")));
}

/// A screen of orchestrators, each with `agents` agents started one minute apart.
fn crowd(orchestrators: usize, agents: usize) -> App {
    let mut app = empty_app();
    let mut all = Vec::new();
    (1..=orchestrators).for_each(|o| {
        let id = format!("@{o}");
        let name = format!("orch-{o}");
        let pane = format!("%{o}00");
        all.push(agent(&pane, &name, &format!("/tmp/{name}"), None));
        app.orchestrator_windows
            .push(window(&id, &name, &pane, true));
        (1..=agents).for_each(|a| {
            let handle = format!("task-{o}-{a}");
            let path = format!("/tmp/app__worktrees/{handle}");
            all.push(agent(&format!("%{o}{a:02}"), &handle, &path, Some(&id)));
            app.run_started
                .insert(format!("%{o}{a:02}"), now() - HOUR + 60 * a as u64);
        });
    });
    app.orchestrator_candidates = all.clone();
    app.all_agents = all;
    app.apply_filters();
    app
}

#[test]
fn the_details_status_line_keeps_its_status_color() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%2"));
    app.graph.details = true;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    app.terminal_area = Rect::new(0, 0, 80, 24);
    terminal.draw(|f| render_dashboard(f, &mut app)).unwrap();
    let buffer = terminal.backend().buffer();
    let cell = (0..24)
        .find(|y| {
            let row: String = (4..11).map(|x| buffer[(x, *y)].symbol()).collect();
            row == "waiting"
        })
        .map(|y| &buffer[(4, y)])
        .expect("a status line");
    assert_eq!(cell.fg, app.palette.accent);
}

#[test]
fn spawn_numbers_stay_when_ended_agents_are_hidden() {
    let mut app = ended_app();
    app.run_started = [("%2".to_string(), now() - HOUR), ("%3".to_string(), now())]
        .into_iter()
        .collect();
    app.apply_filters();
    app.graph_command(GraphCommand::ToggleFinished);
    app.graph_command(GraphCommand::Rows);
    let lines = draw(&mut app, 80, 15);
    assert!(line(&lines, "◆ design").ends_with("  2"));
    assert!(line(&lines, "▲ review-206").ends_with("  3"));
}

#[test]
fn the_details_say_where_a_node_stands_in_the_spawn_order() {
    let mut app = crowd(1, 3);
    app.graph.selected = Some(pane_id("%102"));
    press(&mut app, KeyCode::Char(' '));
    let lines = draw(&mut app, 80, 24);
    line(&lines, "Spawned by   orch-1 · 2 of 3 · started");
    line(&lines, "58m ago");
    app.graph.selected = Some(root_id("@1"));
    let lines = draw(&mut app, 160, 45);
    line(&lines, "Agents in spawn order");
    line(&lines, " 3 ● task-1-3");
}

#[test]
fn an_unnumbered_agent_keeps_its_name_without_a_number() {
    let mut app = graph_app();
    app.graph.selected = Some(root_id("@1"));
    let lines = draw(&mut app, 80, 24);
    line(&lines, "design");
    assert!(!lines.join("\n").contains("1 design"));
}

/// The color and dimness of the cell `skip` columns into `text`.
fn style_at(app: &mut App, text: &str, skip: usize) -> (ratatui::style::Color, bool) {
    style_in(app, (140, 40), text, skip)
}

fn style_in(
    app: &mut App,
    (width, height): (u16, u16),
    text: &str,
    skip: usize,
) -> (ratatui::style::Color, bool) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    app.terminal_area = Rect::new(0, 0, width, height);
    terminal.draw(|f| render_dashboard(f, app)).unwrap();
    let buffer = terminal.backend().buffer();
    let row = |y| -> String { (0..width).map(|x| buffer[(x, y)].symbol()).collect() };
    let (at, y) = (0..height)
        .find_map(|y| row(y).find(text).map(|at| (row(y)[..at].width(), y)))
        .unwrap_or_else(|| panic!("no {text:?}"));
    let cell = &buffer[((at + skip) as u16, y)];
    (cell.fg, cell.modifier.contains(Modifier::DIM))
}

fn help_screen(width: u16, height: u16) -> Vec<String> {
    let mut app = graph_app();
    app.show_help = true;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| ui(f, &mut app)).unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect()
}

#[test]
fn help_fits_the_whole_legend_in_an_80x24_frame() {
    [24, 28].into_iter().for_each(|height| {
        let screen = help_screen(80, height).join("\n");
        let entries = [
            "● working",
            "◆ waiting",
            "▲ check",
            "✓ done",
            "◌ idle",
            "○ ended",
            "1 2 3 spawn order",
            "Home/End · First/last row",
            "+/- · Cards/rows",
            "Space · Show/hide details",
            "Esc · Close, clear, all trees",
            "n · Next agent that needs you",
            "/ · Filter by name, role, task",
            "q · Quit",
            "any key to close",
        ];
        entries.into_iter().for_each(|entry| {
            assert!(screen.contains(entry), "{entry}: {screen}");
        });
    });
}

fn waits(app: &mut App, panes: &[(&str, u64)]) {
    panes.iter().for_each(|(pane, minutes)| {
        app.all_agents
            .iter_mut()
            .chain(&mut app.orchestrator_candidates)
            .filter(|agent| agent.pane_id == *pane)
            .for_each(|agent| {
                agent.status = Some(AgentStatus::Waiting);
                agent.status_ts = Some(now() - 60 * minutes);
            });
    });
    app.apply_filters();
}

fn at(app: &App) -> (u16, isize) {
    let selected = app.graph.selected.as_ref().unwrap();
    let place = app.graph.layout.of(selected).unwrap();
    (place.x, place.y as isize - app.graph.offset)
}

fn is_on_screen(app: &App) -> bool {
    (0..app.graph.view.1 as isize).contains(&at(app).1)
}

#[test]
fn cards_come_first_and_plus_and_minus_switch_without_moving_the_selection() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%2"));
    let cards = draw(&mut app, 80, 24);
    assert!(line(&cards, "◆ design").contains("╭ ◆ design ─"));

    press(&mut app, KeyCode::Char('-'));
    let rows = draw(&mut app, 80, 24);
    assert!(line(&rows, "◆ design").contains("─ ◆ design  "));
    assert!(draw(&mut app, 160, 24)[23].contains("+/- Cards"));
    assert_eq!(app.graph.selected, Some(pane_id("%2")));

    press(&mut app, KeyCode::Char('+'));
    assert_eq!(draw(&mut app, 80, 24), cards);
}

#[test]
fn a_card_and_a_row_show_the_pull_request_or_else_the_role() {
    use crate::command::dashboard::row_meta::{AgentRowMeta, Origin};
    let mut app = graph_app();
    let role = |role: &str| AgentRowMeta {
        origin: Origin::Manual,
        role: Some(role.to_string()),
        model: None,
        effort: None,
        is_orchestrator: false,
    };
    app.row_meta.insert("%2".to_string(), role("developer"));
    app.row_meta.insert("%3".to_string(), role("reviewer"));
    let path = PathBuf::from("/tmp/webapp__worktrees/design");
    app.git_statuses.insert(
        path.clone(),
        crate::git::GitStatus {
            branch: Some("feat/design".to_string()),
            ..Default::default()
        },
    );
    let pr = crate::github::PrSummary {
        number: 171,
        title: "feat: retry exports".to_string(),
        state: "OPEN".to_string(),
        is_draft: false,
        checks: Some(crate::github::CheckState::Success),
        check_meta: None,
        url: None,
        closing_issues: Vec::new(),
    };
    app.set_pr(&path, "feat/design", pr);

    let lines = draw(&mut app, 80, 45);
    assert!(line(&lines, "waiting 5m").contains("#171 checks pass"));
    assert!(line(&lines, "┤ check 5m").contains("reviewer"));

    app.graph_command(GraphCommand::Rows);
    let lines = draw(&mut app, 80, 45);
    assert!(line(&lines, "◆ design").contains("#171 pass"));
    assert!(line(&lines, "▲ review-206").contains("reviewer"));
}

#[test]
fn failing_checks_have_a_number_only_when_it_is_certain() {
    use crate::github::{CheckState, PrSummary};
    let mut app = graph_app();
    let path = PathBuf::from("/tmp/webapp__worktrees/design");
    app.git_statuses.insert(
        path.clone(),
        crate::git::GitStatus {
            branch: Some("feat/design".to_string()),
            ..Default::default()
        },
    );
    [(5, "#171 1 check failing"), (2, "#171 checks failing")]
        .into_iter()
        .for_each(|(passed, words)| {
            let pr = PrSummary {
                number: 171,
                title: "feat: retry exports".to_string(),
                state: "OPEN".to_string(),
                is_draft: false,
                checks: Some(CheckState::Failure { passed, total: 6 }),
                check_meta: None,
                url: None,
                closing_issues: Vec::new(),
            };
            app.set_pr(&path, "feat/design", pr);
            assert!(line(&draw(&mut app, 80, 45), "waiting 5m").contains(words));
        });
}

#[test]
fn a_wide_name_is_cut_and_leaves_the_columns_in_line() {
    let mut app = graph_app();
    app.graph_command(GraphCommand::Rows);
    let lines = draw(&mut app, 80, 45);
    let wide = line(&lines, "修正");
    assert!(wide.contains('…'), "{wide}");
    assert_eq!(
        column(wide, "working 5m"),
        column(line(&lines, "◆ design"), "waiting 5m")
    );
}

#[test]
fn ended_agents_are_one_line_that_keys_and_clicks_open_and_close() {
    let records = [
        record("r1", "split-config", "@1", 5 * HOUR),
        record("r2", "old-docs", "@1", 6 * HOUR),
    ];
    let mut app = with_history(&records, None);
    let is_open = |app: &mut App| draw(app, 80, 45).join("\n").contains("split-config");
    line(&draw(&mut app, 80, 45), "2 ended");
    assert!(!is_open(&mut app));

    app.graph.selected = Some(stack_id("@1"));
    press(&mut app, KeyCode::Char('l'));
    assert!(is_open(&mut app));
    press(&mut app, KeyCode::Char('l'));
    assert!(matches!(app.graph.selected, Some(NodeId::Run(_))));
    press(&mut app, KeyCode::Char('h'));
    assert!(!is_open(&mut app));
    assert_eq!(app.graph.selected, Some(stack_id("@1")));

    press(&mut app, KeyCode::Enter);
    assert!(is_open(&mut app));
    press(&mut app, KeyCode::Enter);
    assert!(!is_open(&mut app));

    click_on(&mut app, (80, 45), "2 ended");
    assert!(is_open(&mut app));
    click_on(&mut app, (80, 45), "2 ended");
    assert!(!is_open(&mut app));
}

fn mouse(app: &mut App, kind: MouseEventKind, (column, row): (u16, u16)) {
    let event = MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse_event(app, event);
}

fn click_on(app: &mut App, (width, height): (u16, u16), text: &str) {
    let lines = draw(app, width, height);
    let row = lines.iter().position(|line| line.contains(text)).unwrap();
    let place = (column(&lines[row], text) as u16, row as u16);
    mouse(app, MouseEventKind::Down(MouseButton::Left), place);
}

#[test]
fn a_click_selects_what_is_under_it_and_the_wheel_moves() {
    let mut app = graph_app();
    let size = (80, 45);
    click_on(&mut app, size, "▲ review-206");
    assert_eq!(app.graph.selected, Some(pane_id("%3")));
    click_on(&mut app, size, "● webapp-orch");
    assert_eq!(app.graph.selected, Some(root_id("@1")));
    assert_eq!(app.active_tab, DashboardTab::Graph);

    mouse(&mut app, MouseEventKind::ScrollDown, (40, 20));
    assert_eq!(app.graph.selected, Some(pane_id("%2")));
    mouse(&mut app, MouseEventKind::ScrollUp, (40, 20));
    assert_eq!(app.graph.selected, Some(root_id("@1")));

    click_on(&mut app, size, "1 need you");
    assert_eq!(app.graph.selected, Some(pane_id("%2")));
}

#[test]
fn n_goes_to_the_longest_wait_then_the_next_and_starts_over() {
    let mut app = crowd(3, 3);
    waits(&mut app, &[("%102", 5), ("%203", 40), ("%301", 12)]);
    line(&draw(&mut app, 80, 24), "◆ 3 need you (n)");
    app.graph.folded.insert(root_id("@2"));
    app.graph.arrange();

    let mut next = || {
        press(&mut app, KeyCode::Char('n'));
        let lines = draw(&mut app, 80, 24);
        assert!(is_on_screen(&app));
        (app.graph.selected.clone().unwrap(), lines[2].clone())
    };
    let steps = [next(), next(), next(), next()];

    let expected = [
        ("%203", "◆ 1 of 3 need you"),
        ("%301", "◆ 2 of 3 need you"),
        ("%102", "◆ 3 of 3 need you"),
        ("%203", "◆ 1 of 3 need you"),
    ];
    steps
        .iter()
        .zip(expected)
        .for_each(|(step, (pane, header))| {
            assert_eq!(step.0, pane_id(pane));
            assert!(step.1.contains(header), "{}", step.1);
        });
    assert!(app.graph.folded.is_empty());
}

#[test]
fn n_does_nothing_when_nobody_waits() {
    let mut app = crowd(2, 2);
    app.graph.selected = Some(pane_id("%201"));
    press(&mut app, KeyCode::Char('n'));
    let lines = draw(&mut app, 80, 24);
    assert_eq!(app.graph.selected, Some(pane_id("%201")));
    assert!(!lines.join("\n").contains("eed you"));
}

#[test]
fn an_agent_put_to_sleep_while_it_waits_no_longer_needs_you() {
    let mut app = crowd(2, 2);
    waits(&mut app, &[("%102", 5), ("%201", 3)]);
    line(&draw(&mut app, 80, 24), "◆ 2 need you (n)");
    app.sleeping_pane_ids.insert("%102".to_string());
    let lines = draw(&mut app, 80, 24);
    line(&lines, "◆ 1 need you (n)");
    line(&lines, "stale");
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.graph.selected, Some(pane_id("%201")));
}

#[test]
fn the_edge_lines_count_the_agents_out_of_view_and_who_waits_there() {
    let mut app = crowd(4, 4);
    waits(&mut app, &[("%401", 5), ("%402", 5)]);
    app.graph.selected = Some(root_id("@1"));
    app.graph_command(GraphCommand::Rows);
    let lines = draw(&mut app, 80, 15);
    let drawn = lines.iter().filter(|line| line.contains("task-")).count();
    let below = format!("{} agents below · 2 waiting", 16 - drawn);
    line(&lines, &below);

    app.graph_command(GraphCommand::Last);
    let lines = draw(&mut app, 80, 15);
    assert!(lines[3].contains("agents above"), "{}", lines[3]);
    assert!(!lines.join("\n").contains("below"));
}

const SCREENS: [(u16, u16); 2] = [(80, 24), (160, 45)];

fn settled(width: u16, height: u16) -> App {
    let mut app = crowd(8, 6);
    app.graph.selected = Some(pane_id("%503"));
    app.graph.view = (width, height);
    app.graph.arrange();
    draw(&mut app, width, height);
    assert!(is_on_screen(&app));
    app
}

fn column_of(app: &App, id: &NodeId) -> Option<u16> {
    app.graph.layout.of(id).map(|place| place.x)
}

#[test]
fn an_agent_that_comes_or_goes_above_leaves_the_selection_where_it_was() {
    SCREENS.into_iter().for_each(|(width, height)| {
        [Density::Cards, Density::Rows]
            .into_iter()
            .for_each(|density| {
                let mut app = settled(width, height);
                app.graph.density = density;
                app.graph.arrange();
                draw(&mut app, width, height);
                let before = at(&app);

                let late = agent("%599", "late", "/tmp/app__worktrees/late", Some("@5"));
                app.run_started.insert("%599".to_string(), 1);
                app.all_agents.push(late);
                app.apply_filters();
                draw(&mut app, width, height);
                assert_eq!(app.graph.selected, Some(pane_id("%503")));
                assert_eq!(at(&app), before);

                app.all_agents
                    .retain(|agent| !["%599", "%501", "%502"].contains(&agent.pane_id.as_str()));
                app.apply_filters();
                draw(&mut app, width, height);
                assert_eq!(at(&app), before);
                assert_eq!(app.graph.density, density);
            });
    });
}

#[test]
fn the_selection_keeps_its_line_when_more_goes_above_it_than_was_scrolled() {
    let mut app = crowd(1, 12);
    app.graph_command(GraphCommand::Rows);
    app.graph.selected = Some(pane_id("%112"));
    app.graph.view = (80, 24);
    app.graph.arrange();
    draw(&mut app, 80, 24);
    let before = at(&app);

    app.all_agents
        .retain(|agent| ["%100", "%112"].contains(&agent.pane_id.as_str()));
    app.apply_filters();
    draw(&mut app, 80, 24);

    assert!(app.graph.offset < 0);
    assert_eq!(at(&app), before);
}

fn tree_columns(app: &App) -> Vec<Option<u16>> {
    (1..=8)
        .map(|o| column_of(app, &root_id(&format!("@{o}"))))
        .collect()
}

fn stop(app: &mut App, orchestrator: usize) {
    let pane = format!("%{orchestrator}00");
    app.all_agents.retain(|agent| agent.pane_id != pane);
    app.orchestrator_candidates = app.all_agents.clone();
    app.orchestrator_windows[orchestrator - 1].running = false;
    app.apply_filters();
}

const HALVES: [Option<u16>; 8] = [
    Some(1),
    Some(1),
    Some(1),
    Some(1),
    Some(81),
    Some(81),
    Some(81),
    Some(81),
];

#[test]
fn a_tree_that_comes_or_goes_leaves_the_others_in_their_column() {
    let mut app = settled(160, 45);
    assert_eq!(tree_columns(&app), HALVES);

    app.all_agents
        .push(agent("%900", "aaa-orch", "/tmp/aaa", None));
    app.orchestrator_candidates = app.all_agents.clone();
    app.orchestrator_windows
        .push(window("@9", "aaa-orch", "%900", true));
    app.apply_filters();
    assert_eq!(tree_columns(&app), HALVES);
    assert!(app.graph.layout.of(&root_id("@9")).is_some());

    app.orchestrator_windows
        .retain(|window| window.id.as_deref() != Some("@5"));
    app.all_agents
        .retain(|agent| !agent.pane_id.starts_with("%5"));
    app.orchestrator_candidates = app.all_agents.clone();
    app.apply_filters();
    let mut after = HALVES;
    after[4] = None;
    assert_eq!(tree_columns(&app), after);
}

#[test]
fn a_tree_that_moves_in_the_order_leaves_every_tree_in_its_column() {
    let mut app = settled(160, 45);
    let order = |app: &App| -> Vec<NodeId> {
        let tree = app.graph.tree.as_ref().unwrap();
        tree.roots.iter().map(|root| root.id.clone()).collect()
    };
    let before = order(&app);
    [5, 1].into_iter().for_each(|orchestrator| {
        stop(&mut app, orchestrator);
        assert_ne!(order(&app), before);
        assert_eq!(tree_columns(&app), HALVES);
    });
}

#[test]
fn only_a_change_of_what_is_shown_chooses_the_columns_again() {
    let mut app = settled(160, 45);
    (10..40).for_each(|a| {
        let path = format!("/tmp/app__worktrees/late-{a}");
        let late = agent(&format!("%1{a}"), &format!("late-{a}"), &path, Some("@1"));
        app.all_agents.push(late);
    });
    waits(&mut app, &[("%602", 5)]);
    assert_eq!(tree_columns(&app), HALVES);

    app.graph_command(GraphCommand::Select(pane_id("%601")));
    app.graph_command(GraphCommand::Unfold);
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.graph.selected, Some(pane_id("%602")));
    assert_eq!(tree_columns(&app), HALVES);

    app.graph_command(GraphCommand::Rows);
    assert_ne!(tree_columns(&app), HALVES);
}

#[test]
fn the_other_trees_fill_both_columns_when_the_one_on_show_goes_away() {
    let mut app = settled(160, 45);
    app.graph_command(GraphCommand::ToggleTree);
    app.orchestrator_windows
        .retain(|window| window.id.as_deref() != Some("@5"));
    app.all_agents
        .retain(|agent| !agent.pane_id.starts_with("%5"));
    app.orchestrator_candidates = app.all_agents.clone();
    app.apply_filters();
    assert_eq!(app.graph.only, None);
    assert!(tree_columns(&app).contains(&Some(81)));
}

#[test]
fn a_selected_agent_that_ends_stays_on_its_line_in_the_opened_ended_line() {
    let mut app = settled(80, 24);
    let line_before = at(&app).1;
    let run = RunRecord {
        worktree_path: "/tmp/app__worktrees/task-5-3".into(),
        ..record("r5", "task-5-3", "@5", 0)
    };
    let open = RunRecord {
        ended_at: None,
        ..run.clone()
    };
    app.runs_cache = CachedRunsIndex::fake(&[open], None);
    app.apply_filters();

    app.runs_cache = CachedRunsIndex::fake(&[run], None);
    app.all_agents.retain(|agent| agent.pane_id != "%503");
    app.apply_filters();
    draw(&mut app, 80, 24);

    assert_eq!(app.graph.selected, Some(NodeId::Run("r5".to_string())));
    assert!(app.graph.open_stacks.contains(&stack_id("@5")));
    assert_eq!(at(&app).1, line_before);
}

#[test]
fn every_size_down_to_40x10_draws_the_tree_in_cards_and_rows() {
    let sizes = [(160, 45), (80, 24), (60, 20), (40, 10)];
    sizes.into_iter().for_each(|(width, height)| {
        [Density::Cards, Density::Rows]
            .into_iter()
            .for_each(|density| {
                let mut app = graph_app();
                app.graph.density = density;
                app.graph.selected = Some(pane_id("%2"));
                app.graph.arrange();
                let lines = draw(&mut app, width, height);
                line(&lines, "◆ design");
                line(&lines, "waiting 5m");
                line(&lines, "need you");
            });
    });
    let lines = draw(&mut graph_app(), 39, 10);
    line(&lines, "Graph needs 40x10.");
}

#[test]
fn every_state_has_its_own_mark_and_its_color_in_light_and_dark() {
    use crate::config::{ThemeMode, ThemeScheme};
    use crate::ui::theme::ThemePalette;
    [ThemeMode::Dark, ThemeMode::Light]
        .into_iter()
        .for_each(|mode| {
            let mut app = with_history(&[record("r1", "split-config", "@1", HOUR)], None);
            app.palette = ThemePalette::for_scheme(ThemeScheme::Default, mode);
            app.all_agents
                .iter_mut()
                .filter(|agent| agent.pane_id == "%6")
                .for_each(|agent| agent.status = Some(AgentStatus::Done));
            app.graph.open_stacks.insert(stack_id("@1"));
            app.graph.density = Density::Rows;
            app.apply_filters();
            let palette = ThemePalette::for_scheme(ThemeScheme::Default, mode);
            let expected = [
                ("● fleet-main", palette.info),
                ("◆ design", palette.accent),
                ("▲ review-206", palette.warning),
                ("✓ solo", palette.success),
                ("○ split-config", palette.success),
                ("○ mobile-orch", palette.dimmed),
            ];
            expected.into_iter().for_each(|(text, color)| {
                assert_eq!(style_at(&mut app, text, 0).0, color, "{text}");
            });
        });
}

#[test]
fn an_idle_graph_reads_no_pane_and_keeps_its_layout() {
    let mux = std::sync::Arc::new(TestMux::default());
    let mut app = graph_app();
    app.mux = mux.clone();
    draw(&mut app, 80, 24);
    app.preview_pane_id = Some("%2".to_string());
    app.graph.layout.height = 9_999;

    app.refresh_preview();
    draw(&mut app, 80, 24);
    draw(&mut app, 80, 24);

    let captures = || mux.captures.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(app.graph.layout.height, 9_999);
    assert_eq!(captures(), 0);
    app.active_tab = DashboardTab::Agents;
    app.refresh_preview();
    assert_eq!(captures(), 1);
}

fn asking() -> (App, std::sync::Arc<TestMux>) {
    let mux = std::sync::Arc::new(TestMux::default());
    *mux.screen.lock().unwrap() = Some(CLAUDE_DIALOG.to_string());
    let mut app = graph_app();
    app.mux = mux.clone();
    app.graph.selected = Some(pane_id("%2"));
    draw(&mut app, 160, 45);
    press(&mut app, KeyCode::Char(' '));
    (app, mux)
}

fn selected_fields(app: &App) -> Vec<Field> {
    fields(app, app.graph.selected_row().unwrap())
}

fn kinds(fields: &[Field]) -> Vec<&'static str> {
    fields
        .iter()
        .map(|field| match field {
            Field::State { .. } => "state",
            Field::Task(_) => "task",
            Field::Note(_) => "note",
            Field::Ask { .. } => "ask",
            Field::Pr(_) => "pr",
            Field::Branch(_) => "branch",
            Field::Agent(_) => "agent",
            Field::Project(_) => "project",
            Field::SpawnedBy(_) => "spawned by",
            Field::Order(_) => "order",
            Field::Started(_) => "started",
            Field::Ended { .. } => "ended",
            Field::Life(_) => "life",
            Field::Agents(_) => "agents",
        })
        .collect()
}

fn kinds_of(app: &mut App, id: NodeId) -> Vec<&'static str> {
    app.graph.selected = Some(id);
    kinds(&selected_fields(app))
}

#[test]
fn the_fields_of_a_node_follow_what_it_is() {
    let mut app = graph_app();
    app.run_started.insert("%1".to_string(), now() - HOUR);
    app.run_started.insert("%2".to_string(), now() - 60);
    app.apply_filters();
    let waiting = [
        "state",
        "task",
        "ask",
        "pr",
        "project",
        "spawned by",
        "order",
        "started",
        "life",
    ];
    assert_eq!(kinds_of(&mut app, pane_id("%2")), waiting);
    assert_eq!(
        kinds_of(&mut app, pane_id("%6")),
        ["state", "task", "pr", "project"]
    );
    assert_eq!(
        kinds_of(&mut app, root_id("@1")),
        ["state", "task", "agent", "project", "started", "agents"]
    );
    let none = kinds_of(&mut app, NodeId::NoOrchestrator);
    assert_eq!(none, ["note", "agents"]);

    let mut app = ended_app();
    app.graph.open_stacks.insert(stack_id("@1"));
    app.graph.arrange();
    let ended = [
        "state",
        "task",
        "branch",
        "agent",
        "project",
        "spawned by",
        "order",
        "started",
        "ended",
        "life",
    ];
    assert_eq!(kinds_of(&mut app, NodeId::Run("r1".to_string())), ended);
}

#[test]
fn a_waiting_agent_shows_its_question_and_no_key_answers_it() {
    let (mut app, mux) = asking();
    let lines = draw(&mut app, 160, 45);
    for text in [
        "Do you want to proceed?",
        "touch probe-file.txt",
        "1 Yes",
        "4 No",
        "Enter opens the agent to answer.",
    ] {
        line(&lines, text);
    }
    let lines = draw(&mut app, 80, 24);
    line(&lines, "2 Yes, and always allow");
    line(&lines, "4 No");
    line(&lines, "touch probe-file.txt");
    assert!(!lines.join("\n").contains("Bash command"));

    "1234y"
        .chars()
        .for_each(|key| press(&mut app, KeyCode::Char(key)));
    assert!(mux.sent_keys.lock().unwrap().is_empty());
    assert!(app.graph.details);
    assert_eq!(app.graph.selected, Some(pane_id("%2")));
}

#[test]
fn only_open_details_on_a_waiting_agent_read_its_pane() {
    let (mut app, mux) = asking();
    let captures = || mux.captures.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(captures(), 1);
    app.refresh_preview();
    assert_eq!(captures(), 2);
    app.graph.selected = Some(pane_id("%3"));
    app.refresh_preview();
    press(&mut app, KeyCode::Char(' '));
    app.graph.selected = Some(pane_id("%2"));
    app.refresh_preview();
    assert_eq!(captures(), 2);
    assert_eq!(app.graph.dialog, None);
}

#[test]
fn without_a_readable_dialog_the_details_show_the_waiting_reason() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%2"));
    press(&mut app, KeyCode::Char(' '));
    let ask = selected_fields(&app)
        .into_iter()
        .find(|field| matches!(field, Field::Ask { .. }));
    assert_eq!(
        ask,
        Some(Field::Ask {
            question: "Permission: run the migration".to_string(),
            detail: Vec::new(),
            options: Vec::new(),
            is_waiting: true,
        })
    );
}

#[test]
fn every_option_of_a_dialog_shows_in_the_sheet_and_the_panel() {
    for (width, height) in [(80, 24), (160, 45)] {
        let (mut app, _mux) = asking();
        let lines = draw(&mut app, width, height).join("\n");
        assert!(lines.contains("4 No"), "{width}x{height}:\n{lines}");
    }
}

#[test]
fn a_long_dialog_leaves_room_for_its_options_in_the_panel() {
    let (mut app, mux) = asking();
    let more: String = (0..60).map(|n| format!("   echo step-{n}\n")).collect();
    let long = CLAUDE_DIALOG.replace("touch probe-file.txt\n", &format!("first\n{more}"));
    *mux.screen.lock().unwrap() = Some(long);
    app.graph.dialog = None;
    app.read_graph_dialog();

    let lines = draw(&mut app, 160, 30).join("\n");

    assert!(lines.contains('…'), "{lines}");
    assert!(lines.contains("4 No"), "{lines}");
    assert!(
        lines.contains("Enter opens the agent to answer."),
        "{lines}"
    );
}

#[test]
fn the_sheet_names_the_file_of_a_file_dialog() {
    let (mut app, mux) = asking();
    let dialog = CLAUDE_DIALOG.replace("Bash command", "Edit file");
    let dialog = dialog.replace("Create empty probe file", "src/main.rs");
    *mux.screen.lock().unwrap() = Some(dialog);
    app.graph.dialog = None;
    app.read_graph_dialog();

    let lines = draw(&mut app, 80, 24).join("\n");

    assert!(lines.contains("Edit file · src/main.rs"), "{lines}");
}

#[test]
fn a_short_sheet_drops_the_last_details() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%2"));
    press(&mut app, KeyCode::Char(' '));
    let tall = draw(&mut app, 80, 24).join("\n");
    assert!(tall.contains("Spawned by   webapp-orch"));
    let short = draw(&mut app, 80, 12).join("\n");
    assert!(short.contains("Permission: run the migration"));
    assert!(!short.contains("Spawned by"));
}

#[test]
fn the_details_draw_at_every_size() {
    let (mut app, _mux) = asking();
    let wide = draw(&mut app, 160, 45);
    assert_eq!(column(line(&wide, "Esc closes"), "╰"), 112);
    line(&wide, "╭ design ─");
    let narrow = draw(&mut app, 80, 24);
    assert_eq!(column(line(&narrow, "Esc closes"), "╰"), 0);
    line(&narrow, "╭ design ─");
    for (width, height) in [(60, 20), (40, 10)] {
        line(&draw(&mut app, width, height), "Esc closes");
    }
    let small = draw(&mut app, 39, 10).join("\n");
    assert!(small.contains("Graph needs 40x10."), "{small}");
}

#[test]
fn the_panel_slides_the_graph_off_the_selected_tree() {
    let mut app = crowd(2, 3);
    draw(&mut app, 160, 45);
    app.graph.selected = Some(root_id("@2"));
    app.graph.arrange();
    let height = app.graph.layout.height;
    press(&mut app, KeyCode::Char(' '));
    let lines = draw(&mut app, 160, 45);
    let row = line(&lines, "task-2-1");
    assert!(column(row, "task-2-1") < 112, "{row}");
    assert_eq!(app.graph.layout.height, height);

    click_on(&mut app, (160, 45), "task-2-2");
    assert_eq!(app.graph.selected, Some(pane_id("%202")));
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), (130, 10));
    assert_eq!(app.graph.selected, Some(pane_id("%202")));
}

#[test]
fn esc_closes_the_details_then_clears_the_filter_then_shows_all_trees() {
    let mut app = graph_app();
    draw(&mut app, 80, 24);
    app.graph.selected = Some(pane_id("%2"));
    app.graph_command(GraphCommand::ToggleTree);
    type_filter(&mut app, "design");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Char(' '));
    let footer = draw(&mut app, 80, 24)[23].clone();
    assert!(footer.contains("Space Close"), "{footer}");
    assert!(!footer.contains("Esc"), "{footer}");

    press(&mut app, KeyCode::Esc);
    assert!(!app.graph.details);
    assert_eq!(app.graph.filter, "design");
    press(&mut app, KeyCode::Esc);
    assert!(app.graph.filter.is_empty());
    assert!(app.graph.only.is_some());
    press(&mut app, KeyCode::Esc);
    assert!(app.graph.only.is_none());
}

#[test]
fn a_running_agent_hangs_below_the_agent_that_spawned_it() {
    let open = |id: &str, handle: &str, parent: Option<&str>| {
        let mut run = record(id, handle, "@1", HOUR);
        run.worktree_path = PathBuf::from(format!("/tmp/webapp__worktrees/{handle}"));
        run.ended_at = None;
        run.parent_run_id = parent.map(str::to_string);
        run
    };
    let mut app = with_history(
        &[
            open("d", "design", None),
            open("r", "review-206", Some("d")),
        ],
        None,
    );
    app.graph.selected = Some(pane_id("%3"));
    let spawner = Field::SpawnedBy("design".to_string());
    assert!(selected_fields(&app).contains(&spawner));
}
