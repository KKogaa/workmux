use std::ops::Range;

use crossterm::event::KeyCode;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextField {
    text: String,
    cursor: usize,
}

fn cell_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

impl TextField {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            cursor: text.len(),
            text,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    pub fn edit(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char(ch) => self.insert(ch.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => return self.delete(self.previous()..self.cursor),
            KeyCode::Delete => return self.delete(self.cursor..self.next()),
            _ => {
                self.move_cursor(code);
                return false;
            }
        }
        true
    }

    fn move_cursor(&mut self, code: KeyCode) {
        self.cursor = match code {
            KeyCode::Left => self.previous(),
            KeyCode::Right => self.next(),
            KeyCode::Home => self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1),
            KeyCode::End => self.text[self.cursor..]
                .find('\n')
                .map_or(self.text.len(), |at| self.cursor + at),
            _ => self.cursor,
        };
    }

    fn previous(&self) -> usize {
        let before = self.text[..self.cursor].chars().next_back();
        self.cursor - before.map_or(0, char::len_utf8)
    }

    fn next(&self) -> usize {
        let after = self.text[self.cursor..].chars().next();
        self.cursor + after.map_or(0, char::len_utf8)
    }

    fn delete(&mut self, range: Range<usize>) -> bool {
        self.cursor = range.start;
        self.text.drain(range).next().is_some()
    }

    pub fn wrapped(&self, width: usize) -> Vec<Range<usize>> {
        let mut rows = Vec::new();
        let (mut start, mut used) = (0, 0);
        let (mut word, mut word_used) = (0, 0);
        for (at, ch) in self.text.char_indices() {
            if ch == '\n' {
                rows.push(start..at);
                (start, used) = (at + 1, 0);
                (word, word_used) = (at + 1, 0);
                continue;
            }
            if ch != ' ' && used > 0 && used + cell_width(ch) > width {
                if word == start {
                    (word, word_used) = (at, 0);
                }
                rows.push(start..word);
                (start, used) = (word, word_used);
            }
            used += cell_width(ch);
            word_used += cell_width(ch);
            if ch == ' ' {
                (word, word_used) = (at + 1, 0);
            }
        }
        rows.push(start..self.text.len());
        rows
    }

    pub fn cursor_row(&self, rows: &[Range<usize>]) -> usize {
        rows.partition_point(|row| row.start <= self.cursor)
            .saturating_sub(1)
    }

    pub fn move_row(&mut self, width: usize, down: bool) {
        let rows = self.wrapped(width);
        let current = self.cursor_row(&rows);
        let next = if down {
            Some(current + 1)
        } else {
            current.checked_sub(1)
        };
        let Some(row) = next.and_then(|next| rows.get(next)) else {
            return;
        };
        let column = self.text[rows[current].start..self.cursor].width();
        let runs_on = rows
            .iter()
            .any(|other| other.start == row.end && other != row);
        let last = match self.text[row.clone()].chars().next_back() {
            Some(ch) if runs_on => row.end - ch.len_utf8(),
            _ => row.end,
        };
        let mut used = 0;
        let reached = self.text[row.start..last].char_indices().find(|(_, ch)| {
            used += cell_width(*ch);
            used > column
        });
        self.cursor = reached.map_or(last, |(at, _)| row.start + at);
    }

    pub fn first_visible(&self, width: usize) -> usize {
        let mut used = 0;
        self.text[..self.cursor]
            .char_indices()
            .rev()
            .take_while(|(_, ch)| {
                used += cell_width(*ch);
                used < width
            })
            .last()
            .map_or(self.cursor, |(at, _)| at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(field: &TextField, width: usize) -> Vec<&str> {
        let rows = field.wrapped(width).into_iter();
        rows.map(|row| &field.text()[row]).collect()
    }

    #[test]
    fn editing_keeps_the_cursor_between_characters() {
        let mut field = TextField::new("añ⚡b");
        for code in [
            KeyCode::Left,
            KeyCode::Backspace,
            KeyCode::Left,
            KeyCode::Delete,
        ] {
            field.edit(code);
        }
        assert_eq!((field.text(), field.cursor()), ("ab", 1));

        field.insert("é日");
        assert_eq!((field.text(), field.cursor()), ("aé日b", 6));
        assert!(!field.edit(KeyCode::Right));
        assert!(!field.edit(KeyCode::Delete));
        assert!(!field.edit(KeyCode::Home));
        assert!(!field.edit(KeyCode::Backspace));
        assert_eq!(field.text(), "aé日b");
    }

    #[test]
    fn home_and_end_stay_on_the_line() {
        let mut field = TextField::new("one\ntwo\nsix");
        field.edit(KeyCode::Home);
        field.edit(KeyCode::Left);
        field.edit(KeyCode::Home);
        assert_eq!(field.cursor(), 4);
        field.edit(KeyCode::End);
        assert_eq!(field.cursor(), 7);
    }

    #[test]
    fn text_wraps_at_words_and_keeps_line_breaks() {
        let field = TextField::new("keep the build green\n\nabcdefghijkl 日本語");
        assert_eq!(
            rows(&field, 10),
            [
                "keep the ",
                "build ",
                "green",
                "",
                "abcdefghij",
                "kl 日本語"
            ]
        );
        assert_eq!(rows(&TextField::new("a\n"), 10), ["a", ""]);
        assert_eq!(rows(&TextField::default(), 10), [""]);
    }

    #[test]
    fn up_and_down_move_over_the_rows_as_drawn() {
        let mut field = TextField::new("keep the build green\nend");
        field.move_row(10, false);
        assert_eq!(field.cursor(), 18);
        field.move_row(10, false);
        field.move_row(10, false);
        assert_eq!(field.cursor(), 3);
        field.move_row(10, false);
        assert_eq!(field.cursor(), 3);

        field.edit(KeyCode::End);
        field.move_row(10, true);
        assert_eq!(field.cursor(), 24);
        field.move_row(10, true);
        assert_eq!(field.cursor(), 24);
    }

    #[test]
    fn a_long_line_is_shown_up_to_the_cursor() {
        let mut field = TextField::new("abcdefghij");
        assert_eq!(field.first_visible(5), 6);
        field.edit(KeyCode::Home);
        assert_eq!(field.first_visible(5), 0);
    }
}
