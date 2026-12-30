use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::actions::Action;
use super::app::{BotSection, BotsCommand, GraphCommand};
use crate::config::InputExitKey;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    DashboardNormal,
    DashboardInput,
    DashboardFilter,
    WorktreeNormal,
    WorktreeFilter,
    UsageNormal,
    CostsNormal,
    GraphNormal,
    GraphFilter,
    BotsNormal,
    ChatNormal,
    BotChatNormal,
    BotWorkNormal,
    BotPageNormal,
    DiffNormal,
    Patch,
    Comment,
}

pub fn action_for_key(ctx: Context, key: KeyEvent, exit_key: InputExitKey) -> Option<Action> {
    match ctx {
        Context::DashboardNormal => dashboard_normal_key(key),
        Context::DashboardInput => dashboard_input_key(key, exit_key),
        Context::DashboardFilter => dashboard_filter_key(key),
        Context::WorktreeNormal => worktree_normal_key(key),
        Context::WorktreeFilter => dashboard_filter_key(key),
        Context::UsageNormal => usage_normal_key(key),
        Context::CostsNormal => costs_normal_key(key),
        Context::GraphNormal => graph_normal_key(key),
        Context::GraphFilter => dashboard_filter_key(key),
        Context::BotsNormal => bots_normal_key(key),
        Context::ChatNormal => chat_normal_key(key),
        Context::BotChatNormal => bot_chat_normal_key(key),
        Context::BotWorkNormal => bot_work_normal_key(key),
        Context::BotPageNormal => bot_page_normal_key(key),
        Context::DiffNormal => diff_normal_key(key),
        Context::Patch => patch_key(key),
        Context::Comment => comment_key(key),
    }
}

fn dashboard_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Next),
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::Previous)
        }
        KeyCode::Char('j') | KeyCode::Down => Some(Action::Next),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::Previous),
        KeyCode::Enter => Some(Action::EnterInputMode),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Char('s') => Some(Action::CycleSortMode),
        KeyCode::Char('i') => Some(Action::EnterInputMode),
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPreviewUp)
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPreviewDown)
        }
        KeyCode::Char('u') => Some(Action::ResurrectSelected),
        KeyCode::Char('U') => Some(Action::ResurrectAll),
        KeyCode::Char('+') | KeyCode::Char('=') => Some(Action::IncreasePreviewSize),
        KeyCode::Char('-') | KeyCode::Char('_') => Some(Action::DecreasePreviewSize),
        KeyCode::Char('d') => Some(Action::LoadWipDiff),
        KeyCode::Char('v') => Some(Action::ViewInGraph),
        KeyCode::Char('c') => Some(Action::SendCommitDashboard),
        KeyCode::Char('m') => Some(Action::TriggerMergeDashboard),
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('C') => Some(Action::ToggleCodemaxxing),
        KeyCode::Char('/') => Some(Action::EnterFilterMode),
        KeyCode::Char('o') => Some(Action::OpenPr),
        KeyCode::Char('O') => Some(Action::OpenPrChecks),
        KeyCode::Char('n') => Some(Action::LaunchOrchestrator),
        KeyCode::Char('b') => Some(Action::ShowBaseBranchPicker),
        KeyCode::Char('g') => Some(Action::OpenRemoteGuide),
        KeyCode::Char('x') => Some(Action::DismissRemoteTip),
        KeyCode::Char('X') => Some(Action::KillSelected),
        KeyCode::Char('a') => Some(Action::ApproveSelected),
        KeyCode::Char('M') => Some(Action::MergePr),
        KeyCode::Char('r') => Some(Action::RemoveSelectedWorktree),
        KeyCode::Char('R') => Some(Action::StartSweep),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char('F') => Some(Action::GoToBots),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        KeyCode::Char(c @ '1'..='9') => Some(Action::SelectIndex((c as u8 - b'1') as usize)),
        _ => None,
    }
}

fn dashboard_filter_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Esc => Some(Action::ClearFilter),
        KeyCode::Enter => Some(Action::AcceptFilter),
        KeyCode::Backspace => Some(Action::FilterDeleteChar),
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char(c) => Some(Action::FilterAppendChar(c)),
        _ => None,
    }
}

fn worktree_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::WorktreeNext),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::WorktreePrevious),
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::WorktreeNext)
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::WorktreePrevious)
        }
        KeyCode::Char('o') => Some(Action::OpenPr),
        KeyCode::Char('O') => Some(Action::OpenPrChecks),
        KeyCode::Char('n') => Some(Action::LaunchOrchestrator),
        KeyCode::Char('r') => Some(Action::RemoveSelectedWorktree),
        KeyCode::Char('c') => Some(Action::CloseSelectedWorktreeWindow),
        KeyCode::Char('R') => Some(Action::StartSweep),
        KeyCode::Char('s') => Some(Action::CycleWorktreeSortMode),
        KeyCode::Char('p') => Some(Action::ShowProjectPicker),
        KeyCode::Char('a') => Some(Action::AddWorktree),
        KeyCode::Char('b') => Some(Action::ShowBaseBranchPicker),
        KeyCode::Char('/') => Some(Action::EnterFilterMode),
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('C') => Some(Action::ToggleCodemaxxing),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        KeyCode::Char(c @ '1'..='9') => {
            Some(Action::WorktreeSelectIndex((c as u8 - b'1') as usize))
        }
        _ => None,
    }
}

