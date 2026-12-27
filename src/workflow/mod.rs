mod agent_resolve;
pub mod cleanup;
mod cleanup_diagnostics;
mod cleanup_retry;
mod cleanup_tree;
mod context;
pub(crate) mod create;
pub mod file_ops;
mod list;
mod merge;
mod open;
pub mod pr;
pub mod prompt_loader;
mod remove;
mod rename;
pub mod resurrect;
mod setup;
pub mod types;

pub use agent_resolve::{
    AgentProject, AgentTarget, NamedAgents, ambiguous, ambiguous_among, bare_agent_name,
    find_worktree_root, load_named_agents, match_agents_to_worktree, resolve_agent_target,
    resolve_exact_agent, resolve_target_agents_from_snapshot, resolve_worktree_agent,
    worktree_selector,
};
pub use cleanup::run_deferred_cleanup_worker;
pub use create::{create, create_headless, project_suffixed_handle};
pub use list::{list, list_in};
pub use merge::{MergeConflict, merge};
pub use open::open;
pub use remove::{fallback_worktree_path, remove, remove_quiet};
pub use rename::rename;
pub use setup::{
    prompt_file_name, provision_environment, resolve_pane_configuration,
    validate_prompt_consumption, write_prompt_file,
};

pub use context::{WorkflowContext, resolve_configured_base_branch};
pub use types::{ChangeTransfer, CreateArgs, SetupOptions};
