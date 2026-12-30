pub(super) fn is_env_template(path: &str, mentions: &dyn Fn(&str) -> bool) -> bool {
    is_template_with_seps(path, &['/', ':'], mentions)
}

pub(super) fn is_env_template_path(path: &str, mentions: &dyn Fn(&str) -> bool) -> bool {
    is_template_with_seps(path, &['/'], mentions)
}

fn is_template_with_seps(path: &str, seps: &[char], mentions: &dyn Fn(&str) -> bool) -> bool {
    let (prefix, name) = match path.rfind(seps) {
        Some(idx) => (&path[..idx], &path[idx + 1..]),
        None => ("", path),
    };
    matches!(name, ".env.example" | ".env.sample")
        && (prefix.is_empty() || !prefix.split(seps).any(mentions))
}

pub(super) fn exposed_words(command: &str, mentions: &dyn Fn(&str) -> bool) -> Option<Vec<String>> {
    let script = parse_script(command)?;
    let mut analyzer = Analyzer {
        mentions,
        exposed: Vec::new(),
        saved_text: false,
        excused_non_jq: false,
        saw_unknown: false,
    };
    analyzer.check_script(&script)?;
    Some(analyzer.exposed)
}

pub(super) fn one_workmux_command(source: &str) -> Option<Vec<String>> {
    let is_named_plainly = source.trim_start_matches(' ').starts_with("workmux");
    one_command(source).filter(|words| is_named_plainly && words[0] == "workmux")
}

pub(crate) fn one_command(source: &str) -> Option<Vec<String>> {
    if source.contains("\\\n") || source.contains(|ch: char| ch.is_control() && ch != '\n') {
        return None;
    }
    let script = parse_script(source)?;
    let [pipeline] = script.as_slice() else {
        return None;
    };
    let [command] = pipeline.commands.as_slice() else {
        return None;
    };
    let plain = command.redirects.is_empty()
        && command.heredocs.is_empty()
        && command.words.iter().all(Word::is_fixed)
        && !command.words.is_empty()
        && is_only_words(source, &command.words);
    plain.then(|| {
        command
            .words
            .iter()
            .map(|word| word.value.clone())
            .collect()
    })
}

/// One command that a shell text runs, also one inside `$(...)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub words: Vec<String>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub has_here_text: bool,
    pub takes_pipe: bool,
    /// No word or redirect depends on a variable, a pattern or another command.
    pub is_fixed: bool,
}

impl Part {
    pub fn is_only_words(&self) -> bool {
        self.is_fixed && self.reads.is_empty() && self.writes.is_empty() && !self.has_here_text
    }
}

/// `None` when the text can't be taken apart.
pub(crate) fn parts(source: &str) -> Option<Vec<Part>> {
    let is_odd = |ch: char| ch.is_control() && !matches!(ch, '\n' | '\t');
    (!source.contains(is_odd))
        .then(|| parse_script(source))
        .flatten()
        .map(|script| script_parts(&script))
}

const ROUGH_ENDS: [char; 7] = [';', '|', '&', '(', ')', '`', '\n'];

/// A guess at the commands in a text that `parts` can't take apart, or that a shell gets as one word.
pub(crate) fn rough_parts(source: &str) -> Vec<Part> {
    let pieces = source.split_inclusive(ROUGH_ENDS);
    let before = [""].into_iter().chain(pieces.clone());
    pieces
        .zip(before)
        .flat_map(|(piece, before)| {
            let takes_pipe = before.len() > 1 && before.ends_with('|');
            rough_command(piece.trim_end_matches(ROUGH_ENDS), takes_pipe)
        })
        .collect()
}

fn rough_command(text: &str, takes_pipe: bool) -> Vec<Part> {
    let words: Vec<String> = text
        .replace('>', " > ")
        .replace('<', " ")
        .split_whitespace()
        .map(|word| word.replace(['\'', '"', '\\'], ""))
        .skip_while(|word| is_shell_word(word))
        .collect();
    let folder_change = words
        .iter()
        .take_while(|word| !word.starts_with('#'))
        .position(|word| matches!(word.as_str(), "cd" | "pushd"))
        .filter(|at| *at > 0)
        .map(|at| rough_part(words[at..].to_vec(), takes_pipe));
    [rough_part(words, takes_pipe)]
        .into_iter()
        .chain(folder_change)
        .collect()
}

fn rough_part(words: Vec<String>, takes_pipe: bool) -> Part {
    Part {
        reads: Vec::new(),
        writes: words
            .windows(2)
            .filter(|pair| pair[0] == ">")
            .map(|pair| pair[1].clone())
            .collect(),
        words,
        has_here_text: false,
        takes_pipe,
        is_fixed: false,
    }
}

fn script_parts(script: &Script) -> Vec<Part> {
    script
        .iter()
        .flat_map(|pipeline| pipeline.commands.iter().enumerate())
        .flat_map(|(at, command)| {
            let nested = command
                .words
                .iter()
                .chain(command.redirects.iter().map(|redirect| &redirect.target))
                .chain(&command.heredocs)
                .flat_map(|word| &word.substitutions)
                .flat_map(script_parts);
            [command.part(at > 0)].into_iter().chain(nested)
        })
        .collect()
}

fn is_only_words(source: &str, words: &[Word]) -> bool {
    words
        .iter()
        .try_fold(source, |rest, word| {
            rest.trim_start_matches(' ').strip_prefix(word.raw.as_str())
        })
        .is_some_and(|rest| rest.trim_matches(' ').is_empty())
}

#[derive(Debug, Clone)]
struct Word {
    raw: String,
    value: String,
    exact: bool,
    starts_with_expansion: bool,
    substitutions: Vec<Script>,
}

impl Word {
    fn is_fixed(&self) -> bool {
        self.exact && self.substitutions.is_empty() && !self.starts_with_expansion
    }

    fn is_literal(&self) -> bool {
        self.exact
            && self.substitutions.is_empty()
            && self.raw == self.value
            && !self.starts_with_expansion
    }

