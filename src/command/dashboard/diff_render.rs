use std::ops::Range;

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use similar::{Algorithm, DiffTag, capture_diff_slices};
use unicode_width::UnicodeWidthStr;

use super::diff::FileEntry;
use crate::ui::theme::DiffColors;

const SIDE_BY_SIDE_MIN_WIDTH: usize = 98;
const TAB_WIDTH: usize = 4;
const MIN_GUTTER: usize = 3;
const MIN_TEXT_WIDTH: usize = 2;
const WORD_DIFF_MAX_BYTES: usize = 2000;
const WORD_DIFF_MIN_SHARED_PERCENT: usize = 30;
const TAB_MARK: char = '\u{e000}';
const DIVIDER: &str = "\u{2502}";
const FILLER: &str = "\u{2571}";
const RULE: &str = "\u{2504}";
const NO_NEWLINE: &str = " \u{21b5} no newline";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiffLayout {
    SideBySide,
    Unified,
}

impl DiffLayout {
    pub fn for_width(width: usize) -> Self {
        if width < SIDE_BY_SIDE_MIN_WIDTH {
            Self::Unified
        } else {
            Self::SideBySide
        }
    }

    pub fn flipped(self) -> Self {
        match self {
            Self::SideBySide => Self::Unified,
            Self::Unified => Self::SideBySide,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DiffSource<'a> {
    Full(&'a str),
    Hunk { file_header: &'a str, body: &'a str },
}

#[derive(Debug, Clone, PartialEq)]
struct CanvasKey {
    hunk: Option<(String, String)>,
    width: usize,
    layout: DiffLayout,
    colors: DiffColors,
}

impl CanvasKey {
    fn draws(&self, source: DiffSource<'_>) -> bool {
        match (&self.hunk, source) {
            (None, DiffSource::Full(_)) => true,
            (Some((header, old_body)), DiffSource::Hunk { file_header, body }) => {
                header == file_header && old_body == body
            }
            _ => false,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct DiffCanvas {
    key: Option<CanvasKey>,
    pub lines: Vec<Line<'static>>,
    anchors: Vec<usize>,
    files: Vec<FileRows>,
}

impl DiffCanvas {
    pub fn toggle_label(&self) -> &'static str {
        match self.layout() {
            DiffLayout::SideBySide => "Unified",
            DiffLayout::Unified => "Split",
        }
    }

    pub fn layout(&self) -> DiffLayout {
        self.key
            .as_ref()
            .map_or(DiffLayout::SideBySide, |key| key.layout)
    }

    pub fn update(
        &mut self,
        source: DiffSource<'_>,
        width: usize,
        layout: Option<DiffLayout>,
        colors: DiffColors,
        scroll: &mut usize,
    ) -> bool {
        let layout = layout.unwrap_or_else(|| DiffLayout::for_width(width));
        let same_source = self.key.as_ref().is_some_and(|key| key.draws(source));
        let current = self
            .key
            .as_ref()
            .is_some_and(|key| key.width == width && key.layout == layout && key.colors == colors);
        if same_source && current {
            return false;
        }

        let top = same_source
            .then(|| self.anchors.get(*scroll).copied())
            .flatten();
        let (text, hunk) = match source {
            DiffSource::Full(text) => (text.to_string(), None),
            DiffSource::Hunk { file_header, body } => (
                format!("{file_header}\n{body}"),
                Some((file_header.to_string(), body.to_string())),
            ),
        };
        let rendered = Renderer::new(&text, width, layout, colors).render(&text);
        self.lines = rendered.lines;
        self.anchors = rendered.anchors;
        self.files = rendered.files;
        self.key = Some(CanvasKey {
            hunk,
            width,
            layout,
            colors,
        });

        if let Some(top) = top {
            *scroll = self.row_of(top);
        }
        *scroll = (*scroll).min(self.lines.len().saturating_sub(1));
        true
    }

    fn row_of(&self, anchor: usize) -> usize {
        let row = self.anchors.partition_point(|&a| a < anchor);
        if self.anchors.get(row) == Some(&anchor) {
            row
        } else {
            row.saturating_sub(1)
        }
    }

    pub fn place_files(&self, entries: &mut [FileEntry]) {
        for entry in entries.iter_mut() {
            let renamed = renamed_path(&entry.filename);
            let found = self
                .files
                .iter()
                .find(|file| file.is_called(&entry.filename, renamed.as_deref()));
            if let Some(file) = found {
                entry.start_line = file.row;
            }
        }
        entries.sort_by_key(|entry| entry.start_line);
    }
}

fn renamed_path(name: &str) -> Option<String> {
    let (before, after) = name.split_once(" => ")?;
    let Some((prefix, _)) = before.split_once('{') else {
        return Some(after.to_string());
    };
    let (new, suffix) = after.split_once('}')?;
    Some(format!("{prefix}{new}{suffix}").replace("//", "/"))
}

#[derive(Debug, PartialEq)]
struct FileRows {
    names: Vec<String>,
    row: usize,
}

impl FileRows {
    fn is_called(&self, filename: &str, renamed: Option<&str>) -> bool {
        self.names
            .iter()
            .any(|name| name == filename || Some(name.as_str()) == renamed)
    }
}

struct Rendered {
    lines: Vec<Line<'static>>,
    anchors: Vec<usize>,
    files: Vec<FileRows>,
}

struct Section {
    header_row: usize,
    path: String,
    renamed_from: Option<String>,
    notes: Vec<String>,
    added: usize,
    removed: usize,
}

struct Hunk {
    old_no: usize,
    new_no: usize,
    old_left: usize,
    new_left: usize,
}

struct SourceLine {
    number: usize,
    text: String,
    anchor: usize,
    no_newline: bool,
}

#[derive(Clone, Copy)]
struct Tint {
    line: Style,
    word: Style,
    gutter: Style,
}

#[derive(Clone, Copy)]
enum Kind {
    Context,
    Removed,
    Added,
}

struct Renderer {
    width: usize,
    layout: DiffLayout,
    colors: DiffColors,
    gutter: usize,
    lines: Vec<Line<'static>>,
    anchors: Vec<usize>,
    files: Vec<FileRows>,
    section: Option<Section>,
    in_header: bool,
    hunk: Option<Hunk>,
    removed: Vec<SourceLine>,
    added: Vec<SourceLine>,
    last_sign: Option<char>,
    index: usize,
}

impl Renderer {
    fn new(text: &str, width: usize, layout: DiffLayout, colors: DiffColors) -> Self {
        let largest = text
            .lines()
            .filter_map(parse_hunk)
            .map(|(hunk, _)| (hunk.old_no + hunk.old_left).max(hunk.new_no + hunk.new_left))
            .max()
            .unwrap_or(0);
        Self {
            width,
            layout,
            colors,
            gutter: largest.to_string().len().max(MIN_GUTTER),
            lines: Vec::new(),
            anchors: Vec::new(),
            files: Vec::new(),
            section: None,
            in_header: false,
            hunk: None,
            removed: Vec::new(),
            added: Vec::new(),
            last_sign: None,
            index: 0,
        }
    }

    fn render(mut self, text: &str) -> Rendered {
        for (index, line) in text.lines().enumerate() {
            self.index = index;
            if !self.hunk_line(line) {
                self.flush_changes();
                self.meta_line(line);
            }
        }
        self.flush_changes();
        self.close_section();
        Rendered {
            lines: self.lines,
            anchors: self.anchors,
            files: self.files,
        }
    }

    fn hunk_line(&mut self, line: &str) -> bool {
        let Some(hunk) = &mut self.hunk else {
            return false;
        };
        if line.starts_with('\\') {
            self.mark_no_newline();
            return true;
        }
        if hunk.old_left == 0 && hunk.new_left == 0 {
            return false;
        }
        let sign = line.chars().next().unwrap_or(' ');
        let text = line.get(1..).unwrap_or("").to_string();
        let (old_no, new_no, anchor) = (hunk.old_no, hunk.new_no, self.index);
        let source = |number| SourceLine {
            number,
            text: text.clone(),
            anchor,
            no_newline: false,
        };
        match sign {
            '-' => {
                hunk.old_no += 1;
                hunk.old_left = hunk.old_left.saturating_sub(1);
                self.removed.push(source(old_no));
            }
            '+' => {
                hunk.new_no += 1;
                hunk.new_left = hunk.new_left.saturating_sub(1);
                self.added.push(source(new_no));
            }
            ' ' => {
                hunk.old_no += 1;
                hunk.new_no += 1;
                hunk.old_left = hunk.old_left.saturating_sub(1);
                hunk.new_left = hunk.new_left.saturating_sub(1);
                self.flush_changes();
                self.context_line(old_no, new_no, &text);
            }
            _ => return false,
        }
        self.last_sign = Some(sign);
        true
    }

    fn mark_no_newline(&mut self) {
        let buffered = match self.last_sign {
            Some('-') => self.removed.last_mut(),
            Some('+') => self.added.last_mut(),
            _ => None,
        };
        if let Some(line) = buffered {
            line.no_newline = true;
        }
    }

    fn meta_line(&mut self, line: &str) {
        self.hunk = None;
        if line.starts_with("diff --git ") || line.starts_with("diff --cc ") {
            self.open_file(line);
        } else if let Some((hunk, context)) = parse_hunk(line) {
            self.open_hunk(hunk, context);
        } else if !(self.in_header && self.header_line(line)) {
            self.in_header = false;
            self.plain(line);
        }
    }

    fn open_file(&mut self, line: &str) {
        self.close_section();
        if !self.lines.is_empty() {
            self.push(Line::default());
        }
        let path = match line.split_once(" b/") {
            Some((_, path)) => path.to_string(),
            None => strip_path_prefix(line.split_whitespace().last().unwrap_or(line)),
        };
        self.files.push(FileRows {
            names: vec![path.clone()],
            row: self.lines.len(),
        });
        self.section = Some(Section {
            header_row: self.lines.len(),
            path,
            renamed_from: None,
            notes: Vec::new(),
            added: 0,
            removed: 0,
        });
        self.in_header = true;
        self.push(Line::default());
    }

    fn header_line(&mut self, line: &str) -> bool {
        let (Some(section), Some(file)) = (self.section.as_mut(), self.files.last_mut()) else {
            return false;
        };
        let named = line
            .strip_prefix("+++ ")
            .or_else(|| line.strip_prefix("--- "))
            .filter(|path| *path != "/dev/null");
        if let Some(path) = named {
            section.path = strip_path_prefix(path.trim_end_matches('\t'));
            file.names.push(section.path.clone());
        } else if let Some(from) = line.strip_prefix("rename from ") {
            section.renamed_from = Some(from.to_string());
            file.names.push(from.to_string());
        } else if let Some(to) = line
            .strip_prefix("rename to ")
            .or_else(|| line.strip_prefix("copy to "))
        {
            section.path = to.to_string();
            file.names.push(to.to_string());
        } else if let Some(from) = line.strip_prefix("copy from ") {
            section.notes.push(format!("copied from {from}"));
        } else if let Some(mode) = line.strip_prefix("old mode ") {
            section.notes.push(format!("mode {mode}"));
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            section.notes.push(format!("\u{2192} {mode}"));
        } else if line.starts_with("new file ") {
            section.notes.push("new file".to_string());
        } else if line.starts_with("deleted file ") {
            section.notes.push("deleted".to_string());
        } else if line.starts_with("Binary files ") {
            section.notes.push("binary".to_string());
        } else {
            return ["index ", "--- ", "+++ ", "similarity ", "dissimilarity "]
                .iter()
                .any(|prefix| line.starts_with(prefix));
        }
        true
    }

    fn open_hunk(&mut self, hunk: Hunk, context: &str) {
        self.in_header = false;
        let label = format!("{RULE}{RULE} line {} {RULE} {}", hunk.new_no, context);
        let label = sanitize(label.trim_end());
        let gap = if context.is_empty() { "" } else { " " };
        let rest = self.width.saturating_sub(label.width() + gap.len());
        let style = Style::default().fg(self.colors.dimmed);
        self.push(Line::styled(
            format!("{label}{gap}{}", RULE.repeat(rest)),
            style,
        ));
        self.hunk = Some(hunk);
        self.last_sign = None;
    }

    fn close_section(&mut self) {
        let Some(section) = self.section.take() else {
            return;
        };
        let bg = Style::default().bg(self.colors.header_bg);
        let name = match &section.renamed_from {
            Some(from) => format!("{from} \u{2192} {}", section.path),
            None => section.path.clone(),
        };
        let mut spans = vec![
            Span::styled(
                format!(" {} ", sanitize(&name)),
                bg.fg(self.colors.header).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" +{}", section.added), bg.fg(self.colors.success)),
            Span::styled(format!(" -{}", section.removed), bg.fg(self.colors.danger)),
        ];
        if !section.notes.is_empty() {
            spans.push(Span::styled(
                format!("  {}", section.notes.join(" ")),
                bg.fg(self.colors.dimmed),
            ));
        }
        let used: usize = spans.iter().map(Span::width).sum();
        spans.push(Span::styled(
            " ".repeat(self.width.saturating_sub(used)),
            bg,
        ));
        self.lines[section.header_row] = Line::from(spans);
    }

    fn push(&mut self, line: Line<'static>) {
        self.lines.push(line);
        self.anchors.push(self.index);
    }

    fn push_at(&mut self, anchor: usize, rows: Vec<Vec<Span<'static>>>) {
        self.anchors.extend(std::iter::repeat_n(anchor, rows.len()));
        self.lines.extend(rows.into_iter().map(Line::from));
    }

    fn plain(&mut self, line: &str) {
        let style = Style::default().fg(self.colors.text);
        let rows = wrap(glyphs(line, &[]), self.width.max(MIN_TEXT_WIDTH));
        let rows = rows
            .into_iter()
            .map(|row| runs(row, style, style))
            .collect();
        self.push_at(self.index, rows);
    }

    fn tint(&self, kind: Kind) -> Tint {
        let colors = &self.colors;
        let plain = Style::default().fg(colors.text);
        let (line, word, gutter) = match kind {
            Kind::Context => (plain, plain, colors.dimmed),
            Kind::Removed => (
                plain.bg(colors.removed_bg),
                plain.bg(colors.removed_word_bg),
                colors.danger,
            ),
            Kind::Added => (
                plain.bg(colors.added_bg),
                plain.bg(colors.added_word_bg),
                colors.success,
            ),
        };
        Tint {
            line,
            word,
            gutter: line.fg(gutter),
        }
    }

    fn cell(
        &self,
        gutter: String,
        source: &SourceLine,
        strong: &[Range<usize>],
        kind: Kind,
        width: usize,
    ) -> Vec<Vec<Span<'static>>> {
        let tint = self.tint(kind);
        let gutter_width = gutter.width();
        let text_width = width.saturating_sub(gutter_width).max(MIN_TEXT_WIDTH);
        let mut content = glyphs(&source.text, strong);
        if source.no_newline {
            content.extend(glyphs(NO_NEWLINE, &[]));
        }
        wrap(content, text_width)
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                let lead = if i == 0 {
                    gutter.clone()
                } else {
                    " ".repeat(gutter_width)
                };
                let used: usize = row.iter().map(|glyph| glyph.width).sum();
                let mut spans = vec![Span::styled(lead, tint.gutter)];
                spans.extend(runs(row, tint.line, tint.word));
                spans.push(Span::styled(
                    " ".repeat(text_width.saturating_sub(used)),
                    tint.line,
                ));
                spans
            })
            .collect()
    }

    fn side_by_side(
        &mut self,
        old: Option<(&SourceLine, &[Range<usize>], Kind)>,
        new: Option<(&SourceLine, &[Range<usize>], Kind)>,
    ) {
        let left_width = self.width.saturating_sub(1) / 2;
        let right_width = self.width.saturating_sub(1) - left_width;
        let gutter = self.gutter;
        let half = |side: Option<(&SourceLine, &[Range<usize>], Kind)>, width| {
            side.map_or_else(Vec::new, |(line, strong, kind)| {
                let number = format!("{:>gutter$} ", line.number);
                self.cell(number, line, strong, kind, width)
            })
        };
        let left = half(old, left_width);
        let right = half(new, right_width);
        let anchor = old.or(new).map_or(self.index, |(line, _, _)| line.anchor);
        let border = Style::default().fg(self.colors.border);
        let blank = |side: Option<(&SourceLine, &[Range<usize>], Kind)>, width| match side {
            Some((_, _, kind)) => vec![Span::styled(" ".repeat(width), self.tint(kind).line)],
            None => vec![Span::styled(FILLER.repeat(width), border)],
        };
        let rows = (0..left.len().max(right.len()))
            .map(|i| {
                let mut spans = left
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| blank(old, left_width));
                spans.push(Span::styled(DIVIDER, border));
                spans.extend(
                    right
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| blank(new, right_width)),
                );
                spans
            })
            .collect();
        self.push_at(anchor, rows);
    }

    fn unified(
        &mut self,
        numbers: (Option<usize>, Option<usize>),
        line: &SourceLine,
        strong: &[Range<usize>],
        kind: Kind,
    ) {
        let gutter = self.gutter;
        let column = |number: Option<usize>| match number {
            Some(n) => format!("{n:>gutter$}"),
            None => " ".repeat(gutter),
        };
        let sign = match kind {
            Kind::Context => ' ',
            Kind::Removed => '-',
            Kind::Added => '+',
        };
        let lead = format!("{} {} {sign} ", column(numbers.0), column(numbers.1));
        let rows = self.cell(lead, line, strong, kind, self.width);
        self.push_at(line.anchor, rows);
    }

    fn context_line(&mut self, old_no: usize, new_no: usize, text: &str) {
        let line = |number| SourceLine {
            number,
            text: text.to_string(),
            anchor: self.index,
            no_newline: false,
        };
        let (old, new) = (line(old_no), line(new_no));
        match self.layout {
            DiffLayout::SideBySide => self.side_by_side(
                Some((&old, &[], Kind::Context)),
                Some((&new, &[], Kind::Context)),
            ),
            DiffLayout::Unified => {
                self.unified((Some(old_no), Some(new_no)), &new, &[], Kind::Context)
            }
        }
    }

    fn flush_changes(&mut self) {
        let removed = std::mem::take(&mut self.removed);
        let added = std::mem::take(&mut self.added);
        if let Some(section) = &mut self.section {
            section.removed += removed.len();
            section.added += added.len();
        }
        let emphasis: Vec<Emphasis> = removed
            .iter()
            .zip(&added)
            .map(|(old, new)| word_emphasis(&old.text, &new.text))
            .collect();
        match self.layout {
            DiffLayout::SideBySide => self.paired_rows(&removed, &added, &emphasis),
            DiffLayout::Unified => self.stacked_rows(&removed, &added, &emphasis),
        }
    }

    fn paired_rows(&mut self, removed: &[SourceLine], added: &[SourceLine], words: &[Emphasis]) {
        for i in 0..removed.len().max(added.len()) {
            let old = removed.get(i).map(|line| {
                (
                    line,
                    words.get(i).map_or(&[][..], |e| &e.old[..]),
                    Kind::Removed,
                )
            });
            let new = added.get(i).map(|line| {
                (
                    line,
                    words.get(i).map_or(&[][..], |e| &e.new[..]),
                    Kind::Added,
                )
            });
            self.side_by_side(old, new);
        }
    }

    fn stacked_rows(&mut self, removed: &[SourceLine], added: &[SourceLine], words: &[Emphasis]) {
        let old = removed.iter().enumerate().map(|(i, line)| {
            let strong = words.get(i).map_or(&[][..], |e| &e.old[..]);
            ((Some(line.number), None), line, strong, Kind::Removed)
        });
        let new = added.iter().enumerate().map(|(i, line)| {
            let strong = words.get(i).map_or(&[][..], |e| &e.new[..]);
            ((None, Some(line.number)), line, strong, Kind::Added)
        });
        for (numbers, line, strong, kind) in old.chain(new) {
            self.unified(numbers, line, strong, kind);
        }
    }
}

