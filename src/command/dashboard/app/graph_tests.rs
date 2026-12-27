use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend, layout::Rect, style::Modifier};
use unicode_width::UnicodeWidthStr;

use crate::command::dashboard::actions::apply_action;
use crate::command::dashboard::app::{App, DashboardTab, FilterEdit, GraphCommand};
use crate::command::dashboard::graph::NodeId;
use crate::command::dashboard::grouping::OrchestratorWindow;
use crate::command::dashboard::keymap::action_for_key;
use crate::command::dashboard::row_meta::CachedRunsIndex;
use crate::command::dashboard::ui::render_dashboard;
use crate::command::dashboard::ui::ui;
use crate::config::InputExitKey;
use crate::costs::RunRecord;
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
fn a_narrow_frame_draws_the_tree_and_the_selected_nodes_details() {
    let mut app = graph_app();
    let lines = draw(&mut app, 59, 30);
    let screen = lines.join("\n");
    assert!(line(&lines, "Agents │").contains("Graph"));
    for text in ["webapp-orch", "├─ design", "└─ review-206", "mobile-orch"] {
        assert!(screen.contains(text), "{text}");
    }
    assert!(line(&lines, "mobile-orch").contains("ended"));
    assert!(screen.contains("Task  Add retries"));
    assert!(screen.contains("Spawned 1 running"));
    assert!(screen.contains(" 1/"));
    assert!(lines[29].contains("j/k Move │ h/l Fold │ Enter Open"));
    assert!(lines[29].ends_with("? Help"));
}

#[test]
fn columns_stay_aligned_under_a_wide_character_name() {
    let mut app = graph_app();
    for width in [120, 80, 60] {
        let lines = draw(&mut app, width, 15);
        let task = column(line(&lines, "├─ design"), "Add");
        assert_eq!(column(line(&lines, "修正"), "Add"), task, "{width}");
    }
}

