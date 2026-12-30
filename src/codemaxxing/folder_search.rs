use super::shell_text::Part;
use crate::bot_rules::{assignments, file_name, names, runs_shell_text};

const FINDS: &str = "find";
const GREPS: [&str; 4] = ["egrep", "fgrep", "grep", "rgrep"];
const SEARCHERS: [&str; 3] = ["ack", "ag", "rg"];
const TEXT_OPTIONS: [&str; 4] = ["-e", "-f", "--file", "--regexp"];

/// A command that opens every file it finds in a folder.
#[derive(Debug, PartialEq)]
pub(super) struct FolderSearch<'a> {
    pub operands: Vec<&'a str>,
    pub reads_input: bool,
}

pub(super) fn folder_search(part: &Part) -> Option<FolderSearch<'_>> {
    let words = &part.words[assignments(part)..];
    let at = words.iter().position(|word| {
        let name = file_name(word);
        name == FINDS || GREPS.contains(&name) || SEARCHERS.contains(&name)
    })?;
    let (runner, call) = words.split_at(at);
    let (program, args) = call.split_first()?;
    let program = file_name(program);
    let is_run = runner.is_empty() || runs_shell_text(part);
    let operands = if program == FINDS {
        found_folders(args)
    } else {
        searched_files(program, args)
    };
    let gets_input = part.takes_pipe || part.has_here_text || !part.reads.is_empty();
    let gets_names = runner.iter().any(|word| file_name(word) == "xargs");
    operands.filter(|_| is_run).map(|operands| FolderSearch {
        operands,
        reads_input: gets_input && (gets_names || SEARCHERS.contains(&program)),
    })
}

fn found_folders(args: &[String]) -> Option<Vec<&str>> {
    let opens_files = args
        .iter()
        .any(|word| word.starts_with("-exec") || word.starts_with("-ok"));
    let folders = args
        .iter()
        .map(String::as_str)
        .skip_while(|word| matches!(*word, "-H" | "-L" | "-P"))
        .take_while(|word| !word.starts_with(['-', '(', '!']));
    opens_files.then(|| folders.collect())
}

fn searched_files<'a>(program: &str, args: &'a [String]) -> Option<Vec<&'a str>> {
    let goes_deep = SEARCHERS.contains(&program)
        || program == "rgrep"
        || args.iter().any(|word| recurses(word));
    let only_lists = args.iter().any(|word| word == "--files");
    let has_text_option = args.iter().any(|word| gives_text(word));
    let mut operands = args
        .iter()
        .enumerate()
        .filter(|(at, word)| {
            !word.starts_with('-')
                && !at
                    .checked_sub(1)
                    .is_some_and(|at| waits_for_text(&args[at]))
        })
        .map(|(_, word)| word.as_str());
    let has_text = has_text_option || operands.next().is_some();
    if !goes_deep || only_lists || !has_text {
        return None;
    }
    Some(operands.collect())
}

fn recurses(word: &str) -> bool {
    let is_long = word.starts_with("--") && word.contains("recurs");
    is_long || word == "recurse" || names(word, "-r") || names(word, "-R")
}

fn gives_text(word: &str) -> bool {
    TEXT_OPTIONS.iter().any(|option| names(word, option))
}

fn waits_for_text(word: &str) -> bool {
    let has_no_value = word.starts_with("--") || word.ends_with(['e', 'f']);
    gives_text(word) && has_no_value && !word.contains('=')
}
