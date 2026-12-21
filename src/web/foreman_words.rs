//! Plain-words translation of the foreman's decisions for the web panel.

use serde::Serialize;

use crate::command::foreman_store::{Action, Decision, PolicyPause, State};

/// A decision (or the foreman's waiting state) in words an owner can read.
/// `{time}` in `text` stands for `until`, which the browser shows in its own zone.
#[derive(Serialize, Debug, PartialEq)]
pub struct Words {
    pub label: &'static str,
    pub text: String,
    pub until: Option<String>,
    pub skipped: Vec<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Summary {
    pub next: Option<String>,
    pub waiting_on: String,
    pub until: Option<String>,
}

fn label(action: Action) -> &'static str {
    match action {
        Action::Start => "started",
        Action::Tick => "checked in",
        Action::Dispatch => "dispatched",
        Action::Idle => "idle",
        Action::PauseUntil => "paused until later",
        Action::OutsideWindow => "outside run window",
        Action::AtCap => "waiting for slot",
        Action::WouldDispatch => "would dispatch",
        Action::PolicyError => "policy error",
        Action::Parked => "parked",
        Action::Merged => "merged",
        Action::Failed => "failed",
        Action::Gated => "gated",
        Action::Revived => "revived",
        Action::Killed => "killed",
        Action::Paused => "paused",
        Action::Stopped => "stopped",
        Action::Watchdog => "watchdog",
        Action::Failover => "failed over",
    }
}

fn issue(item: &str) -> String {
    item.rsplit_once('#')
        .map_or_else(|| item.to_string(), |(_, number)| format!("#{number}"))
}

fn bracket(reason: &str) -> Option<&str> {
    let (_, rest) = reason.split_once('[')?;
    Some(rest.rsplit_once(']').map_or(rest, |(inside, _)| inside))
}

fn routed(reason: &str) -> Option<String> {
    let head = bracket(reason)?.split(';').next()?.trim();
    let (harness, model) = head.split_once(' ').unwrap_or((head, ""));
    let model = match harness {
        "opencode" => model.rsplit('/').next().unwrap_or(model).to_string(),
        _ => model.replace('/', " "),
    };
    Some(format!("{harness} {model}").trim().to_string())
}

fn split_top_level(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (index, ch) in list.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&list[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&list[start..]);
    parts
}

fn skipped_one(entry: &str) -> String {
    let Some((name, why)) = entry.trim().split_once(": ") else {
        return format!("{} skipped", entry.trim());
    };
    let name = name.rsplit(':').next().unwrap_or(name);
    let why = why.split_once('/').map_or_else(
        || why.to_string(),
        |(used, cap)| {
            let window_and_used = used.rsplit_once(' ');
            match (window_and_used, cap.trim().parse::<u32>()) {
                (Some((window, used)), Ok(cap)) if used.parse::<u32>().is_ok() => {
                    format!("{window} {used}% used, cap {cap}%")
                }
                _ => why.to_string(),
            }
        },
    );
    format!("{name} skipped: {why}")
}

fn skipped(reason: &str) -> Vec<String> {
    let Some((_, list)) = bracket(reason).and_then(|inside| inside.split_once("skipped ")) else {
        return Vec::new();
    };
    split_top_level(list).into_iter().map(skipped_one).collect()
}

fn usage(reason: &str) -> Option<&str> {
    let (usage, _) = reason.split_once(" running: ")?;
    usage.contains(" of ").then_some(usage)
}

fn slot_text(reason: &str, item: Option<&str>) -> String {
    let in_use = usage(reason).map_or(String::new(), |usage| format!(" ({usage} in use)"));
    let next = item.map_or(String::new(), |item| {
        format!("; next is {}", next_text(reason, item))
    });
    format!("a free slot{in_use}{next}")
}

fn next_text(reason: &str, item: &str) -> String {
    match routed(reason) {
        Some(route) => format!("{} on {route}", issue(item)),
        None => issue(item),
    }
}

fn window_opens(reason: &str) -> Option<String> {
    let (_, opens) = reason.split_once("opens ")?;
    let (date, time) = opens.trim().split_once(' ')?;
    time.contains(':').then(|| format!("{date} {time}"))
}