fn strip_path_prefix(token: &str) -> String {
    let token = token.trim_matches('"');
    match token.split_once('/') {
        Some((prefix, path)) if prefix.len() == 1 => path.to_string(),
        _ => token.to_string(),
    }
}

fn parse_hunk(line: &str) -> Option<(Hunk, &str)> {
    let (ranges, context) = line.strip_prefix("@@ ")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(' ')?;
    let range = |text: &str| -> Option<(usize, usize)> {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    let (old_no, old_left) = range(old.strip_prefix('-')?)?;
    let (new_no, new_left) = range(new.strip_prefix('+')?)?;
    let hunk = Hunk {
        old_no,
        new_no,
        old_left,
        new_left,
    };
    Some((hunk, context.trim()))
}

#[derive(Debug, Default, PartialEq)]
struct Emphasis {
    old: Vec<Range<usize>>,
    new: Vec<Range<usize>>,
}

#[derive(Clone, Copy, PartialEq)]
enum CharClass {
    Word,
    Space,
    Symbol,
}

fn tokens(text: &str) -> Vec<&str> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut last = CharClass::Symbol;
    for (at, c) in text.char_indices() {
        let class = if c.is_alphanumeric() || c == '_' {
            CharClass::Word
        } else if c.is_whitespace() {
            CharClass::Space
        } else {
            CharClass::Symbol
        };
        let end = at + c.len_utf8();
        match ranges.last_mut() {
            Some(range) if class == last && class != CharClass::Symbol => range.end = end,
            _ => ranges.push(at..end),
        }
        last = class;
    }
    ranges.into_iter().map(|range| &text[range]).collect()
}

