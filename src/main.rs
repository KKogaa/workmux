mod agent_display;
mod agent_error;
mod agent_identity;
mod agent_setup;
mod agent_staleness;
mod board_store;
mod bot_agents;
mod bot_answer;
mod bot_clock;
mod bot_memory;
mod bot_news;
mod bot_question;
mod bot_rules;
mod bot_start;
mod bot_store;
mod bot_trigger;
mod bot_webhook;
mod claude;
mod cli;
mod cmd;
mod codemaxxing;
mod codemaxxing_audit;
mod codemaxxing_env;
mod codemaxxing_guards;
mod command;
mod config;
mod costs;
mod creation_time;
mod dialog;
mod events;
mod failover;
mod frozen_config;
mod git;
mod github;
mod github_facts;
mod github_identity;
mod gitlab;
mod input_guard;
mod issue_owner;
mod issue_ref;
mod jj;
mod llm;
mod logger;
mod markdown;
mod merged_prs;
mod multiplexer;
mod naming;
mod nerdfont;
mod notifications;
mod prompt;
mod record_store;
mod remote;
mod repos;
mod sandbox;
mod shell;
mod skills;
mod spinner;
mod state;
mod template;
#[cfg(test)]
mod test_support;
mod tips;
mod tmux_style;
mod turn_end;
mod ui;
mod util;
mod web;
mod workflow;
mod xdg;

use anyhow::Result;
use tracing::{error, info};

fn main() -> Result<()> {
    logger::init()?;
    let context = LogContext::current();
    let args = std::env::args().collect::<Vec<_>>();
    let deferred_cleanup_worker = args.get(1).is_some_and(|arg| arg == "_deferred-cleanup");
    let log_lifecycle = !is_routine_hook(&args);
    if log_lifecycle {
        info!(
            args = ?args,
            cwd = ?context.cwd,
            tmux_pane = ?context.tmux_pane,
            "workmux start"
        );
    }

    match cli::run() {
        Ok(result) => {
            if log_lifecycle {
                info!(
                    cwd = ?context.cwd,
                    tmux_pane = ?context.tmux_pane,
                    "workmux finished successfully"
                );
            }
            Ok(result)
        }
        Err(err) => {
            if !deferred_cleanup_worker {
                error!(error = ?err, "workmux failed");
            }
            if let Some(kind) = agent_error::kind_of(&err) {
                eprintln!("Error: {}: {err:#}", kind.name());
                std::process::exit(kind.exit_code());
            }
            Err(err)
        }
    }
}

fn is_routine_hook(args: &[String]) -> bool {
    matches!(args.get(1).map(String::as_str), Some("set-window-status"))
        || matches!(
            (
                args.get(1).map(String::as_str),
                args.get(2).map(String::as_str),
            ),
            (Some("codemaxxing"), Some("hook"))
        )
}

struct LogContext {
    cwd: Option<std::path::PathBuf>,
    tmux_pane: Option<String>,
}

impl LogContext {
    fn current() -> Self {
        Self {
            cwd: std::env::current_dir().ok(),
            tmux_pane: std::env::var("TMUX_PANE").ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_routine_hook;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn routine_hook_skips_start_finish_logging() {
        assert!(is_routine_hook(&args(&[
            "workmux",
            "set-window-status",
            "working"
        ])));
        assert!(is_routine_hook(&args(&["workmux", "codemaxxing", "hook"])));
        assert!(!is_routine_hook(&args(&["workmux", "add", "feat"])));
        assert!(!is_routine_hook(&args(&["workmux", "list"])));
        assert!(!is_routine_hook(&args(&[
            "workmux",
            "codemaxxing",
            "status"
        ])));
        assert!(!is_routine_hook(&args(&[
            "workmux",
            "codemaxxing",
            "audit"
        ])));
        assert!(!is_routine_hook(&args(&["workmux", "_deferred-cleanup"])));
    }
}