fn pause_target(reason: &str) -> Option<(&str, &str)> {
    reason.strip_prefix("until ")?.split_once(": ")
}

/// The one place an action and its raw reason become words.
pub fn translate(decision: &Decision) -> Words {
    let reason = decision.reason.as_str();
    let item = decision.item.as_deref();
    let mut until = None;
    let text = match (decision.action, item) {
        (Action::AtCap, _) => format!("Waiting for {}", slot_text(reason, item)),
        (Action::Dispatch, Some(item)) => format!("Started {}", next_text(reason, item)),
        (Action::WouldDispatch, Some(item)) => format!("Would start {}", next_text(reason, item)),
        (Action::OutsideWindow, _) => outside_window_text(reason),
        (Action::PauseUntil, _) => {
            let (text, pause_end) = pause_text(reason);
            until = pause_end;
            text
        }
        (Action::Paused, _) => format!("Paused: {}", paused_why(reason)),
        (Action::Merged, Some(item)) => format!("{} merged", issue(item)),
        (Action::Failed, Some(item)) => format!("{} failed", issue(item)),
        (Action::Parked, Some(item)) => format!("{} parked: {reason}", issue(item)),
        (action, Some(item)) => format!("{} {}: {reason}", issue(item), label(action)),
        (action, None) => format!("{}: {reason}", capitalised(label(action))),
    };
    Words {
        label: label(decision.action),
        text,
        until,
        skipped: skipped(reason),
    }
}

fn outside_window_text(reason: &str) -> String {
    window_opens(reason).map_or_else(
        || "Outside the run window".to_string(),
        |opens| format!("Outside the run window; it opens {opens}"),
    )
}

fn pause_text(reason: &str) -> (String, Option<String>) {
    pause_target(reason).map_or_else(
        || (format!("Paused: {reason}"), None),
        |(when, why)| {
            (
                format!("Paused until {{time}}: {why}"),
                Some(when.to_string()),
            )
        },
    )
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn paused_why(reason: &str) -> String {
    match reason {
        "breaker" => "the circuit breaker tripped after repeated failures".to_string(),
        other => other.to_string(),
    }
}

/// What the foreman is waiting on, from its record: the pause, the run
/// window, the slot cap or simply the running work.
pub fn summarize(
    state: State,
    pause: Option<&PolicyPause>,
    sleeping: bool,
    last: Option<&Decision>,
    running: usize,
) -> Summary {
    let next = last
        .filter(|d| matches!(d.action, Action::AtCap | Action::WouldDispatch))
        .and_then(|d| Some(next_text(&d.reason, d.item.as_deref()?)));
    let plain = |waiting_on: String| Summary {
        next: None,
        waiting_on,
        until: None,
    };
    let (waiting_on, until) = match (state, pause, last) {
        (State::Stopped, ..) => ("you to start it again".to_string(), None),
        (State::Paused, _, last) => {
            let why = last
                .filter(|d| d.action == Action::Paused)
                .map(|d| paused_why(&d.reason));
            let tail = why.map_or(String::new(), |why| format!(" ({why})"));
            (format!("you to resume{tail}"), None)
        }
        (_, Some(pause), _) if sleeping => (
            format!("{} until {{time}}", pause.reason),
            Some(pause.until.clone()),
        ),
        (_, _, Some(last)) if last.action == Action::OutsideWindow => {
            let opens = window_opens(&last.reason);
            (
                opens.map_or("the run window to open".to_string(), |opens| {
                    format!("run window opens {opens}")
                }),
                None,
            )
        }
        (_, _, Some(last)) if last.action == Action::AtCap => {
            (slot_text(&last.reason, last.item.as_deref()), None)
        }
        (_, _, Some(last)) if last.action == Action::Idle => {
            (format!("new work ({})", last.reason), None)
        }
        _ if running > 0 => ("the running items to finish".to_string(), None),
        _ => ("the next cycle to look for work".to_string(), None),
    };
    Summary {
        next,
        until,
        ..plain(waiting_on)
    }
}

#[cfg(test)]
#[path = "foreman_words_tests.rs"]
mod tests;