fn word_emphasis(old: &str, new: &str) -> Emphasis {
    if old.len().max(new.len()) > WORD_DIFF_MAX_BYTES {
        return Emphasis::default();
    }
    let (old_tokens, new_tokens) = (tokens(old), tokens(new));
    let mut emphasis = Emphasis::default();
    let mut shared = 0;
    for op in capture_diff_slices(Algorithm::Myers, &old_tokens, &new_tokens) {
        if op.tag() == DiffTag::Equal {
            shared += old_tokens[op.old_range()]
                .iter()
                .map(|token| token.trim().len())
                .sum::<usize>();
        } else {
            extend_range(&mut emphasis.old, byte_range(&old_tokens, op.old_range()));
            extend_range(&mut emphasis.new, byte_range(&new_tokens, op.new_range()));
        }
    }
    let shorter = old.trim().len().min(new.trim().len());
    if shared * 100 < shorter * WORD_DIFF_MIN_SHARED_PERCENT {
        return Emphasis::default();
    }
    emphasis
}

fn byte_range(tokens: &[&str], range: Range<usize>) -> Range<usize> {
    let length = |part: &[&str]| part.iter().map(|token| token.len()).sum::<usize>();
    let start = length(&tokens[..range.start]);
    start..start + length(&tokens[range])
}