    fn is_in_home(&self) -> bool {
        self.raw.starts_with("~/") && !self.raw.contains(['$', '`', '*', '?', '[', ']', '{', '}'])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedirectKind {
    Input,
    Output,
    Append,
    OutputBoth,
    AppendBoth,
    DupFd,
    HereString,
    HereDoc,
}

impl RedirectKind {
    /// `None` when the target isn't a file.
    fn writes(self) -> Option<bool> {
        match self {
            Self::Output | Self::Append | Self::OutputBoth | Self::AppendBoth => Some(true),
            Self::Input => Some(false),
            Self::DupFd | Self::HereString | Self::HereDoc => None,
        }
    }
}

#[derive(Debug, Clone)]
struct Redirect {
    kind: RedirectKind,
    target: Word,
}

#[derive(Debug, Clone)]
struct Command {
    words: Vec<Word>,
    redirects: Vec<Redirect>,
    heredocs: Vec<Word>,
}

impl Command {
    fn part(&self, takes_pipe: bool) -> Part {
        let targets = |writes: bool| {
            self.redirects
                .iter()
                .filter(|redirect| redirect.kind.writes() == Some(writes))
                .map(|redirect| redirect.target.value.clone())
                .collect()
        };
        Part {
            words: self.words.iter().map(|word| word.value.clone()).collect(),
            reads: targets(false),
            writes: targets(true),
            has_here_text: !self.heredocs.is_empty()
                || self.redirects.iter().any(|redirect| {
                    matches!(
                        redirect.kind,
                        RedirectKind::HereString | RedirectKind::HereDoc
                    )
                }),
            takes_pipe,
            is_fixed: self
                .words
                .iter()
                .chain(self.redirects.iter().map(|redirect| &redirect.target))
                .all(|word| word.is_fixed() || word.is_in_home())
                && self.heredocs.iter().all(|doc| doc.substitutions.is_empty()),
        }
    }
}

#[derive(Debug, Clone)]
struct Pipeline {
    raw: String,
    commands: Vec<Command>,
}

type Script = Vec<Pipeline>;

struct PendingHereDoc {
    pipeline_idx: usize,
    cmd_idx: usize,
    delim: String,
    expand: bool,
}

enum PipeSep {
    Pipe,
    EndOfPipeline,
    Newline,
    CloseSubshell,
    Eof,
}

enum WordItem {
    Word(Word),
    Redirect(RedirectKind),
}

enum RedirectHead {
    Op(RedirectKind),
    HereDoc,
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

fn parse_script(src: &str) -> Option<Script> {
    let mut parser = Parser { src, pos: 0 };
    let script = parser.read_script(false)?;
    if parser.pos != src.len() {
        return None;
    }
    Some(script)
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn starts_with(&self, s: &str) -> bool {
        self.rest().starts_with(s)
    }

    fn skip_hspaces(&mut self) {
        for _ in 0..=self.src.len() {
            match self.peek() {
                Some(' ' | '\t') => {
                    self.bump();
                }
                _ if self.starts_with("\\\n") => {
                    self.pos += 2;
                }
                _ => break,
            }
        }
    }

    fn read_script(&mut self, in_subshell: bool) -> Option<Script> {
        let mut pipelines = Vec::new();
        let mut pending = Vec::new();

        for _ in 0..=self.src.len() {
            self.skip_hspaces();
            if self.peek() == Some('\n') {
                self.bump();
                if !pending.is_empty() {
                    self.flush_heredocs(&mut pipelines, &mut pending)?;
                }
                continue;
            }
            if self.peek() == Some(';') {
                self.bump();
                continue;
            }
            if self.peek() == Some(')') {
                if !in_subshell || !pending.is_empty() {
                    return None;
                }
                return Some(pipelines);
            }
            if self.peek().is_none() {
                if in_subshell || !pending.is_empty() {
                    return None;
                }
                return Some(pipelines);
            }

            let pipeline_idx = pipelines.len();
            let (pipeline, has_newline, closed_subshell) =
                self.read_pipeline(in_subshell, pipeline_idx, &mut pending)?;
            if pipeline
                .commands
                .iter()
                .any(|c| !c.words.is_empty() || !c.redirects.is_empty())
            {
                pipelines.push(pipeline);
            }
            if has_newline && !pending.is_empty() {
                self.flush_heredocs(&mut pipelines, &mut pending)?;
            }
            if closed_subshell {
                if !in_subshell || !pending.is_empty() {
                    return None;
                }
                return Some(pipelines);
            }
        }
        None
    }

    fn read_pipeline(
        &mut self,
        in_subshell: bool,
        pipeline_idx: usize,
        pending: &mut Vec<PendingHereDoc>,
    ) -> Option<(Pipeline, bool, bool)> {
        let start = self.pos;
        let mut commands = Vec::new();
        let mut has_newline = false;
        let mut closed_subshell = false;

        for _ in 0..=self.src.len() {
            let cmd_idx = commands.len();
            let (cmd, sep) = self.read_command(in_subshell, pipeline_idx, cmd_idx, pending)?;
            if !cmd.words.is_empty() || !cmd.redirects.is_empty() {
                commands.push(cmd);
            } else if matches!(sep, PipeSep::Pipe) {
                return None;
            }
            match sep {
                PipeSep::Pipe => continue,
                PipeSep::EndOfPipeline => {
                    let end = self.pos;
                    return Some((
                        Pipeline {
                            raw: self.src[start..end].to_string(),
                            commands,
                        },
                        false,
                        false,
                    ));
                }
                PipeSep::Newline => {
                    has_newline = true;
                    break;
                }
                PipeSep::CloseSubshell => {
                    closed_subshell = true;
                    break;
                }
                PipeSep::Eof => break,
            }
        }

        let end = self.pos;
        Some((
            Pipeline {
                raw: self.src[start..end].to_string(),
                commands,
            },
            has_newline,
            closed_subshell,
        ))
    }

    fn read_command(
        &mut self,
        in_subshell: bool,
        pipeline_idx: usize,
        cmd_idx: usize,
        pending: &mut Vec<PendingHereDoc>,
    ) -> Option<(Command, PipeSep)> {
        let mut cmd = Command {
            words: Vec::new(),
            redirects: Vec::new(),
            heredocs: Vec::new(),
        };

        for _ in 0..=self.src.len() {
            self.skip_hspaces();
            if let Some(sep) = self.try_command_separator(in_subshell)? {
                return Some((cmd, sep));
            }
            let item = self.read_command_item()?;
            match item {
                WordItem::Word(word) => cmd.words.push(word),
                WordItem::Redirect(kind) => {
                    self.skip_hspaces();
                    let target = self.read_word()?;
                    if kind == RedirectKind::HereDoc {
                        let (delim, expand) = heredoc_delimiter(&target)?;
                        pending.push(PendingHereDoc {
                            pipeline_idx,
                            cmd_idx,
                            delim,
                            expand,
                        });
                    }
                    cmd.redirects.push(Redirect { kind, target });
                }
            }
        }
        None
    }

    fn try_command_separator(&mut self, in_subshell: bool) -> Option<Option<PipeSep>> {
        match self.peek() {
            None => Some(Some(PipeSep::Eof)),
            Some('\n') => {
                self.bump();
                Some(Some(PipeSep::Newline))
            }
            Some(';') => {
                self.bump();
                Some(Some(PipeSep::EndOfPipeline))
            }
            Some(')') => {
                if !in_subshell {
                    return None;
                }
                Some(Some(PipeSep::CloseSubshell))
            }
            Some('(') => None,
            Some('|') => {
                if self.starts_with("||") {
                    self.pos += 2;
                    Some(Some(PipeSep::EndOfPipeline))
                } else if self.starts_with("|&") {
                    None
                } else {
                    self.pos += 1;
                    Some(Some(PipeSep::Pipe))
                }
            }
            Some('&') => {
                if self.starts_with("&&") {
                    self.pos += 2;
                    Some(Some(PipeSep::EndOfPipeline))
                } else if self.starts_with("&>") {
                    Some(None)
                } else {
                    None
                }
            }
            Some('#') => None,
            _ => Some(None),
        }
    }

    fn read_command_item(&mut self) -> Option<WordItem> {
        if let Some(kind) = self.try_redirect()? {
            return Some(WordItem::Redirect(kind));
        }
        let word = self.read_word()?;
        Some(WordItem::Word(word))
    }

    fn try_redirect(&mut self) -> Option<Option<RedirectKind>> {
        let saved = self.pos;
        if self.starts_with("&>>") {
            self.pos += 3;
            return Some(Some(RedirectKind::AppendBoth));
        }
        if self.starts_with("&>") {
            self.pos += 2;
            return Some(Some(RedirectKind::OutputBoth));
        }
        let digits_len = self
            .rest()
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let after_digits = &self.rest()[digits_len..];
        if digits_len > 0 && (after_digits.starts_with('<') || after_digits.starts_with('>')) {
            self.pos += digits_len;
        } else if digits_len > 0 {
            self.pos = saved;
            return Some(None);
        }
        match self.try_redirect_op()? {
            Some(RedirectHead::Op(kind)) => Some(Some(kind)),
            Some(RedirectHead::HereDoc) => Some(Some(RedirectKind::HereDoc)),
            None => {
                self.pos = saved;
                Some(None)
            }
        }
    }

    fn try_redirect_op(&mut self) -> Option<Option<RedirectHead>> {
        if self.starts_with("<<<") {
            self.pos += 3;
            return Some(Some(RedirectHead::Op(RedirectKind::HereString)));
        }
        if self.starts_with("<<-") {
            return None;
        }
        if self.starts_with("<<") {
            self.pos += 2;
            return Some(Some(RedirectHead::HereDoc));
        }
        if self.starts_with("<(") || self.starts_with(">(") || self.starts_with("<>") {
            return None;
        }
        if self.starts_with(">|") {
            return None;
        }
        if self.starts_with("<&") {
            self.pos += 2;
            return if self.dup_fd_follows() {
                Some(Some(RedirectHead::Op(RedirectKind::DupFd)))
            } else {
                None
            };
        }
        if self.starts_with(">&") {
            self.pos += 2;
            return if self.dup_fd_follows() {
                Some(Some(RedirectHead::Op(RedirectKind::DupFd)))
            } else {
                Some(Some(RedirectHead::Op(RedirectKind::OutputBoth)))
            };
        }
        if self.starts_with(">>") {
            self.pos += 2;
            return Some(Some(RedirectHead::Op(RedirectKind::Append)));
        }
        if self.starts_with(">") {
            self.pos += 1;
            return Some(Some(RedirectHead::Op(RedirectKind::Output)));
        }
        if self.starts_with("<") {
            self.pos += 1;
            return Some(Some(RedirectHead::Op(RedirectKind::Input)));
        }
        Some(None)
    }

    fn dup_fd_follows(&self) -> bool {
        matches!(self.peek(), Some('-')) || matches!(self.peek(), Some(ch) if ch.is_ascii_digit())
    }

    fn read_word(&mut self) -> Option<Word> {
        let start = self.pos;
        let mut value = String::new();
        let mut exact = true;
        let mut starts_with_expansion = false;
        let mut substitutions = Vec::new();
        let mut started = false;

        for _ in 0..=self.src.len() {
            let Some(ch) = self.peek() else {
                break;
            };
            if is_word_break(ch) {
                break;
            }
            if ch == '#' && !started {
                return None;
            }
            if matches!(ch, '~' | '=') && !started {
                exact = false;
            }
            let at_value_start = value.is_empty();
            started = true;
            match ch {
                '\'' => self.read_single_quoted(&mut value)?,
                '"' => {
                    let (has_exp, start_exp) =
                        self.read_double_quoted(&mut value, &mut substitutions)?;
                    if has_exp {
                        exact = false;
                    }
                    if start_exp {
                        starts_with_expansion = true;
                    }
                }
                '\\' => {
                    self.bump();
                    let escaped = self.bump()?;
                    if escaped != '\n' {
                        value.push(escaped);
                    }
                }
                '$' => {
                    self.read_dollar(&mut value, &mut substitutions)?;
                    exact = false;
                    if at_value_start {
                        starts_with_expansion = true;
                    }
                }
                '`' => return None,
                '*' | '?' | '[' | ']' | '{' | '}' => {
                    self.bump();
                    value.push(ch);
                    exact = false;
                }
                _ => {
                    self.bump();
                    value.push(ch);
                }
            }
        }

        if !started {
            return None;
        }
        let raw = self.src[start..self.pos].to_string();
        if value.starts_with(['~', '=', '#']) {
            exact = false;
        }
        Some(Word {
            raw,
            value,
            exact,
            starts_with_expansion,
            substitutions,
        })
    }

    fn read_single_quoted(&mut self, value: &mut String) -> Option<()> {
        self.bump();
        let start = self.pos;
        let len = self.rest().find('\'')?;
        value.push_str(&self.src[start..start + len]);
        self.pos = start + len + 1;
        Some(())
    }

    fn read_double_quoted(
        &mut self,
        value: &mut String,
        substitutions: &mut Vec<Script>,
    ) -> Option<(bool, bool)> {
        self.bump();
        let mut has_exp = false;
        let mut start_exp = false;

        for _ in 0..=self.src.len() {
            let ch = self.bump()?;
            match ch {
                '"' => return Some((has_exp, start_exp)),
                '`' => return None,
                '\\' => self.read_double_quoted_escape(value)?,
                '$' => {
                    let at_value_start = value.is_empty();
                    self.pos -= 1;
                    self.read_dollar(value, substitutions)?;
                    has_exp = true;
                    if at_value_start {
                        start_exp = true;
                    }
                }
                other => value.push(other),
            }
        }
        None
    }

    fn read_double_quoted_escape(&mut self, value: &mut String) -> Option<()> {
        let next = self.bump()?;
        match next {
            '\n' => None,
            '$' | '`' | '"' | '\\' => {
                value.push(next);
                Some(())
            }
            other => {
                value.push('\\');
                value.push(other);
                Some(())
            }
        }
    }

    fn read_dollar(&mut self, value: &mut String, substitutions: &mut Vec<Script>) -> Option<()> {
        self.bump();
        match self.peek()? {
            '(' => {
                if self.starts_with("((") {
                    return None;
                }
                self.bump();
                let inner = self.read_script(true)?;
                if self.bump() != Some(')') {
                    return None;
                }
                substitutions.push(inner);
                value.push_str("$()");
                Some(())
            }
            '{' => {
                self.bump();
                let name = self.read_var_name()?;
                if name == "_" || self.bump() != Some('}') {
                    return None;
                }
                value.push_str("${");
                value.push_str(name);
                value.push('}');
                Some(())
            }
            '\'' | '"' => None,
            ch if is_var_start(ch) => {
                let name = self.read_var_name()?;
                if name == "_" {
                    return None;
                }
                value.push('$');
                value.push_str(name);
                Some(())
            }
            _ => None,
        }
    }

    fn read_var_name(&mut self) -> Option<&'a str> {
        let start = self.pos;
        let first = self.peek()?;
        if !is_var_start(first) {
            return None;
        }
        let len = self
            .rest()
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        self.pos += len;
        Some(&self.src[start..self.pos])
    }

    fn flush_heredocs(
        &mut self,
        pipelines: &mut [Pipeline],
        pending: &mut Vec<PendingHereDoc>,
    ) -> Option<()> {
        let docs = std::mem::take(pending);
        for doc in docs {
            let word = self.read_heredoc_body(&doc.delim, doc.expand)?;
            let pipeline = pipelines.get_mut(doc.pipeline_idx)?;
            let cmd = pipeline.commands.get_mut(doc.cmd_idx)?;
            cmd.heredocs.push(word);
        }
        Some(())
    }

    fn read_heredoc_body(&mut self, delim: &str, expand: bool) -> Option<Word> {
        let body_start = self.pos;
        let body_end = self.find_heredoc_end(delim)?;
        let raw = self.src[body_start..body_end].to_string();
        if !expand {
            return Some(Word {
                raw: raw.clone(),
                value: raw,
                exact: true,
                starts_with_expansion: false,
                substitutions: Vec::new(),
            });
        }
        let mut inner = Parser { src: &raw, pos: 0 };
        let mut value = String::new();
        let mut substitutions = Vec::new();
        inner.parse_expanding_heredoc(&mut value, &mut substitutions)?;
        Some(Word {
            raw,
            value,
            exact: substitutions.is_empty(),
            starts_with_expansion: false,
            substitutions,
        })
    }

    fn find_heredoc_end(&mut self, delim: &str) -> Option<usize> {
        for _ in 0..=self.src.len() {
            let line_start = self.pos;
            if line_start >= self.src.len() {
                return None;
            }
            let (line_end, next_pos) = match self.rest().find('\n') {
                Some(idx) => (line_start + idx, line_start + idx + 1),
                None => (self.src.len(), self.src.len()),
            };
            self.pos = next_pos;
            if &self.src[line_start..line_end] == delim {
                return Some(line_start);
            }
        }
        None
    }

    fn parse_expanding_heredoc(
        &mut self,
        value: &mut String,
        substitutions: &mut Vec<Script>,
    ) -> Option<()> {
        for _ in 0..=self.src.len() {
            let Some(ch) = self.bump() else {
                return Some(());
            };
            match ch {
                '`' => return None,
                '\\' => {
                    let Some(next) = self.bump() else {
                        value.push('\\');
                        return Some(());
                    };
                    if next == '\n' {
                        return None;
                    }
                    value.push(next);
                }
                '$' => {
                    self.pos -= 1;
                    self.read_dollar(value, substitutions)?;
                }
                other => value.push(other),
            }
        }
        None
    }
}

fn is_word_break(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t' | '\n' | ';' | '|' | '&' | '<' | '>' | '(' | ')'
    )
}

fn is_var_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn heredoc_delimiter(word: &Word) -> Option<(String, bool)> {
    if !word.substitutions.is_empty() || word.starts_with_expansion || word.value.is_empty() {
        return None;
    }
    if word.raw.contains(['*', '?', '[', ']', '{', '}']) {
        return None;
    }
    let quoted = word.raw.contains(['\'', '"', '\\']);
    Some((word.value.clone(), !quoted))
}

#[derive(Default)]
struct CommandOutcome {
    exposed: Vec<String>,
    excused_non_jq: bool,
    excused_jq: bool,
    excused_template: bool,
    saves_command_kind: bool,
    writes_to_file: bool,
    disallowed_save_target: bool,
    sub_saved_text: bool,
    saw_unknown: bool,
}

impl CommandOutcome {
    fn excused_any(&self) -> bool {
        self.excused_non_jq || self.excused_jq || self.excused_template
    }

