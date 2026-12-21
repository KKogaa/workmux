function __workmux_handles
    workmux _complete-handles 2>/dev/null
end

function __workmux_agent_targets
    workmux _complete-agent-targets 2>/dev/null
end

function __workmux_git_branches
    workmux _complete-git-branches 2>/dev/null
end

complete -c workmux -n '__fish_seen_subcommand_from open remove rm rename path merge rebase close' -f -a '(__workmux_handles)'
complete -c workmux -n '__fish_seen_subcommand_from send capture status wait run' -f -a '(__workmux_agent_targets)'
complete -c workmux -n '__fish_seen_subcommand_from add' -f -a '(__workmux_git_branches)'