fn usage_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::ScrollDown),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::ScrollUp),
        KeyCode::PageDown => Some(Action::ScrollPageDown),
        KeyCode::PageUp => Some(Action::ScrollPageUp),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageDown)
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageUp)
        }
        KeyCode::Char('r') => Some(Action::RefreshUsage),
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        _ => None,
    }
}

fn costs_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::CostsNext),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::CostsPrevious),
        KeyCode::PageDown => Some(Action::ScrollPageDown),
        KeyCode::PageUp => Some(Action::ScrollPageUp),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageDown)
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageUp)
        }
        KeyCode::Char('g') => Some(Action::CycleCostsGroupBy),
        KeyCode::Char('w') => Some(Action::CycleCostsWindow),
        KeyCode::Char('r') => Some(Action::RefreshCosts),
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        _ => None,
    }
}

fn graph_normal_key(key: KeyEvent) -> Option<Action> {
    let graph = |command| Some(Action::Graph(command));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if ctrl => Some(Action::Quit),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Char('n') if ctrl => graph(GraphCommand::Next),
        KeyCode::Char('p') if ctrl => graph(GraphCommand::Previous),
        KeyCode::Char('d') if ctrl => graph(GraphCommand::PageDown),
        KeyCode::Char('u') if ctrl => graph(GraphCommand::PageUp),
        KeyCode::Char('j') | KeyCode::Down => graph(GraphCommand::Next),
        KeyCode::Char('k') | KeyCode::Up => graph(GraphCommand::Previous),
        KeyCode::PageDown => graph(GraphCommand::PageDown),
        KeyCode::PageUp => graph(GraphCommand::PageUp),
        KeyCode::Home => graph(GraphCommand::First),
        KeyCode::End => graph(GraphCommand::Last),
        KeyCode::Char('h') => graph(GraphCommand::Fold),
        KeyCode::Char('l') => graph(GraphCommand::Unfold),
        KeyCode::Char('H') => graph(GraphCommand::FoldAll),
        KeyCode::Char('L') => graph(GraphCommand::UnfoldAll),
        KeyCode::Enter => graph(GraphCommand::Open),
        KeyCode::Char('n') => graph(GraphCommand::NextWaiting),
        KeyCode::Char(' ') => graph(GraphCommand::ToggleDetails),
        KeyCode::Char('+') => graph(GraphCommand::Cards),
        KeyCode::Char('-') => graph(GraphCommand::Rows),
        KeyCode::Char('v') => graph(GraphCommand::ToggleTree),
        KeyCode::Char('o') => Some(Action::OpenWebGraph),
        KeyCode::Char('f') => graph(GraphCommand::ToggleFinished),
        KeyCode::Char('r') => graph(GraphCommand::Retry),
        KeyCode::Char('/') => Some(Action::EnterFilterMode),
        KeyCode::Esc => graph(GraphCommand::ShowAll),
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        _ => None,
    }
}

fn bots_normal_key(key: KeyEvent) -> Option<Action> {
    let bots = |command| Some(Action::Bots(command));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if ctrl => Some(Action::Quit),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Char('n') if ctrl => bots(BotsCommand::Next),
        KeyCode::Char('p') if ctrl => bots(BotsCommand::Previous),
        KeyCode::Char('y' | 'a' | 'n') => card_key(key),
        KeyCode::Char('d') if ctrl => bots(BotsCommand::PageDown),
        KeyCode::Char('u') if ctrl => bots(BotsCommand::PageUp),
        KeyCode::Char('j') | KeyCode::Down => bots(BotsCommand::Next),
        KeyCode::Char('k') | KeyCode::Up => bots(BotsCommand::Previous),
        KeyCode::PageDown => bots(BotsCommand::PageDown),
        KeyCode::PageUp => bots(BotsCommand::PageUp),
        KeyCode::Home => bots(BotsCommand::First),
        KeyCode::End => bots(BotsCommand::Last),
        KeyCode::Char('h') => bots(BotsCommand::Fold),
        KeyCode::Char('l') => bots(BotsCommand::Unfold),
        KeyCode::Char('H') => bots(BotsCommand::FoldAll),
        KeyCode::Char('L') => bots(BotsCommand::UnfoldAll),
        KeyCode::Enter => bots(BotsCommand::Open),
        KeyCode::Char('i') => bots(BotsCommand::OpenAndType),
        KeyCode::Esc => bots(BotsCommand::Back),
        KeyCode::Char('s') => bots(BotsCommand::Start),
        KeyCode::Char('p') => bots(BotsCommand::Pause),
        KeyCode::Char('r') => bots(BotsCommand::Resume),
        KeyCode::Char('X') => bots(BotsCommand::Stop),
        KeyCode::Char('u') => bots(BotsCommand::Unpark),
        KeyCode::Char('c') => bots(BotsCommand::New),
        KeyCode::Char('e') => bots(BotsCommand::Edit),
        KeyCode::Char('D') => bots(BotsCommand::Remove),
        KeyCode::Char('o') => bots(BotsCommand::OpenPr),
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        _ => None,
    }
}