    fn saves(&self) -> bool {
        (self.writes_to_file && self.excused_any())
            || (self.saves_command_kind && (self.excused_non_jq || self.excused_template))
            || self.sub_saved_text
    }

    fn merge(&mut self, other: CommandOutcome) {
        self.exposed.extend(other.exposed);
        self.excused_non_jq |= other.excused_non_jq;
        self.excused_jq |= other.excused_jq;
        self.excused_template |= other.excused_template;
        self.saves_command_kind |= other.saves_command_kind;
        self.writes_to_file |= other.writes_to_file;
        self.disallowed_save_target |= other.disallowed_save_target;
        self.sub_saved_text |= other.sub_saved_text;
        self.saw_unknown |= other.saw_unknown;
    }
}

struct Analyzer<'a> {
    mentions: &'a dyn Fn(&str) -> bool,
    exposed: Vec<String>,
    saved_text: bool,
    excused_non_jq: bool,
    saw_unknown: bool,
}

impl<'a> Analyzer<'a> {
    fn check_script(&mut self, script: &Script) -> Option<()> {
        for pipeline in script {
            self.check_pipeline(pipeline)?;
        }
        Some(())
    }

    fn check_pipeline(&mut self, pipeline: &Pipeline) -> Option<()> {
        let mut combined = CommandOutcome::default();
        let mut all_known = !pipeline.commands.is_empty();

        for (stage, cmd) in pipeline.commands.iter().enumerate() {
            if has_redirect_substitution(cmd) || has_refused_command_name(cmd) {
                return None;
            }
            match self.check_command(cmd, stage > 0) {
                Some(outcome) => combined.merge(outcome),
                None => {
                    all_known = false;
                }
            }
        }

        let saves_here = combined.saves();
        let unknown_here = !all_known || combined.saw_unknown;
        if (self.saved_text || saves_here) && unknown_here {
            return None;
        }
        self.saw_unknown |= unknown_here;

        if !all_known {
            self.emit_raw_pipeline(pipeline);
            return Some(());
        }

        if saves_here && combined.disallowed_save_target {
            self.emit_raw_pipeline(pipeline);
            return Some(());
        }
        if saves_here {
            self.saved_text = true;
        }
        self.excused_non_jq |= combined.excused_non_jq || combined.excused_template;
        self.exposed.extend(combined.exposed);
        Some(())
    }

