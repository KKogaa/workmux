use std::sync::Arc;

use anyhow::{Result, anyhow};

use crate::command::bot_loop;
use crate::git;
use crate::multiplexer::{Multiplexer, create_backend, detect_backend};
use crate::state::StateStore;
use crate::workflow::resurrect::{
    ResurrectAction, ResurrectCandidate, ResurrectPlan, ResurrectScope, ResurrectTarget,
    execute_batch, plan,
};

pub fn run(dry_run: bool, all: bool) -> Result<()> {
    let mux = create_backend(detect_backend());
    let restored = restore(&mux, dry_run, all);
    if !dry_run && let Err(error) = bot_loop::restart_stopped(mux.as_ref()) {
        eprintln!("Warning: bots won't hear about their work: {error:#}");
    }
    restored
}

fn restore(mux: &Arc<dyn Multiplexer>, dry_run: bool, all: bool) -> Result<()> {
    let store = StateStore::new()?;
    let scope = if all {
        ResurrectScope::AllRepos
    } else {
        git::get_main_worktree_root()
            .map(ResurrectScope::CurrentRepo)
            .unwrap_or(ResurrectScope::AllRepos)
    };

    let plan = plan(&store, mux.as_ref(), &scope)?;

    if plan.candidates.is_empty()
        && plan.forgotten_remote_sources.is_empty()
        && plan.unmatched_states == 0
    {
        println!("No agent state files found. Nothing to restore.");
        return Ok(());
    }

    print_plan(&plan, scope == ResurrectScope::AllRepos);
    if !dry_run {
        consume_ended(&store, &plan);
    }

    let to_restore: Vec<ResurrectCandidate> = plan
        .candidates
        .into_iter()
        .filter(|c| c.action == ResurrectAction::Restore)
        .collect();
    if to_restore.is_empty() {
        println!("\nNothing to restore.");
        return Ok(());
    }

    let orchestrators = to_restore.iter().filter(|c| is_orchestrator(c)).count();
    let foremen = to_restore.iter().filter(|c| is_foreman(c)).count();
    if dry_run {
        println!(
            "\nDry run: would restore {}",
            count_phrase(to_restore.len(), orchestrators, foremen)
        );
        return Ok(());
    }

    let session = mux.client_session().or_else(|| mux.current_session());
    let outcomes = execute_batch(&to_restore, &store, mux, session.as_deref(), |_, _, _| {});
    let (restored, failed): (Vec<_>, Vec<_>) = outcomes.into_iter().partition(|o| o.result.is_ok());
    for outcome in &failed {
        if let Err(error) = &outcome.result {
            eprintln!("  Failed to restore '{}': {}", outcome.label, error);
        }
    }

    let noun = if orchestrators == 0 && foremen == 0 {
        "worktree(s)"
    } else {
        "item(s)"
    };
    let labels = |outcomes: &[crate::workflow::resurrect::ResurrectItemOutcome]| {
        outcomes
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !restored.is_empty() {
        println!(
            "\n✓ Restored {} {noun}: {}",
            restored.len(),
            labels(&restored)
        );
    }
    if !failed.is_empty() {
        eprintln!(
            "✗ Failed to restore {} {noun}: {}",
            failed.len(),
            labels(&failed)
        );
        return Err(anyhow!("Failed to restore {} {noun}", failed.len()));
    }

    Ok(())
}

fn is_orchestrator(candidate: &ResurrectCandidate) -> bool {
    matches!(candidate.target, ResurrectTarget::Orchestrator { .. })
}

fn is_foreman(candidate: &ResurrectCandidate) -> bool {
    matches!(candidate.target, ResurrectTarget::Foreman { .. })
}

fn count_phrase(total: usize, orchestrators: usize, foremen: usize) -> String {
    if orchestrators == 0 && foremen == 0 {
        return format!("{total} worktree(s)");
    }
    let worktrees = total - orchestrators - foremen;
    let mut parts = Vec::new();
    if orchestrators > 0 {
        parts.push(format!("{orchestrators} orchestrator(s)"));
    }
    if foremen > 0 {
        parts.push(format!("{foremen} foreman(s)"));
    }
    if worktrees > 0 {
        parts.push(format!("{worktrees} worktree(s)"));
    }
    format!("{total} item(s) ({})", parts.join(", "))
}

fn status(action: &ResurrectAction) -> &'static str {
    match action {
        ResurrectAction::Restore => "restoring",
        ResurrectAction::SkipAlreadyOpen => "skipping (already open)",
        ResurrectAction::SkipMain => "skipping (main worktree)",
        ResurrectAction::SkipMissingPath => "skipping (directory removed)",
        ResurrectAction::SkipRemoteEnded => "skipping (agents exited; `workmux open` starts them)",
    }
}

fn row(candidate: &ResurrectCandidate, all: bool) -> String {
    let mut name = candidate.label();
    if all {
        name = format!("{}/{name}", candidate.repo_name);
    }
    if is_orchestrator(candidate) {
        name = format!("{name} [orch]");
    }
    let status = status(&candidate.action);
    if (all || is_orchestrator(candidate)) && !candidate.agent_display.is_empty() {
        return format!("  {name:<20} -> {status} ({})", candidate.agent_display);
    }
    format!("  {name:<20} -> {status}")
}

fn print_plan(plan: &ResurrectPlan, all: bool) {
    for candidate in &plan.candidates {
        println!("{}", row(candidate, all));
    }
    if plan.unmatched_states > 0 {
        println!(
            "  ({} unmatched state file(s) ignored)",
            plan.unmatched_states
        );
    }
}

fn consume_ended(store: &StateStore, plan: &ResurrectPlan) {
    let ended = plan
        .candidates
        .iter()
        .filter(|c| c.action == ResurrectAction::SkipRemoteEnded)
        .flat_map(|c| c.stale_sources.iter().cloned());
    let gone: Vec<_> = plan
        .forgotten_remote_sources
        .iter()
        .cloned()
        .chain(ended)
        .collect();
    if !gone.is_empty()
        && let Err(error) = store.consume_agent_sources(&gone)
    {
        tracing::warn!(%error, "resurrect:exec failed to consume stale remote state");
    }
}