fn chat_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Tab => Some(Action::SwitchTab),
        KeyCode::Enter | KeyCode::Char('i') => Some(Action::EnterInputMode),
        KeyCode::Char('n') => Some(Action::NewChat),
        KeyCode::Char('r') => Some(Action::RetryChat),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::ScrollDown),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::ScrollUp),
        KeyCode::PageDown => Some(Action::ScrollPageDown),
        KeyCode::PageUp => Some(Action::ScrollPageUp),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageDown)
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageUp)
        }
        KeyCode::Char('T') => Some(Action::CycleColorScheme),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        _ => None,
    }
}

/// Answers a bot's question, which can allow a deletion: only the plain key does.
fn card_key(key: KeyEvent) -> Option<Action> {
    match (key.code, key.modifiers) {
        (KeyCode::Char('y'), KeyModifiers::NONE) => Some(Action::Bots(BotsCommand::AllowOnce)),
        (KeyCode::Char('a'), KeyModifiers::NONE) => Some(Action::Bots(BotsCommand::AlwaysAllow)),
        (KeyCode::Char('n'), KeyModifiers::NONE) => Some(Action::Bots(BotsCommand::Deny)),
        _ => None,
    }
}

fn bot_chat_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Esc => Some(Action::Bots(BotsCommand::Back)),
        KeyCode::Char('N') => Some(Action::NewChat),
        KeyCode::Char('e') => Some(Action::Bots(BotsCommand::Edit)),
        KeyCode::Char('D') => Some(Action::Bots(BotsCommand::Remove)),
        KeyCode::Char('w') => Some(Action::Bots(BotsCommand::ToggleWork)),
        KeyCode::Char('t') => Some(Action::Bots(BotsCommand::TogglePage)),
        KeyCode::Char('p') => Some(Action::Bots(BotsCommand::Pause)),
        KeyCode::Char('r') => Some(Action::Bots(BotsCommand::Resume)),
        KeyCode::Enter => Some(Action::Bots(BotsCommand::Open)),
        KeyCode::Char('y' | 'a' | 'n') => card_key(key),
        _ => chat_normal_key(key),
    }
}

fn bot_page_normal_key(key: KeyEvent) -> Option<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('n' | 'p' | 'd' | 'u' | 'c') if ctrl => bots_normal_key(key),
        KeyCode::Char('t') => Some(Action::Bots(BotsCommand::TogglePage)),
        KeyCode::Char('e') => Some(Action::Bots(BotsCommand::EditMemory)),
        KeyCode::Char('u') => Some(Action::Bots(BotsCommand::UndoNote)),
        KeyCode::Char(number @ '1'..='9') => bot_section_key(number),
        KeyCode::Char('?' | 'q' | 'j' | 'k' | 'p' | 'r' | 'D' | 'T' | 'W' | ':')
        | KeyCode::Tab
        | KeyCode::Down
        | KeyCode::Up
        | KeyCode::PageDown
        | KeyCode::PageUp
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::Esc => bots_normal_key(key),
        _ => None,
    }
}

fn bot_section_key(number: char) -> Option<Action> {
    let place = number.to_digit(10)?.checked_sub(1)?;
    let section = BotSection::BUILT.get(usize::try_from(place).ok()?)?;
    Some(Action::Bots(BotsCommand::Section(*section)))
}

fn bot_work_normal_key(key: KeyEvent) -> Option<Action> {
    let bots = |command| Some(Action::Bots(command));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('n' | 'p' | 'd' | 'u' | 'c') if ctrl => bots_normal_key(key),
        KeyCode::Char('w') => bots(BotsCommand::ToggleWork),
        KeyCode::Char('?' | 'q' | 'j' | 'k' | 'o' | 'e' | 'T' | 'W' | ':')
        | KeyCode::Tab
        | KeyCode::Down
        | KeyCode::Up
        | KeyCode::PageDown
        | KeyCode::PageUp
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::Enter
        | KeyCode::Esc => bots_normal_key(key),
        _ => None,
    }
}