    fn emit_raw_pipeline(&mut self, pipeline: &Pipeline) {
        self.exposed.push(pipeline.raw.clone());
        let heredocs = pipeline
            .commands
            .iter()
            .flat_map(|cmd| cmd.heredocs.iter())
            .map(|doc| doc.raw.clone());
        self.exposed.extend(heredocs);
    }

    fn check_command(&self, cmd: &Command, piped_in: bool) -> Option<CommandOutcome> {
        let first = cmd.words.first()?;
        if !first.is_literal() {
            return None;
        }
        let name = first.value.as_str();
        let reads_stdin = piped_in
            || cmd.redirects.iter().any(|r| {
                matches!(
                    r.kind,
                    RedirectKind::Input | RedirectKind::HereString | RedirectKind::HereDoc
                )
            });

        let mut outcome = match name {
            "echo" => self.check_echo(cmd)?,
            "printf" => self.check_printf(cmd)?,
            "cat" | "head" | "tail" | "cut" | "grep" | "ls" | "test" | "[" | "true" | "pwd"
            | "mkdir" | "cd" | "tr" | "diff" => self.check_plain_command(cmd)?,
            "rg" => self.check_rg(cmd)?,
            "wc" => self.check_wc(cmd)?,
            "sed" => self.check_sed(cmd)?,
            "git" => self.check_git(cmd, reads_stdin)?,
            "gh" => self.check_gh(cmd)?,
            "jq" => self.check_jq(cmd)?,
            "workmux" | "fleet-worker" => self.check_send(cmd)?,
            _ if is_fleet_worker_path(name, self.mentions) => self.check_send(cmd)?,
            _ => return None,
        };

        self.check_redirects(cmd, &mut outcome)?;
        self.check_heredocs(cmd, &mut outcome)?;
        Some(outcome)
    }