#[test]
fn narrow_frames_drop_columns_and_then_the_details_panel() {
    let mut app = graph_app();
    assert!(draw(&mut app, 59, 24).join("\n").contains("Task  "));
    assert!(draw(&mut app, 50, 20).join("\n").contains("Task  "));
    let lines = draw(&mut app, 40, 12);
    assert!(!lines.join("\n").contains("Task  "));
    assert!(line(&lines, "design").contains("Add"));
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
fn a_folded_node_counts_its_children_and_what_they_need() {
    let mut app = graph_app();
    draw(&mut app, 120, 15);
    app.graph.selected = Some(NodeId::Orchestrator("@1".to_string()));
    app.graph_command(GraphCommand::Fold);
    let lines = draw(&mut app, 120, 15);
    let row = line(&lines, "webapp-orch +2");
    assert!(row.contains("1 waiting, 1 check · "), "{row}");
    assert!(!lines.join("\n").contains("├─ design"));
}

#[test]
fn one_tree_view_counts_the_others_and_esc_brings_them_back() {
    let mut app = graph_app();
    draw(&mut app, 59, 30);
    app.graph.selected = Some(NodeId::Agent("%2".to_string()));
    app.graph_command(GraphCommand::ToggleTree);
    let lines = draw(&mut app, 59, 30);
    let screen = lines.join("\n");
    assert!(screen.contains("3 agents in 3 other trees. Esc shows all."));
    assert!(!screen.contains("fleet-main  "));
    assert!(screen.contains("waiting 5m · Permission: run the migration"));
    assert!(screen.contains("Spawned by webapp-orch"));
    assert!(lines[29].trim_start().starts_with("Esc All trees"));
    assert!(!lines[29].contains("This tree"));

    app.graph_command(GraphCommand::ShowAll);
    assert!(draw(&mut app, 59, 30).join("\n").contains("fleet-main"));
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
    assert!(app.graph.rows().iter().all(|row| row.child.is_none()));
    app.graph_command(GraphCommand::UnfoldAll);
    assert!(app.graph.folded.is_empty());
}

#[test]
fn movement_stops_at_both_ends() {
    let mut app = graph_app();
    let at = |app: &App| app.graph.selected_index().unwrap();
    let last = app.graph.rows().len() - 1;
    app.graph.page = 3;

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
    app.graph.selected = Some(NodeId::Run("r1".to_string()));
    let lines = draw(&mut app, 80, 15);
    let row = line(&lines, "├─ 1 split-config");
    assert!(
        row.contains("ended developer   5h  Finish split-config"),
        "{row}"
    );
    let lines = draw(&mut app, 80, 24);
    for text in [
        "ended 5h ago · last status done",
        "Task  Finish split-config",
        "developer · sonnet/medium · webapp · feat/split-config",
        "Spawned by webapp-orch · 1st of 3 · ran 1h 12m · 1st to end",
    ] {
        line(&lines, text);
    }
    assert!(
        lines[23].contains("v This tree │ f Finished: on"),
        "{}",
        lines[23]
    );

    app.graph_command(GraphCommand::Open);
    let (message, _) = app.status_message.take().unwrap();
    assert_eq!(message, "split-config ended 5h ago. Nothing to open.");

    app.graph.selected = Some(NodeId::Orchestrator("@1".to_string()));
    line(&draw(&mut app, 80, 24), "Spawned 2 running, 1 ended");
    app.graph_command(GraphCommand::Fold);
    line(&draw(&mut app, 80, 15), "webapp-orch +3");
}

#[test]
fn f_hides_ended_agents_and_moves_the_selection_beside_the_gone_row() {
    let mut app = ended_app();
    app.graph.selected = Some(NodeId::Run("r1".to_string()));

    app.graph_command(GraphCommand::ToggleFinished);
    let lines = draw(&mut app, 80, 24);
    assert!(!lines.join("\n").contains("split-config"));
    assert!(lines[23].contains("f Finished: off"));
    assert!(matches!(app.graph.selected, Some(NodeId::Agent(_))));

    app.graph_command(GraphCommand::ToggleFinished);
    line(&draw(&mut app, 80, 24), "split-config");
}

#[test]
fn an_ended_orchestrator_keeps_its_age_with_ended_agents_off() {
    let mut orchestrator = record("r9", "mobile-orch", "@1", 2 * HOUR);
    orchestrator.agent = Some("orchestrator".to_string());
    let mut app = with_history(&[orchestrator], None);

    app.graph_command(GraphCommand::ToggleFinished);

    let lines = draw(&mut app, 80, 15);
    assert!(line(&lines, "mobile-orch").contains("2h"));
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

fn pane_id(pane: &str) -> NodeId {
    NodeId::Agent(pane.to_string())
}

#[test]
fn a_filter_keeps_matching_nodes_and_their_orchestrator_row() {
    let mut app = graph_app();
    draw(&mut app, 120, 30);
    type_filter(&mut app, "REVIEW");

    assert_eq!(shown(&app), [root_id("@1"), pane_id("%3")]);
    assert_eq!(app.graph.selected, Some(pane_id("%3")));
    let lines = draw(&mut app, 120, 15);
    line(&lines, "└─ review-206");
    assert!(lines[14].contains("REVIEW"), "{}", lines[14]);
}

#[test]
fn a_filter_reads_role_project_and_task() {
    let mut app = with_history(&[record("r1", "split-config", "@1", HOUR)], None);
    draw(&mut app, 120, 30);

    type_filter(&mut app, "developer");
    assert_eq!(shown(&app), [root_id("@1"), NodeId::Run("r1".to_string())]);

    app.graph_filter(FilterEdit::Clear);
    type_filter(&mut app, "finish split");
    assert_eq!(shown(&app), [root_id("@1"), NodeId::Run("r1".to_string())]);

    app.graph_filter(FilterEdit::Clear);
    type_filter(&mut app, "webapp");
    assert!(shown(&app).contains(&pane_id("%6")));
}

#[test]
fn a_match_in_a_folded_node_shows_until_the_filter_is_cleared() {
    let mut app = graph_app();
    app.graph.folded.insert(root_id("@1"));
    type_filter(&mut app, "design");
    assert_eq!(shown(&app), [root_id("@1"), pane_id("%2")]);
    assert!(!draw(&mut app, 120, 30).join("\n").contains("webapp-orch +"));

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
    type_filter(&mut app, "wm-");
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
    type_filter(&mut app, "review");
    app.graph_filter(FilterEdit::Accept);
    app.graph_command(GraphCommand::Previous);
    assert_eq!(app.graph.selected, Some(root_id("@1")));

    press(&mut app, KeyCode::Char('/'));
    press(&mut app, KeyCode::Enter);

    assert_eq!(app.graph.selected, Some(root_id("@1")));
}

#[test]
fn backspace_widens_the_filter() {
    let mut app = graph_app();
    type_filter(&mut app, "designz");
    assert!(shown(&app).is_empty());

    press(&mut app, KeyCode::Backspace);

    assert_eq!(shown(&app), [root_id("@1"), pane_id("%2")]);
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
fn a_large_frame_draws_a_star_for_every_orchestrator() {
    let mut app = graph_app();
    app.run_started = [
        ("%2".to_string(), now() - 2 * HOUR),
        ("%3".to_string(), now() - HOUR),
    ]
    .into_iter()
    .collect();
    app.apply_filters();
    let lines = draw(&mut app, 140, 40);
    let screen = lines.join("\n");
    line(&lines, "3 orchestrators · 5 agents · 1 waiting · 1 check");
    line(
        &lines,
        "● working  ◆ waiting  ▲ check  ✓ done  ◌ idle  ○ ended, done  ○ ended",
    );
    for text in ["webapp · working", "◆", "▲", "No orchestrator   ● solo"] {
        assert!(screen.contains(text), "{text}");
    }
    assert!(!screen.contains("├─"));
    assert!(screen.contains("Task  "));
}

#[test]
fn a_ring_reads_clockwise_in_the_order_the_agents_started() {
    let mut app = crowd(1, 5);
    let lines = draw(&mut app, 80, 24);
    let at = |text: &str| {
        let row = lines.iter().position(|line| line.contains(text));
        let row = row.unwrap_or_else(|| panic!("no {text:?} in {lines:#?}"));
        (column(&lines[row], text), row)
    };
    let first = at("task-1-1 1");
    let top = at("3 task-1-3");
    let last = at("5 task-1-5");
    assert!(first.0 < top.0 && top.0 < last.0);
    assert!(top.1 < first.1 && top.1 < last.1);
}

#[test]
fn text_drawn_over_an_edge_is_not_dimmed_with_it() {
    let mut app = crowd(1, 7);
    app.graph.selected = Some(pane_id("%106"));
    let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
    app.terminal_area = Rect::new(0, 0, 140, 40);
    terminal.draw(|f| render_dashboard(f, &mut app)).unwrap();
    let dimmed: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .filter(|cell| cell.modifier.contains(Modifier::DIM))
        .map(|cell| cell.symbol())
        .filter(|symbol| symbol.chars().all(|c| c.is_alphanumeric()))
        .collect();
    assert_eq!(dimmed, "");
}

#[test]
fn the_details_status_line_keeps_its_status_color() {
    let mut app = graph_app();
    app.graph.selected = Some(pane_id("%2"));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    app.terminal_area = Rect::new(0, 0, 80, 24);
    terminal.draw(|f| render_dashboard(f, &mut app)).unwrap();
    let buffer = terminal.backend().buffer();
    let cell = (0..24)
        .find(|y| {
            let row: String = (2..9).map(|x| buffer[(x, *y)].symbol()).collect();
            row == "waiting"
        })
        .map(|y| &buffer[(2, y)])
        .expect("a status line");
    assert_eq!(cell.fg, app.palette.accent);
}

#[test]
fn an_ended_orchestrators_star_names_its_runs_project() {
    let mut app = with_history(&[record("r1", "split-config", "@9", HOUR)], None);
    app.graph.selected = Some(root_id("@9"));
    app.all_agents.retain(|agent| agent.pane_id != "%7");
    app.orchestrator_candidates = app.all_agents.clone();
    app.apply_filters();
    line(&draw(&mut app, 140, 40), "webapp · ended");
}

#[test]
fn an_80_column_frame_draws_one_star_and_chips_for_the_rest() {
    let mut app = crowd(6, 3);
    let lines = draw(&mut app, 80, 24);
    line(&lines, "◉ orch-1   ◉ orch-2 +3   ◉ orch-3 +3");
    line(&lines, "orch-1 · working");
    assert!(!lines.join("\n").contains("orch-2 · working"));

    app.graph.selected = Some(root_id("@6"));
    let lines = draw(&mut app, 80, 24);
    line(&lines, "orch-6 · working");
    line(&lines, "◉ orch-6");
}

#[test]
fn a_60_column_frame_is_still_a_star_and_a_40x10_one_is_a_tree() {
    let mut app = crowd(1, 4);
    let lines = draw(&mut app, 60, 24);
    line(&lines, "orch-1 · working");
    assert!(!lines.join("\n").contains("├─"));

    let lines = draw(&mut app, 40, 10);
    line(&lines, "├─ 1 task-1-1");
}

#[test]
fn a_large_frame_shows_as_many_stars_as_it_has_slots() {
    let mut app = crowd(6, 3);
    let screen = draw(&mut app, 140, 40).join("\n");
    assert_eq!(screen.matches("· working").count(), 6);
    assert!(!screen.contains("◉ orch-"));
}

#[test]
fn a_full_ring_shows_the_newest_and_counts_the_rest() {
    let mut app = crowd(1, 12);
    let screen = draw(&mut app, 80, 24).join("\n");
    assert!(screen.contains("+3 earlier"), "{screen}");
    assert!(screen.contains("12 task-1-12"));
    assert!(!screen.contains("task-1-2 "));

    app.graph.selected = Some(pane_id("%102"));
    let screen = draw(&mut app, 80, 24).join("\n");
    assert!(screen.contains("task-1-2 2"), "{screen}");
    assert!(screen.contains("later"));
}

#[test]
fn v_gives_one_star_the_whole_area() {
    let mut app = crowd(3, 2);
    app.graph.selected = Some(root_id("@2"));
    app.graph_command(GraphCommand::ToggleTree);
    let lines = draw(&mut app, 140, 40);
    let screen = lines.join("\n");
    assert_eq!(screen.matches("· working").count(), 1);
    line(&lines, "◉ orch-1 +2");
    assert!(!screen.contains("other tree"));
}

#[test]
fn a_folded_orchestrator_is_a_chip_and_takes_no_slot() {
    let mut app = crowd(2, 2);
    app.graph.selected = Some(root_id("@1"));
    app.graph_command(GraphCommand::Fold);
    let screen = draw(&mut app, 140, 40).join("\n");
    assert!(screen.contains("◉ orch-1 +2"), "{screen}");
    assert!(!screen.contains("task-1-1"));
    assert!(screen.contains("task-2-1"));
}

#[test]
fn a_filter_reduces_the_other_stars_agents_to_dots() {
    let mut app = crowd(2, 3);
    type_filter(&mut app, "task-1-2");
    let lines = draw(&mut app, 140, 40);
    let screen = lines.join("\n");
    line(&lines, "1 of 6 agents match");
    line(&lines, "· no match");
    assert!(screen.contains("task-1-2"));
    assert!(!screen.contains("task-1-1"));
    assert!(!screen.contains("task-2-1"));
    assert!(screen.contains("orch-2 · working"));
}

#[test]
fn spawn_numbers_stay_when_ended_agents_are_hidden() {
    let mut app = ended_app();
    app.run_started = [("%2".to_string(), now() - HOUR), ("%3".to_string(), now())]
        .into_iter()
        .collect();
    app.apply_filters();
    app.graph_command(GraphCommand::ToggleFinished);
    let lines = draw(&mut app, 80, 15);
    line(&lines, "├─ 2 design");
    line(&lines, "└─ 3 review-206");
}

#[test]
fn the_details_say_where_a_node_stands_in_the_spawn_order() {
    let mut app = crowd(1, 3);
    app.graph.selected = Some(pane_id("%102"));
    line(
        &draw(&mut app, 80, 24),
        "Spawned by orch-1 · 2nd of 3 · started 58m ago",
    );
    app.graph.selected = Some(root_id("@1"));
    line(
        &draw(&mut app, 80, 24),
        "Spawned 3 running · first 59m ago, last 57m ago",
    );
}

#[test]
fn an_unnumbered_agent_keeps_its_name_without_a_number() {
    let mut app = graph_app();
    app.graph.selected = Some(root_id("@1"));
    let lines = draw(&mut app, 80, 24);
    line(&lines, "design");
    assert!(!lines.join("\n").contains("1 design"));
}

/// One team of 16 where agent 2 waits and agent 14 needs a check.
fn team_of_16() -> App {
    let mut app = crowd(1, 16);
    app.all_agents
        .iter_mut()
        .for_each(|agent| match agent.pane_id.as_str() {
            "%102" => agent.status = Some(AgentStatus::Waiting),
            "%114" => agent.status = Some(AgentStatus::Check),
            _ => {}
        });
    app.orchestrator_candidates = app.all_agents.clone();
    app.apply_filters();
    app
}

#[test]
fn a_waiting_agent_stays_on_the_ring_beside_the_earlier_count() {
    let mut app = team_of_16();
    for (width, height, earlier) in [(206, 55, "+3 earlier"), (80, 24, "+7 earlier")] {
        let screen = draw(&mut app, width, height).join("\n");
        assert!(screen.contains(earlier), "{screen}");
        assert!(screen.contains("task-1-2 2"), "{screen}");
        assert!(screen.contains("14 task-1-14"), "{screen}");
    }
    let screen = draw(&mut app, 140, 40).join("\n");
    assert!(screen.contains("task-1-2 2"), "{screen}");

    app.graph.selected = Some(pane_id("%104"));
    let screen = draw(&mut app, 206, 55).join("\n");
    assert!(screen.contains("14 task-1-14"), "{screen}");
    assert!(screen.contains("later"), "{screen}");
}

#[test]
fn a_ring_too_small_for_every_need_counts_what_it_hides() {
    let mut app = crowd(1, 16);
    app.all_agents
        .iter_mut()
        .filter(|agent| agent.parent.is_some())
        .for_each(|agent| agent.status = Some(AgentStatus::Waiting));
    app.orchestrator_candidates = app.all_agents.clone();
    app.apply_filters();
    let lines = draw(&mut app, 80, 24);
    line(&lines, "+7 earlier ◆7");
}

#[test]
fn the_v_view_of_a_team_of_seven_keeps_every_name_whole() {
    let mut app = crowd(1, 7);
    app.graph.selected = Some(root_id("@1"));
    app.graph_command(GraphCommand::ToggleTree);
    let screen = draw(&mut app, 206, 55).join("\n");
    (1..=7).for_each(|agent| {
        assert!(screen.contains(&format!("task-1-{agent}")), "{screen}");
    });
    assert!(!screen.contains('…'), "{screen}");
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

#[test]
fn an_ended_agent_is_green_only_when_it_was_done() {
    let unknown = RunRecord {
        last_status: None,
        ..record("r2", "lost-run", "@1", 4 * HOUR)
    };
    let mut app = with_history(
        &[record("r1", "split-config", "@1", 5 * HOUR), unknown],
        None,
    );
    let (success, text, dimmed) = (app.palette.success, app.palette.text, app.palette.dimmed);
    // A done one has a green mark, any other ending a quiet text one.
    assert_eq!(style_at(&mut app, "split-config 1 ○", 15), (success, false));
    assert_eq!(style_at(&mut app, "lost-run 2⠐○", 11), (text, true));
    // Names are quiet text either way, and numbers stay dimmed.
    assert_eq!(style_at(&mut app, "split-config 1", 0), (text, true));
    assert_eq!(style_at(&mut app, "lost-run", 0), (text, true));
    assert_eq!(style_at(&mut app, "split-config 1", 13), (dimmed, false));
}

#[test]
fn the_selected_agents_number_is_text() {
    let mut app = crowd(1, 3);
    app.graph.selected = Some(pane_id("%102"));
    let text = app.palette.text;
    assert_eq!(style_at(&mut app, "2 task-1-2", 0).0, text);
}

/// The colors and dimness of the braille cells on a 140x40 frame.
fn braille_styles(app: &mut App) -> Vec<(ratatui::style::Color, bool)> {
    let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
    app.terminal_area = Rect::new(0, 0, 140, 40);
    terminal.draw(|f| render_dashboard(f, app)).unwrap();
    let cells = terminal.backend().buffer().content.iter();
    cells
        .filter(|cell| {
            cell.symbol()
                .starts_with(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
        })
        .map(|cell| (cell.fg, cell.modifier.contains(Modifier::DIM)))
        .collect()
}

#[test]
fn an_edge_to_an_ended_agent_says_how_it_ended() {
    let unknown = RunRecord {
        last_status: None,
        ..record("r2", "lost-run", "@1", 4 * HOUR)
    };
    let mut app = crowd(2, 0);
    app.runs_cache = CachedRunsIndex::fake(
        &[record("r1", "split-config", "@1", 5 * HOUR), unknown],
        None,
    );
    app.apply_filters();
    let (success, dimmed) = (app.palette.success, app.palette.dimmed);
    app.graph.selected = Some(root_id("@2"));
    let styles = braille_styles(&mut app);
    assert!(styles.contains(&(success, true)) && styles.contains(&(dimmed, false)));
    assert!(!styles.contains(&(success, false)));
    app.graph.selected = Some(root_id("@1"));
    let styles = braille_styles(&mut app);
    assert!(styles.contains(&(success, false)) && !styles.contains(&(success, true)));
}

/// One live orchestrator, one that ended, and an ended run that had none.
fn quiet_app() -> App {
    let loose = RunRecord {
        spawned_by: None,
        ..record("r2", "lost-run", "@9", 4 * HOUR)
    };
    let mut app = crowd(1, 1);
    app.runs_cache =
        CachedRunsIndex::fake(&[record("r1", "split-config", "@9", 5 * HOUR), loose], None);
    app.apply_filters();
    app.graph.selected = Some(root_id("@1"));
    app
}

#[test]
fn an_ended_orchestrator_is_quiet_on_its_star_and_its_chip() {
    let mut app = quiet_app();
    let text = app.palette.text;
    assert_eq!(style_at(&mut app, "webapp-orch", 0), (text, true));
    assert!(braille_styles(&mut app).contains(&(text, true)));
    assert_eq!(style_in(&mut app, (80, 24), "webapp-orch", 0), (text, true));
}

#[test]
fn an_ended_agent_in_the_strip_is_quiet_beside_its_mark() {
    let mut app = quiet_app();
    let (success, text) = (app.palette.success, app.palette.text);
    assert_eq!(style_at(&mut app, "lost-run", 0), (text, true));
    assert_eq!(style_at(&mut app, "○ lost-run", 0), (success, false));
}

#[test]
fn v_shows_the_star_of_a_folded_orchestrator() {
    let mut app = crowd(3, 4);
    app.graph.selected = Some(root_id("@2"));
    app.graph_command(GraphCommand::Fold);
    app.graph_command(GraphCommand::ToggleTree);
    line(&draw(&mut app, 100, 30), "4 task-2-4");
}

#[test]
fn the_v_view_of_a_big_team_keeps_every_name_whole() {
    let big = [(140, 40, 16), (140, 40, 18), (206, 55, 16), (206, 55, 18)];
    big.into_iter().for_each(|(width, height, agents)| {
        let mut app = crowd(1, agents);
        app.graph.only = Some(root_id("@1"));
        let screen = draw(&mut app, width, height).join("\n");
        (1..=agents).for_each(|agent| {
            assert!(screen.contains(&format!("task-1-{agent}")), "{screen}");
        });
    });
}

/// The whole screen with the Help popup over it.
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
            "· working",
            "· waiting",
            "· check",
            "· done",
            "· idle",
            "· ended, done",
            "○ · ended",
            "1 2 3 · spawn order",
            "any key to close",
        ];
        entries.into_iter().for_each(|entry| {
            assert!(screen.contains(entry), "{entry}: {screen}");
        });
    });
}

#[test]
fn help_keeps_one_entry_on_a_row_where_the_list_fits() {
    let lines = help_screen(80, 29);
    let working = line(&lines, "●  · working");
    assert!(!working.contains("waiting"), "{working}");
    line(&lines, "1 2 3  · spawn order");
}