fn dashboard_input_key(key: KeyEvent, exit_key: InputExitKey) -> Option<Action> {
    let (code, modifiers) = match exit_key {
        InputExitKey::Escape => (KeyCode::Esc, KeyModifiers::NONE),
        InputExitKey::Ctrl(letter) => (KeyCode::Char(letter), KeyModifiers::CONTROL),
    };
    if key.code == code && key.modifiers == modifiers {
        return Some(Action::ExitInputMode);
    }
    match key.code {
        KeyCode::Esc => Some(Action::SendKey("Escape".to_string())),
        KeyCode::Enter if key.modifiers.contains(KeyModifiers::ALT) => {
            Some(Action::SendKey("M-Enter".to_string()))
        }
        KeyCode::Enter => Some(Action::SendKey("Enter".to_string())),
        KeyCode::Backspace => Some(Action::SendKey("BSpace".to_string())),
        KeyCode::Tab => Some(Action::SendKey("Tab".to_string())),
        KeyCode::Up => Some(Action::SendKey("Up".to_string())),
        KeyCode::Down => Some(Action::SendKey("Down".to_string())),
        KeyCode::Left => Some(Action::SendKey("Left".to_string())),
        KeyCode::Right => Some(Action::SendKey("Right".to_string())),
        KeyCode::BackTab => Some(Action::SendKey("BTab".to_string())),
        KeyCode::PageUp => Some(Action::SendKey("PPage".to_string())),
        KeyCode::PageDown => Some(Action::SendKey("NPage".to_string())),
        KeyCode::Home => Some(Action::SendKey("Home".to_string())),
        KeyCode::End => Some(Action::SendKey("End".to_string())),
        KeyCode::Delete => Some(Action::SendKey("DC".to_string())),
        KeyCode::Char(c) => Some(Action::SendKey(modified_char(c, key.modifiers))),
        _ => None,
    }
}

pub(crate) fn modified_char(c: char, modifiers: KeyModifiers) -> String {
    let mut name = String::new();
    if modifiers.contains(KeyModifiers::CONTROL) {
        name.push_str("C-");
    }
    if modifiers.contains(KeyModifiers::ALT) {
        name.push_str("M-");
    }
    if c == ' ' && !name.is_empty() {
        name.push_str("Space");
    } else {
        name.push(c);
    }
    name
}

fn diff_normal_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Esc | KeyCode::Char('q') => Some(Action::CloseDiff),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::ScrollDown),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::ScrollUp),
        KeyCode::PageDown => Some(Action::ScrollPageDown),
        KeyCode::PageUp => Some(Action::ScrollPageUp),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageDown)
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageUp)
        }
        KeyCode::Tab => Some(Action::ToggleDiffType),
        KeyCode::Char('a') => Some(Action::EnterPatchMode),
        KeyCode::Char('v') => Some(Action::ToggleDiffLayout),
        KeyCode::Char('c') => Some(Action::SendCommitDiff),
        KeyCode::Char('m') => Some(Action::TriggerMergeDiff),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        _ => None,
    }
}

fn patch_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Char('?') => Some(Action::ShowHelp),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(Action::Quit),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageDown)
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::ScrollPageUp)
        }
        KeyCode::Char('y') => Some(Action::StageAndNext),
        KeyCode::Char('n') => Some(Action::SkipHunk),
        KeyCode::Char('u') => Some(Action::UndoStagedHunk),
        KeyCode::Char('s') => Some(Action::SplitHunk),
        KeyCode::Char('o') => Some(Action::StartComment),
        KeyCode::Char('v') => Some(Action::ToggleDiffLayout),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::PrevHunk),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::NextHunk),
        KeyCode::Char('c') => Some(Action::SendCommitDiff),
        KeyCode::Char('m') => Some(Action::TriggerMergeDiff),
        KeyCode::Char('W') => Some(Action::ToggleWebPanel),
        KeyCode::Char(':') => Some(Action::ShowCommandPalette),
        KeyCode::Esc | KeyCode::Char('q') => Some(Action::ExitPatchMode),
        _ => None,
    }
}

fn comment_key(key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Esc => Some(Action::CancelComment),
        KeyCode::Enter => Some(Action::SendComment),
        KeyCode::Backspace => Some(Action::DeleteChar),
        KeyCode::Char(c) => Some(Action::AppendChar(c)),
        _ => None,
    }
}