    fn check_echo(&self, cmd: &Command) -> Option<CommandOutcome> {
        let mut outcome = CommandOutcome::default();
        for word in &cmd.words[1..] {
            self.check_text_word(word, false, &mut outcome)?;
        }
        Some(outcome)
    }

    fn check_printf(&self, cmd: &Command) -> Option<CommandOutcome> {
        if let Some(arg) = cmd.words.get(1)
            && (is_dynamic_option(arg) || arg.value.starts_with("-v"))
        {
            return None;
        }
        self.check_echo(cmd)
    }

    fn check_plain_command(&self, cmd: &Command) -> Option<CommandOutcome> {
        let mut outcome = CommandOutcome::default();
        for word in &cmd.words[1..] {
            self.check_non_text_word(word, &mut outcome)?;
        }
        Some(outcome)
    }

    fn check_rg(&self, cmd: &Command) -> Option<CommandOutcome> {
        let mut outcome = CommandOutcome::default();
        for word in &cmd.words[1..] {
            if is_dynamic_option(word)
                || word.value.starts_with("--pre")
                || word.value.starts_with("--hostname-bin")
            {
                return None;
            }
            self.check_non_text_word(word, &mut outcome)?;
        }
        Some(outcome)
    }

    fn check_wc(&self, cmd: &Command) -> Option<CommandOutcome> {
        let mut outcome = CommandOutcome::default();
        for word in &cmd.words[1..] {
            if is_dynamic_option(word) || (word.value.starts_with("--") && word.value != "--") {
                return None;
            }
            self.check_non_text_word(word, &mut outcome)?;
        }
        Some(outcome)
    }

    fn check_sed(&self, cmd: &Command) -> Option<CommandOutcome> {
        let mut outcome = CommandOutcome::default();
        let mut saw_script = false;
        let mut after_dd = false;

        for word in &cmd.words[1..] {
            if !saw_script && !after_dd && word.value == "--" {
                after_dd = true;
                continue;
            }
            if !saw_script && !after_dd && word.value.starts_with('-') && word.value.len() > 1 {
                if !word.exact || !word.substitutions.is_empty() {
                    return None;
                }
                if !is_safe_sed_flags(&word.value) {
                    return None;
                }
                continue;
            }
            if !saw_script {
                if !word.exact || !word.substitutions.is_empty() || !is_safe_sed_script(&word.value)
                {
                    return None;
                }
                saw_script = true;
                self.check_non_text_word(word, &mut outcome)?;
                continue;
            }
            self.check_non_text_word(word, &mut outcome)?;
        }

        saw_script.then_some(outcome)
    }

    fn check_git(&self, cmd: &Command, reads_stdin: bool) -> Option<CommandOutcome> {
        let mut idx = 1;
        let mut outcome = CommandOutcome::default();

        if cmd.words.get(idx).is_some_and(|w| w.value == "-C") {
            let dir = cmd.words.get(idx + 1)?;
            self.check_non_text_word(dir, &mut outcome)?;
            idx += 2;
        } else if let Some(word) = cmd.words.get(idx)
            && word.value.starts_with("-C")
            && word.value.len() > 2
        {
            self.check_non_text_word(word, &mut outcome)?;
            idx += 1;
        }

        let sub = cmd.words.get(idx)?;
        if !sub.is_literal() || !is_allowed_git_subcommand(&sub.value) {
            return None;
        }
        let is_commit = sub.value == "commit";
        if is_commit {
            outcome.saves_command_kind = true;
        }

        let mut has_stdin_file = false;
        self.check_git_args(
            &cmd.words[idx + 1..],
            is_commit,
            &mut has_stdin_file,
            &mut outcome,
        )?;
        if reads_stdin && !(is_commit && has_stdin_file) {
            return None;
        }
        Some(outcome)
    }

    fn check_git_args(
        &self,
        args: &[Word],
        is_commit: bool,
        has_stdin_file: &mut bool,
        outcome: &mut CommandOutcome,
    ) -> Option<()> {
        let mut after_dd = false;
        let mut expect_message = false;
        let mut expect_file = false;

        for word in args {
            if expect_message {
                expect_message = false;
                self.check_text_word(word, false, outcome)?;
                continue;
            }
            if expect_file {
                expect_file = false;
                if word.is_literal() && word.value == "-" {
                    *has_stdin_file = true;
                }
                self.check_non_text_word(word, outcome)?;
                continue;
            }
            if !after_dd && word.value == "--" {
                after_dd = true;
                continue;
            }
            if is_dynamic_option(word) {
                return None;
            }
            if !after_dd && is_forbidden_git_option(&word.value) {
                return None;
            }
            if !after_dd && is_commit && word.value == "--message" {
                expect_message = true;
                continue;
            }
            if !after_dd && is_commit && word.value.starts_with("--message=") {
                self.check_text_word(word, false, outcome)?;
                continue;
            }
            if !after_dd && is_commit && word.value == "--file" {
                expect_file = true;
                continue;
            }
            if !after_dd && is_commit && word.value == "--file=-" {
                *has_stdin_file = true;
                continue;
            }
            if !after_dd
                && word.value.starts_with('-')
                && !word.value.starts_with("--")
                && word.value.len() > 1
            {
                match classify_git_short_flag(&word.value, is_commit)? {
                    GitShortFlag::ExpectMessage => expect_message = true,
                    GitShortFlag::InlineMessage => self.check_text_word(word, false, outcome)?,
                    GitShortFlag::ExpectFile => expect_file = true,
                    GitShortFlag::InlineFile(is_dash) => {
                        if is_dash {
                            *has_stdin_file = true;
                        }
                        self.check_non_text_word(word, outcome)?;
                    }
                    GitShortFlag::Other => self.check_non_text_word(word, outcome)?,
                }
                continue;
            }
            self.check_non_text_word(word, outcome)?;
        }
        Some(())
    }