fn extend_range(ranges: &mut Vec<Range<usize>>, next: Range<usize>) {
    if next.is_empty() {
        return;
    }
    match ranges.last_mut() {
        Some(last) if last.end == next.start => last.end = next.end,
        _ => ranges.push(next),
    }
}

struct Glyph {
    symbol: String,
    width: usize,
    strong: bool,
}

fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{b7}' } else { c })
        .collect()
}

fn glyphs(text: &str, strong: &[Range<usize>]) -> Vec<Glyph> {
    let mut cuts = vec![(0, false)];
    cuts.extend(
        strong
            .iter()
            .flat_map(|range| [(range.start, true), (range.end, false)]),
    );
    let ends = cuts.iter().skip(1).map(|cut| cut.0).chain([text.len()]);
    let mut out = Vec::new();
    let mut column = 0;
    for (&(start, strong), end) in cuts.iter().zip(ends) {
        push_glyphs(&mut out, &mut column, &text[start..end], strong);
    }
    out
}

fn push_glyphs(out: &mut Vec<Glyph>, column: &mut usize, part: &str, strong: bool) {
    let marked = part.replace('\t', &TAB_MARK.to_string());
    let span = Span::raw(sanitize(&marked));
    for grapheme in span.styled_graphemes(Style::default()) {
        let tab = grapheme.symbol.starts_with(TAB_MARK);
        let spaces = TAB_WIDTH - *column % TAB_WIDTH;
        let symbol = if tab {
            " ".repeat(spaces)
        } else {
            grapheme.symbol.to_string()
        };
        let width = symbol.width();
        *column += width;
        out.push(Glyph {
            symbol,
            width,
            strong,
        });
    }
}

fn wrap(glyphs: Vec<Glyph>, width: usize) -> Vec<Vec<Glyph>> {
    let mut rows = Vec::new();
    let mut row: Vec<Glyph> = Vec::new();
    let mut used = 0;
    for glyph in glyphs {
        if used + glyph.width > width && !row.is_empty() {
            rows.push(std::mem::take(&mut row));
            used = 0;
        }
        used += glyph.width;
        row.push(glyph);
    }
    rows.push(row);
    rows
}

fn runs(row: Vec<Glyph>, line: Style, word: Style) -> Vec<Span<'static>> {
    let mut parts: Vec<(String, bool)> = Vec::new();
    for glyph in row {
        match parts.last_mut() {
            Some((text, strong)) if *strong == glyph.strong => text.push_str(&glyph.symbol),
            _ => parts.push((glyph.symbol, glyph.strong)),
        }
    }
    parts
        .into_iter()
        .map(|(text, strong)| Span::styled(text, if strong { word } else { line }))
        .collect()
}

#[cfg(test)]
#[path = "diff_render_tests.rs"]
mod tests;