pub fn help_rows(ctx: Context, exit_key: InputExitKey) -> Vec<(String, &'static str)> {
    let rows = match ctx {
        Context::DashboardNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("j/k/C-n/C-p", "Navigate up/down"),
            ("Tab", "Switch view"),
            ("s", "Cycle sort mode"),
            ("Enter/i", "Enter input mode"),
            ("Ctrl+u/d", "Scroll preview"),
            ("+/-", "Resize preview"),
            ("d", "View diff"),
            ("v", "View in graph"),
            ("c", "Commit changes"),
            ("m", "Merge branch"),
            ("b", "Change base branch"),
            ("o", "Open PR in browser"),
            ("O", "Open PR checks in browser"),
            ("n", "Start/select orchestrator"),
            ("a", "Approve waiting agent"),
            ("M", "Ask agent to merge PR"),
            ("u", "Resurrect selected"),
            ("U", "Resurrect all"),
            ("X", "Kill agent / orchestrator"),
            ("r", "Remove worktree"),
            ("R", "Sweep cleanup"),
            ("/", "Filter agents"),
            ("T", "Cycle theme"),
            ("C", "Toggle project or orchestrator codemaxxing"),
            ("⚡", "Project codemaxxing: agents skip prompts"),
            ("⚡ on/off", "Orchestrator codemaxxing: unattended run"),
            ("Status ⚡", "Agent was started with codemaxxing"),
            ("W", "Web panel"),
            ("F", "Go to bots"),
            (":", "Command palette"),
            ("1-9", "Quick select"),
        ],
        Context::DashboardInput => vec![("Esc", "Exit input mode"), ("<keys>", "Send to agent")],
        Context::DashboardFilter | Context::WorktreeFilter | Context::GraphFilter => vec![
            ("Enter", "Accept filter"),
            ("Esc", "Clear filter"),
            ("<type>", "Filter text"),
        ],
        Context::WorktreeNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("j/k/C-n/C-p", "Navigate up/down"),
            ("Tab", "Switch view"),
            ("o", "Open PR in browser"),
            ("O", "Open PR checks in browser"),
            ("n", "Start/select orchestrator"),
            ("a", "Add worktree"),
            ("r", "Remove worktree"),
            ("c", "Close mux window"),
            ("R", "Sweep cleanup"),
            ("s", "Cycle sort mode"),
            ("b", "Change base branch"),
            ("p", "Switch project"),
            ("/", "Filter worktrees"),
            ("T", "Cycle theme"),
            ("C", "Toggle project codemaxxing"),
            ("⚡", "Project codemaxxing: agents skip prompts"),
            ("W", "Web panel"),
            (":", "Command palette"),
            ("1-9", "Quick select"),
        ],
        Context::UsageNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("j/k", "Scroll line"),
            ("PgUp/PgDn", "Scroll page"),
            ("r", "Refresh now"),
            ("Tab", "Switch to agents"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::BotsNormal => vec![
            ("j/k", "Navigate up/down"),
            ("^d/^u", "Page down/up"),
            ("Home/End", "First/last row"),
            ("h/l H/L", "Fold/unfold, all"),
            ("Enter", "Open bot or go to agent"),
            ("y/a/n", "Allow once, always or deny what a chat bot asks"),
            ("o", "Open the agent's pull request"),
            ("i", "Type to chat bot"),
            ("Esc", "Back to all bots"),
            ("s", "Start bot"),
            ("p", "Pause bot"),
            ("r", "Resume bot"),
            ("X", "Stop bot"),
            ("u", "Unpark selected item"),
            ("c", "New bot"),
            ("e", "Edit bot, or see foreman settings"),
            ("D", "Remove chat bot"),
            ("Tab", "Switch view"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
            ("?", "Show help"),
            ("q", "Quit"),
        ],
        Context::GraphNormal => vec![
            ("j/k", "Navigate up/down"),
            ("^d/^u", "Page down/up"),
            ("Home/End", "First/last row"),
            ("Tab", "Switch view"),
            ("h/l H/L", "Fold/unfold, all"),
            ("Enter", "Open in agents"),
            ("Space", "Show/hide details"),
            ("n", "Next agent that needs you"),
            ("v", "Show this tree only"),
            ("f", "Show/hide ended agents"),
            ("+/-", "Cards/rows"),
            ("o", "Open graph in the browser"),
            ("r", "Read the run ledger again"),
            ("/", "Filter by name, role, task"),
            ("Esc", "Close, clear, all trees"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
            ("q", "Quit"),
        ],
        Context::CostsNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("j/k", "Select run"),
            ("PgUp/PgDn", "Scroll detail"),
            ("g", "Cycle grouping"),
            ("w", "Cycle time window"),
            ("r", "Refresh now"),
            ("Tab", "Switch view"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::ChatNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("Enter/i", "Type to the chat"),
            ("n", "New chat"),
            ("r", "Try again after the chat failed or ended"),
            ("j/k", "Scroll line"),
            ("PgUp/PgDn", "Scroll page"),
            ("Tab", "Switch view"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::BotChatNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("y/a/n", "Allow once, always or deny what the bot asks"),
            ("i", "Type to the chat"),
            ("Enter", "Type to the chat, or go to the agent that asks"),
            ("N", "New chat"),
            ("p", "Pause bot"),
            ("r", "Resume bot, or start a failed or ended chat again"),
            ("w", "Go to its agents"),
            ("t", "Its triggers"),
            ("j/k", "Scroll line"),
            ("PgUp/PgDn", "Scroll page"),
            ("e", "Edit bot"),
            ("D", "Remove bot"),
            ("Esc", "Back to all bots"),
            ("Tab", "Switch view"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::BotPageNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("j/k", "Navigate up/down"),
            ("^d/^u", "Page down/up"),
            ("Home/End", "First/last row"),
            ("1/2", "Triggers or memory"),
            ("e", "Edit the memory file"),
            ("u", "Undo the newest note"),
            ("p", "Pause the trigger"),
            ("r", "Resume the trigger, or start the bot's updates"),
            ("D", "Remove the trigger"),
            ("t/Esc", "Back to the chat"),
            ("Tab", "Switch view"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::BotWorkNormal => vec![
            ("?", "Show help"),
            ("q", "Quit"),
            ("j/k", "Navigate up/down"),
            ("^d/^u", "Page down/up"),
            ("Home/End", "First/last row"),
            ("Enter", "Go to agent"),
            ("o", "Open the agent's pull request"),
            ("w/Esc", "Back to the chat"),
            ("e", "Edit bot"),
            ("Tab", "Switch view"),
            ("T", "Cycle theme"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::DiffNormal => vec![
            ("?", "Show help"),
            ("q/Esc", "Close diff"),
            ("j/k", "Scroll line"),
            ("Ctrl+d/u", "Scroll page"),
            ("Tab", "Toggle WIP/Review"),
            ("a", "Enter patch mode (WIP only)"),
            ("v", "Toggle side-by-side/unified"),
            ("c", "Commit changes"),
            ("m", "Merge branch"),
            ("W", "Web panel"),
            (":", "Command palette"),
        ],
        Context::Patch => vec![
            ("?", "Show help"),
            ("y", "Stage hunk"),
            ("n", "Skip hunk"),
            ("u", "Undo last staged"),
            ("s", "Split hunk"),
            ("o", "Add comment"),
            ("v", "Toggle side-by-side/unified"),
            ("j/k", "Next/prev hunk"),
            ("Ctrl+d/u", "Scroll hunk"),
            ("c", "Commit changes"),
            ("m", "Merge branch"),
            ("W", "Web panel"),
            (":", "Command palette"),
            ("q/Esc", "Exit patch mode"),
        ],
        Context::Comment => vec![
            ("Esc", "Cancel"),
            ("Enter", "Send comment"),
            ("<type>", "Input text"),
        ],
    };
    rows.into_iter()
        .map(|(key, description)| {
            let key = if ctx == Context::DashboardInput && key == "Esc" {
                exit_key.to_string()
            } else {
                key.to_string()
            };
            (key, description)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u_resurrects_while_ctrl_u_still_scrolls_the_preview() {
        let action = |code, modifiers| {
            action_for_key(
                Context::DashboardNormal,
                KeyEvent::new(code, modifiers),
                InputExitKey::Escape,
            )
        };
        assert_eq!(
            action(KeyCode::Char('u'), KeyModifiers::NONE),
            Some(Action::ResurrectSelected)
        );
        assert_eq!(
            action(KeyCode::Char('U'), KeyModifiers::SHIFT),
            Some(Action::ResurrectAll)
        );
        assert_eq!(
            action(KeyCode::Char('u'), KeyModifiers::CONTROL),
            Some(Action::ScrollPreviewUp)
        );
    }

    #[test]
    fn w_opens_the_web_panel_from_every_tab() {
        let key = KeyEvent::new(KeyCode::Char('W'), KeyModifiers::SHIFT);
        for normal_key in [
            dashboard_normal_key,
            worktree_normal_key,
            usage_normal_key,
            costs_normal_key,
            graph_normal_key,
        ] {
            assert_eq!(normal_key(key), Some(Action::ToggleWebPanel));
        }
    }

    #[test]
    fn need_you_and_density_keys_act_on_the_graph_tab_only() {
        let keys = [
            ('n', GraphCommand::NextWaiting),
            ('+', GraphCommand::Cards),
            ('-', GraphCommand::Rows),
        ];
        keys.into_iter().for_each(|(key, command)| {
            let key = KeyEvent::from(KeyCode::Char(key));
            let action = Some(Action::Graph(command));
            assert_eq!(graph_normal_key(key), action);
            assert_ne!(dashboard_normal_key(key), action);
        });
    }

    #[test]
    fn o_opens_the_web_graph_from_the_graph_tab_only() {
        let key = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE);
        assert_eq!(graph_normal_key(key), Some(Action::OpenWebGraph));
        for normal_key in [
            dashboard_normal_key,
            worktree_normal_key,
            usage_normal_key,
            costs_normal_key,
        ] {
            assert_ne!(normal_key(key), Some(Action::OpenWebGraph));
        }
        assert!(
            help_rows(Context::GraphNormal, InputExitKey::default())
                .contains(&("o".to_string(), "Open graph in the browser"))
        );
    }

    #[test]
    fn remote_tip_keys_belong_to_the_agents_view() {
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(
            dashboard_normal_key(key('g')),
            Some(Action::OpenRemoteGuide)
        );
        assert_eq!(
            dashboard_normal_key(key('x')),
            Some(Action::DismissRemoteTip)
        );
        assert_eq!(dashboard_normal_key(key('X')), Some(Action::KillSelected));
        assert_eq!(dashboard_normal_key(key('f')), None);
        assert_eq!(
            dashboard_normal_key(key('a')),
            Some(Action::ApproveSelected)
        );
        assert_eq!(dashboard_normal_key(key('M')), Some(Action::MergePr));
        assert_eq!(
            dashboard_normal_key(key('m')),
            Some(Action::TriggerMergeDashboard)
        );
        assert_eq!(worktree_normal_key(key('a')), Some(Action::AddWorktree));
        assert_eq!(worktree_normal_key(key('g')), None);
        assert_eq!(worktree_normal_key(key('x')), None);
    }

    #[test]
    fn enter_and_number_keys_never_leave_the_dashboard() {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            dashboard_normal_key(key(KeyCode::Enter)),
            Some(Action::EnterInputMode)
        );
        assert_eq!(dashboard_normal_key(key(KeyCode::Backspace)), None);
        assert_eq!(dashboard_normal_key(key(KeyCode::Char('p'))), None);
        assert_eq!(
            dashboard_normal_key(key(KeyCode::Char('2'))),
            Some(Action::SelectIndex(1))
        );
        assert_eq!(worktree_normal_key(key(KeyCode::Enter)), None);
        assert_eq!(
            worktree_normal_key(key(KeyCode::Char('2'))),
            Some(Action::WorktreeSelectIndex(1))
        );
    }

    #[test]
    fn configured_exit_key_is_consumed_and_escape_is_forwarded() {
        let exit_key = InputExitKey::Ctrl('q');
        for (code, modifiers, expected) in [
            (
                KeyCode::Char('q'),
                KeyModifiers::CONTROL,
                Action::ExitInputMode,
            ),
            (
                KeyCode::Char('q'),
                KeyModifiers::NONE,
                Action::SendKey("q".into()),
            ),
            (
                KeyCode::Char('q'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
                Action::SendKey("C-M-q".into()),
            ),
            (
                KeyCode::Char('v'),
                KeyModifiers::CONTROL,
                Action::SendKey("C-v".into()),
            ),
            (
                KeyCode::Char('v'),
                KeyModifiers::ALT,
                Action::SendKey("M-v".into()),
            ),
            (
                KeyCode::Char(' '),
                KeyModifiers::CONTROL,
                Action::SendKey("C-Space".into()),
            ),
            (
                KeyCode::Char('V'),
                KeyModifiers::SHIFT,
                Action::SendKey("V".into()),
            ),
            (
                KeyCode::Esc,
                KeyModifiers::NONE,
                Action::SendKey("Escape".into()),
            ),
            (
                KeyCode::Enter,
                KeyModifiers::NONE,
                Action::SendKey("Enter".into()),
            ),
        ] {
            assert_eq!(
                action_for_key(
                    Context::DashboardInput,
                    KeyEvent::new(code, modifiers),
                    exit_key
                ),
                Some(expected)
            );
        }
        assert_eq!(
            action_for_key(
                Context::DashboardFilter,
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                exit_key
            ),
            Some(Action::ClearFilter),
        );
    }

    #[test]
    fn input_help_shows_configured_exit_key() {
        assert_eq!(
            help_rows(Context::DashboardInput, InputExitKey::Ctrl('q'))[0],
            ("Ctrl+q".into(), "Exit input mode")
        );
    }

    #[test]
    fn test_each_context_has_help_rows() {
        assert!(!help_rows(Context::DashboardNormal, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::DashboardInput, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::DashboardFilter, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::WorktreeNormal, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::WorktreeFilter, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::UsageNormal, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::CostsNormal, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::GraphNormal, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::DiffNormal, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::Patch, InputExitKey::default()).is_empty());
        assert!(!help_rows(Context::Comment, InputExitKey::default()).is_empty());
    }

    #[test]
    fn test_no_duplicate_keys_in_context() {
        for ctx in [
            Context::DashboardNormal,
            Context::DashboardInput,
            Context::DashboardFilter,
            Context::WorktreeNormal,
            Context::WorktreeFilter,
            Context::UsageNormal,
            Context::CostsNormal,
            Context::GraphNormal,
            Context::ChatNormal,
            Context::BotsNormal,
            Context::BotChatNormal,
            Context::BotWorkNormal,
            Context::BotPageNormal,
            Context::DiffNormal,
            Context::Patch,
            Context::Comment,
        ] {
            let rows = help_rows(ctx, InputExitKey::default());
            let keys: Vec<_> = rows.iter().map(|(k, _)| k.as_str()).collect();
            let mut seen = std::collections::HashSet::new();
            for key in &keys {
                assert!(
                    seen.insert(*key),
                    "Duplicate key '{key}' in context {ctx:?}"
                );
            }
        }
    }

    #[test]
    fn test_dashboard_quit_keys() {
        let q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

        for ctx in [
            Context::DashboardNormal,
            Context::WorktreeNormal,
            Context::UsageNormal,
            Context::CostsNormal,
            Context::GraphNormal,
        ] {
            for key in [q, ctrl_c] {
                assert_eq!(
                    action_for_key(ctx, key, InputExitKey::default()),
                    Some(Action::Quit),
                    "{ctx:?}"
                );
            }
        }
    }

    #[test]
    fn test_escape_dismisses_modes_without_quitting() {
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        for (ctx, expected) in [
            (Context::DashboardNormal, None),
            (Context::WorktreeNormal, None),
            (Context::UsageNormal, None),
            (Context::CostsNormal, None),
            (
                Context::GraphNormal,
                Some(Action::Graph(GraphCommand::ShowAll)),
            ),
            (Context::DashboardInput, Some(Action::ExitInputMode)),
            (Context::DashboardFilter, Some(Action::ClearFilter)),
            (Context::WorktreeFilter, Some(Action::ClearFilter)),
            (Context::GraphFilter, Some(Action::ClearFilter)),
            (Context::DiffNormal, Some(Action::CloseDiff)),
            (Context::Patch, Some(Action::ExitPatchMode)),
            (Context::Comment, Some(Action::CancelComment)),
        ] {
            assert_eq!(
                action_for_key(ctx, esc, InputExitKey::default()),
                expected,
                "{ctx:?}"
            );
        }
    }

    #[test]
    fn test_diff_close_keys() {
        let q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        assert_eq!(
            action_for_key(Context::DiffNormal, q, InputExitKey::default()),
            Some(Action::CloseDiff)
        );
        assert_eq!(
            action_for_key(Context::DiffNormal, esc, InputExitKey::default()),
            Some(Action::CloseDiff)
        );
    }

    #[test]
    fn test_patch_stage_key() {
        let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        assert_eq!(
            action_for_key(Context::Patch, y, InputExitKey::default()),
            Some(Action::StageAndNext)
        );
    }

    #[test]
    fn shift_f_goes_to_bots_from_the_agents_tab_only() {
        let shift_f = KeyEvent::new(KeyCode::Char('F'), KeyModifiers::NONE);
        let action = |context| action_for_key(context, shift_f, InputExitKey::default());
        assert_eq!(action(Context::DashboardNormal), Some(Action::GoToBots));
        for context in [
            Context::WorktreeNormal,
            Context::UsageNormal,
            Context::CostsNormal,
            Context::DiffNormal,
            Context::DashboardFilter,
        ] {
            assert_ne!(action(context), Some(Action::GoToBots));
        }
    }

    #[test]
    fn input_mode_passes_the_keys_a_chat_needs() {
        for (code, modifiers, name) in [
            (KeyCode::BackTab, KeyModifiers::SHIFT, "BTab"),
            (KeyCode::PageUp, KeyModifiers::NONE, "PPage"),
            (KeyCode::PageDown, KeyModifiers::NONE, "NPage"),
            (KeyCode::Home, KeyModifiers::NONE, "Home"),
            (KeyCode::End, KeyModifiers::NONE, "End"),
            (KeyCode::Delete, KeyModifiers::NONE, "DC"),
            (KeyCode::Enter, KeyModifiers::ALT, "M-Enter"),
            (KeyCode::Esc, KeyModifiers::NONE, "Escape"),
        ] {
            assert_eq!(
                action_for_key(
                    Context::DashboardInput,
                    KeyEvent::new(code, modifiers),
                    InputExitKey::Ctrl('q'),
                ),
                Some(Action::SendKey(name.to_string())),
                "{name}"
            );
        }
    }

    #[test]
    fn usage_context_maps_scroll_refresh_and_tab_keys() {
        let exit = InputExitKey::default();
        assert_eq!(
            action_for_key(
                Context::UsageNormal,
                KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
                exit
            ),
            Some(Action::RefreshUsage)
        );
        assert_eq!(
            action_for_key(
                Context::UsageNormal,
                KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
                exit
            ),
            Some(Action::ScrollDown)
        );
        assert_eq!(
            action_for_key(
                Context::UsageNormal,
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                exit
            ),
            Some(Action::ScrollPageDown)
        );
        assert_eq!(
            action_for_key(
                Context::UsageNormal,
                KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                exit
            ),
            Some(Action::SwitchTab)
        );
    }

    #[test]
    fn costs_context_maps_group_window_refresh_and_selection_keys() {
        let exit = InputExitKey::default();
        for (key, action) in [
            ('g', Action::CycleCostsGroupBy),
            ('w', Action::CycleCostsWindow),
            ('r', Action::RefreshCosts),
            ('j', Action::CostsNext),
            ('k', Action::CostsPrevious),
        ] {
            assert_eq!(
                action_for_key(
                    Context::CostsNormal,
                    KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE),
                    exit
                ),
                Some(action)
            );
        }
    }
}