    fn check_gh(&self, cmd: &Command) -> Option<CommandOutcome> {
        let sub = cmd.words.get(1)?;
        if !sub.is_literal()
            || !matches!(sub.value.as_str(), "pr" | "issue" | "api" | "run" | "repo")
        {
            return None;
        }
        let sub_name = sub.value.as_str();
        let mut outcome = CommandOutcome {
            saves_command_kind: true,
            ..CommandOutcome::default()
        };
        let mut after_dd = false;
        let mut pending: Option<GhTextKind> = None;

        for word in &cmd.words[2..] {
            if let Some(kind) = pending.take() {
                self.check_text_word(word, kind == GhTextKind::Jq, &mut outcome)?;
                continue;
            }
            if !after_dd && word.value == "--" {
                after_dd = true;
                continue;
            }
            if !after_dd && let Some((kind, inline)) = match_gh_text_flag(sub_name, &word.value) {
                if inline {
                    self.check_text_word(word, kind == GhTextKind::Jq, &mut outcome)?;
                } else {
                    pending = Some(kind);
                }
                continue;
            }
            self.check_non_text_word(word, &mut outcome)?;
        }
        Some(outcome)
    }

    fn check_jq(&self, cmd: &Command) -> Option<CommandOutcome> {
        let mut outcome = CommandOutcome::default();
        let mut after_dd = false;
        let mut skip_arg_pair = 0usize;
        let mut saw_filter = false;

        for word in &cmd.words[1..] {
            if skip_arg_pair > 0 {
                skip_arg_pair -= 1;
                self.check_non_text_word(word, &mut outcome)?;
                continue;
            }
            if !saw_filter {
                self.parse_jq_pre_filter_word(
                    word,
                    &mut after_dd,
                    &mut skip_arg_pair,
                    &mut saw_filter,
                    &mut outcome,
                )?;
                continue;
            }
            if is_dynamic_option(word)
                || word.value.starts_with("--from-file")
                || is_jq_short_f_cluster(&word.value)
            {
                return None;
            }
            self.check_non_text_word(word, &mut outcome)?;
        }
        saw_filter.then_some(outcome)
    }

    fn parse_jq_pre_filter_word(
        &self,
        word: &Word,
        after_dd: &mut bool,
        skip_arg_pair: &mut usize,
        saw_filter: &mut bool,
        outcome: &mut CommandOutcome,
    ) -> Option<()> {
        if !*after_dd && word.value == "--" {
            *after_dd = true;
            return Some(());
        }
        if !*after_dd && word.value.starts_with('-') && word.value.len() > 1 {
            if !word.exact || !word.substitutions.is_empty() {
                return None;
            }
            if matches!(word.value.as_str(), "--arg" | "--argjson") {
                *skip_arg_pair = 2;
                return Some(());
            }
            return is_jq_flag_without_arg(&word.value).then_some(());
        }
        if !word.exact || !word.substitutions.is_empty() {
            return None;
        }
        if word.value.contains("import") || word.value.contains("include") {
            return None;
        }
        *saw_filter = true;
        if (self.mentions)(&word.value) || (self.mentions)(&word.raw) {
            outcome.excused_jq = true;
        }
        Some(())
    }

    fn check_send(&self, cmd: &Command) -> Option<CommandOutcome> {
        let action = cmd.words.get(1)?;
        let target = cmd.words.get(2)?;
        let message = cmd.words.get(3)?;
        if !action.is_literal() || action.value != "send" {
            return None;
        }
        if target.value.starts_with('-') || message.value.starts_with('-') {
            return None;
        }
        let mut outcome = CommandOutcome {
            saves_command_kind: true,
            ..CommandOutcome::default()
        };
        self.check_non_text_word(target, &mut outcome)?;
        self.check_text_word(message, false, &mut outcome)?;
        for extra in &cmd.words[4..] {
            self.check_non_text_word(extra, &mut outcome)?;
        }
        Some(outcome)
    }

    fn check_text_word(
        &self,
        word: &Word,
        is_jq: bool,
        outcome: &mut CommandOutcome,
    ) -> Option<()> {
        let excused_here = (self.mentions)(&word.raw) || (self.mentions)(&word.value);
        if excused_here {
            if is_jq {
                outcome.excused_jq = true;
            } else {
                outcome.excused_non_jq = true;
            }
        }
        self.check_substitutions(&word.substitutions, outcome)
    }

    fn check_non_text_word(&self, word: &Word, outcome: &mut CommandOutcome) -> Option<()> {
        if !word.substitutions.is_empty() {
            return None;
        }
        if word.exact && is_env_template(&word.value, self.mentions) {
            outcome.excused_template = true;
            return Some(());
        }
        outcome.exposed.push(word.value.clone());
        Some(())
    }

    fn check_substitutions(&self, scripts: &[Script], outcome: &mut CommandOutcome) -> Option<()> {
        for script in scripts {
            let mut sub = Analyzer {
                mentions: self.mentions,
                exposed: Vec::new(),
                saved_text: false,
                excused_non_jq: false,
                saw_unknown: false,
            };
            sub.check_script(script)?;
            outcome.exposed.extend(sub.exposed);
            outcome.excused_non_jq |= sub.excused_non_jq;
            outcome.sub_saved_text |= sub.saved_text;
            outcome.saw_unknown |= sub.saw_unknown;
        }
        Some(())
    }

    fn check_redirects(&self, cmd: &Command, outcome: &mut CommandOutcome) -> Option<()> {
        for redirect in &cmd.redirects {
            match redirect.kind {
                RedirectKind::HereDoc => {
                    self.check_non_text_word(&redirect.target, outcome)?;
                }
                RedirectKind::HereString => {
                    self.check_text_word(&redirect.target, false, outcome)?;
                }
                RedirectKind::DupFd => {
                    self.check_non_text_word(&redirect.target, outcome)?;
                }
                RedirectKind::Input => {
                    self.check_non_text_word(&redirect.target, outcome)?;
                }
                RedirectKind::Output
                | RedirectKind::Append
                | RedirectKind::OutputBoth
                | RedirectKind::AppendBoth => {
                    if redirect.target.exact && redirect.target.value == "/dev/null" {
                        continue;
                    }
                    outcome.writes_to_file = true;
                    let is_template = redirect.target.exact
                        && is_env_template(&redirect.target.value, self.mentions);
                    if is_template {
                        outcome.excused_template = true;
                    } else {
                        if !is_allowed_saved_file(&redirect.target) {
                            outcome.disallowed_save_target = true;
                        }
                        outcome.exposed.push(redirect.target.value.clone());
                    }
                }
            }
        }
        Some(())
    }

    fn check_heredocs(&self, cmd: &Command, outcome: &mut CommandOutcome) -> Option<()> {
        for doc in &cmd.heredocs {
            self.check_text_word(doc, false, outcome)?;
        }
        Some(())
    }
}

fn is_dynamic_option(word: &Word) -> bool {
    word.starts_with_expansion || (word.value.starts_with('-') && !word.exact)
}

fn has_redirect_substitution(cmd: &Command) -> bool {
    cmd.redirects
        .iter()
        .any(|r| r.kind != RedirectKind::HereString && !r.target.substitutions.is_empty())
}

fn has_refused_command_name(cmd: &Command) -> bool {
    cmd.words
        .first()
        .is_some_and(|first| is_shell_word(&first.value))
}

/// Shell keywords and builtins that run, name or change other commands.
pub(crate) fn is_shell_word(name: &str) -> bool {
    matches!(
        name,
        "if" | "then"
            | "elif"
            | "else"
            | "fi"
            | "for"
            | "while"
            | "until"
            | "do"
            | "done"
            | "case"
            | "esac"
            | "select"
            | "function"
            | "coproc"
            | "{"
            | "}"
            | "!"
            | "eval"
            | "exec"
            | "source"
            | "."
            | "command"
            | "builtin"
            | "time"
            | "trap"
            | "alias"
            | "unalias"
            | "set"
            | "setopt"
            | "shopt"
            | "declare"
            | "typeset"
            | "local"
            | "export"
            | "readonly"
            | "unset"
    )
}

fn is_allowed_saved_file(word: &Word) -> bool {
    word.exact
        && (word.value.ends_with(".md")
            || word.value.ends_with(".txt")
            || word.value.ends_with(".json"))
}

fn is_fleet_worker_path(name: &str, mentions: &dyn Fn(&str) -> bool) -> bool {
    name.strip_suffix("/fleet-worker")
        .is_some_and(|prefix| !prefix.is_empty() && !prefix.split('/').any(mentions))
}

fn is_safe_sed_flags(flag: &str) -> bool {
    flag[1..]
        .chars()
        .all(|ch| matches!(ch, 'n' | 'E' | 'r' | 'i'))
}

fn is_safe_sed_script(script: &str) -> bool {
    is_sed_line_print(script) || is_sed_substitute(script)
}

fn is_sed_line_print(script: &str) -> bool {
    let Some(body) = script.strip_suffix('p') else {
        return false;
    };
    if body.is_empty() {
        return true;
    }
    let parts: Vec<&str> = body.split(',').collect();
    parts.len() <= 2 && parts.iter().all(|part| is_sed_addr(part))
}

fn is_sed_addr(part: &str) -> bool {
    part == "$" || (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn is_sed_substitute(script: &str) -> bool {
    let Some(rest) = script.strip_prefix('s') else {
        return false;
    };
    let Some(delim) = rest.chars().next() else {
        return false;
    };
    if delim.is_ascii_alphanumeric() || delim == '\\' || delim == '\n' {
        return false;
    }
    let after_first = &rest[delim.len_utf8()..];
    let Some(second_idx) = find_unescaped_delim(after_first, delim) else {
        return false;
    };
    let after_second = &after_first[second_idx + delim.len_utf8()..];
    let Some(third_idx) = find_unescaped_delim(after_second, delim) else {
        return false;
    };
    let flags = &after_second[third_idx + delim.len_utf8()..];
    flags
        .chars()
        .all(|ch| matches!(ch, 'g' | 'p' | 'I') || ch.is_ascii_digit())
}

fn find_unescaped_delim(s: &str, delim: char) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == delim {
            return Some(idx);
        }
    }
    None
}

fn is_allowed_git_subcommand(sub: &str) -> bool {
    matches!(
        sub,
        "commit"
            | "add"
            | "status"
            | "log"
            | "diff"
            | "show"
            | "grep"
            | "push"
            | "fetch"
            | "branch"
            | "rev-parse"
            | "ls-files"
            | "ls-tree"
            | "check-ignore"
    )
}

fn is_forbidden_git_option(value: &str) -> bool {
    if value == "-c" || value.starts_with("-c") && !value.starts_with("--") {
        return true;
    }
    if value == "-O" || value.starts_with("-O") && !value.starts_with("--") {
        return true;
    }
    if !value.starts_with("--") {
        return false;
    }
    if value.starts_with("--pa") && !matches!(value, "--patch" | "--patience") {
        return true;
    }
    if value.starts_with("--st") && value != "--stat" && !value.starts_with("--stat=") {
        return true;
    }
    ["--ex", "--op", "--ou", "--rec", "--up"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
}

enum GitShortFlag {
    ExpectMessage,
    InlineMessage,
    ExpectFile,
    InlineFile(bool),
    Other,
}

fn classify_git_short_flag(value: &str, is_commit: bool) -> Option<GitShortFlag> {
    for (idx, ch) in value[1..].char_indices() {
        match ch {
            'c' | 'O' => return None,
            'F' if is_commit => {
                let tail = &value[1 + idx + 1..];
                return if tail.is_empty() {
                    Some(GitShortFlag::ExpectFile)
                } else {
                    Some(GitShortFlag::InlineFile(tail == "-"))
                };
            }
            'm' if is_commit => {
                let tail = &value[1 + idx + 1..];
                return if tail.is_empty() {
                    Some(GitShortFlag::ExpectMessage)
                } else {
                    Some(GitShortFlag::InlineMessage)
                };
            }
            _ => continue,
        }
    }
    Some(GitShortFlag::Other)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GhTextKind {
    Jq,
    Text,
}

fn match_gh_text_flag(sub: &str, value: &str) -> Option<(GhTextKind, bool)> {
    if value == "--jq" || value == "-q" {
        return Some((GhTextKind::Jq, false));
    }
    if value.starts_with("--jq=") {
        return Some((GhTextKind::Jq, true));
    }
    if matches!(sub, "pr" | "issue") {
        if matches!(value, "--body" | "-b" | "--title" | "-t")
            || (sub == "pr" && value == "--subject")
        {
            return Some((GhTextKind::Text, false));
        }
        if value.starts_with("--body=")
            || value.starts_with("--title=")
            || (sub == "pr" && value.starts_with("--subject="))
        {
            return Some((GhTextKind::Text, true));
        }
    }
    if sub == "api" {
        if matches!(value, "-f" | "--raw-field") {
            return Some((GhTextKind::Text, false));
        }
        if value.starts_with("--raw-field=") {
            return Some((GhTextKind::Text, true));
        }
    }
    None
}

fn is_jq_flag_without_arg(flag: &str) -> bool {
    if flag.starts_with("--") {
        return matches!(
            flag,
            "--compact-output"
                | "--raw-output"
                | "--raw-output0"
                | "--null-input"
                | "--slurp"
                | "--sort-keys"
                | "--exit-status"
                | "--monochrome-output"
                | "--color-output"
                | "--ascii-output"
                | "--raw-input"
                | "--join-output"
                | "--stream"
                | "--unbuffered"
                | "--tab"
                | "--version"
                | "--help"
                | "--seq"
                | "--yaml-input"
                | "--yaml-output"
        );
    }
    flag.len() > 1
        && flag[1..].chars().all(|ch| {
            matches!(
                ch,
                'c' | 'r' | 'n' | 's' | 'S' | 'e' | 'M' | 'C' | 'a' | 'R' | 'j' | 'b' | 'V' | 'h'
            )
        })
}

fn is_jq_short_f_cluster(value: &str) -> bool {
    value.starts_with('-')
        && !value.starts_with("--")
        && value.len() > 1
        && value[1..].contains('f')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mentions_env(s: &str) -> bool {
        let re =
            regex::Regex::new(r#"(?:^|[\s/'"=<>(:@{,`])\.env[\w.*?\[\]-]*(?:$|[\s'";|&)<>},:`])"#)
                .unwrap();
        re.is_match(s)
    }

    #[test]
    fn single_command_reads_one_plain_workmux_command() {
        let words = |command: &str| one_workmux_command(command).map(|words| words.join("|"));
        [
            ("workmux add x", "workmux|add|x"),
            ("  workmux  add x  ", "workmux|add|x"),
            (
                r#"workmux add x -p "text; rm -rf y""#,
                "workmux|add|x|-p|text; rm -rf y",
            ),
            (
                "workmux add x -p 'costs $5 `now` $(id)'",
                "workmux|add|x|-p|costs $5 `now` $(id)",
            ),
            (
                "workmux add x -p 'one\ntwo & three'",
                "workmux|add|x|-p|one\ntwo & three",
            ),
            (r"workmux add x -p a\;b", "workmux|add|x|-p|a;b"),
        ]
        .iter()
        .for_each(|(command, expected)| {
            assert_eq!(words(command).as_deref(), Some(*expected), "{command}");
        });
    }

    #[test]
    fn single_command_refuses_anything_more() {
        [
            "",
            "workmux add x && id",
            "workmux add x || id",
            "workmux add x; id",
            "workmux add x;",
            "; workmux add x",
            "workmux add x\nid",
            "\nworkmux add x",
            "workmux add x\n",
            "workmux add x | tee log",
            "workmux add x &",
            "workmux add x & id",
            "cd repo && workmux add x",
            "sh -c 'workmux add x'",
            "env workmux add x",
            "A=1 workmux add x",
            "/tmp/workmux add x",
            "./workmux add x",
            "sudo workmux add x",
            "'workmux' add x",
            "workmux\\\n add x",
            "workmux add x \\\n; id",
            "workmux add $(id)",
            "workmux add x -p \"$(id)\"",
            "workmux add `id`",
            "workmux add x -p \"`id`\"",
            "workmux add $BRANCH",
            "workmux add x -p \"$HOME\"",
            "workmux add x -p $'a'",
            "workmux add *",
            "workmux add x{a,b}",
            "workmux add x?",
            "workmux add ~/x",
            "workmux add =ls",
            "workmux add x # note",
            "workmux add x -P <(id)",
            "workmux add x > file",
            "workmux add x 2>&1",
            "workmux add x < file",
            "workmux add x <<EOF\nbody\nEOF",
            "workmux add x <<< text",
            "(workmux add x)",
            "{ workmux add x; }",
            "! workmux add x",
            "workmux add x -p 'open",
            "workmux add x\r",
            "workmux add x\0",
            "workmux add x -p 'a\u{1b}b'",
        ]
        .iter()
        .for_each(|command| assert_eq!(one_workmux_command(command), None, "{command:?}"));
    }

    #[test]
    fn parser_rejects_unsupported_shell_constructs() {
        for command in [
            "echo `cat .env`",
            "echo $((1+2))",
            "echo $'hello'",
            r#"echo $"hello""#,
            "echo ${x%.example}",
            "echo ${#x}",
            "echo $_",
            "echo ${_}",
            "(cat .env)",
            "cat <(cat .env)",
            "cat >(cat .env)",
            "echo hi &",
            "echo hi |& cat",
            "echo hi # comment",
            "cat <<-EOF\nhello\nEOF",
            "echo \"line\\\ncont\"",
            "echo 'unterminated",
            "echo \"unterminated",
            "echo $(unterminated",
            "echo ${unterminated",
            "cat <<EOF\nno terminator",
            "cat <> file",
        ] {
            assert!(parse_script(command).is_none(), "should reject: {command}");
        }
    }

    #[test]
    fn exposed_words_rejects_refused_command_names() {
        for command in [
            "eval 'echo ok'; cat .env.example",
            "source ./x.sh; cat .env.example",
            ". ./x.sh; cat .env.example",
            "time cat .env.example",
            "alias cat=echo; cat .env.example",
            "setopt glob; cat .env.example",
            "shopt -s extglob; cat .env.example",
            "set -e; cat .env.example",
            "exec cat .env.example",
            "command cat .env.example",
            "builtin echo .env",
            "trap 'echo x' EXIT; cat .env.example",
            "{ echo ok; }; cat .env.example",
            "if true; then echo ok; fi; cat .env.example",
            "function foo { echo ok; }; cat .env.example",
        ] {
            assert!(
                exposed_words(command, &mentions_env).is_none(),
                "should reject: {command}"
            );
        }
    }

    #[test]
    fn parser_handles_heredocs_inside_command_substitution() {
        let cmd = "git commit -m \"$(cat <<'EOF'\nfix: don't read .env (parser fix)\nEOF\n)\"";
        let script = parse_script(cmd).unwrap();
        assert_eq!(script.len(), 1);
        let msg = &script[0].commands[0].words[3];
        assert_eq!(msg.substitutions.len(), 1);
        let inner_cmd = &msg.substitutions[0][0].commands[0];
        assert_eq!(inner_cmd.heredocs.len(), 1);
        assert!(
            inner_cmd.heredocs[0]
                .value
                .contains("don't read .env (parser fix)")
        );
    }

    #[test]
    fn is_env_template_accepts_only_exact_example_and_sample() {
        for ok in [
            ".env.example",
            ".env.sample",
            "app/.env.example",
            "/repo/sub/.env.sample",
            "HEAD:.env.example",
            "HEAD:.env.sample",
        ] {
            assert!(is_env_template(ok, &mentions_env), "should accept: {ok}");
        }
        for bad in [
            ".env",
            ".env.local",
            ".envrc",
            ".env.example.local",
            ".env.example*",
            ".env.example/../.env",
            ".env/.env.example",
            "HEAD:.env:.env.example",
            "{.env,x}/.env.example",
        ] {
            assert!(!is_env_template(bad, &mentions_env), "should reject: {bad}");
        }
    }

    #[test]
    fn exposed_words_handles_saved_text_and_jq_exemption() {
        let jq_then_docker = "jq -r '.env' a.json; docker ps";
        let exposed = exposed_words(jq_then_docker, &mentions_env).unwrap();
        assert!(!exposed.iter().any(|w| mentions_env(w)));

        let saved_then_sh = "echo 'cat .env' > x.md; sh x.md";
        assert!(exposed_words(saved_then_sh, &mentions_env).is_none());

        let saved_to_sh = "echo 'cat .env' > x.sh";
        let exposed = exposed_words(saved_to_sh, &mentions_env).unwrap();
        assert!(exposed.iter().any(|w| mentions_env(w)));

        let redirect_sub = "echo 'hi' > $(echo out.md)";
        assert!(exposed_words(redirect_sub, &mentions_env).is_none());

        let dev_null = "echo '.env' > /dev/null; docker ps";
        let exposed = exposed_words(dev_null, &mentions_env).unwrap();
        assert!(!exposed.iter().any(|w| mentions_env(w)));
    }
}
