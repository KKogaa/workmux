use unicode_width::UnicodeWidthStr;

use super::*;
use crate::config::{ThemeMode, ThemeScheme};
use crate::ui::theme::ThemePalette;

const WIDE: usize = 120;
const NARROW: usize = 60;

const DIFF: &str = "diff --git a/src/foo.rs b/src/foo.rs
index 1111111..2222222 100644
--- a/src/foo.rs
+++ b/src/foo.rs
@@ -1,4 +1,5 @@ fn load() {
 fn load() {
-\tlet n = read(path);
+\tlet n = read_all(path);
+\tlog(n);
 }
 // end
";

fn colors() -> DiffColors {
    ThemePalette::for_scheme(ThemeScheme::Default, ThemeMode::Dark).diff_colors()
}

fn draw(source: DiffSource<'_>, width: usize, layout: Option<DiffLayout>) -> DiffCanvas {
    let mut canvas = DiffCanvas::default();
    canvas.update(source, width, layout, colors(), &mut 0);
    canvas
}

fn text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn rows(canvas: &DiffCanvas) -> Vec<String> {
    canvas.lines.iter().map(text).collect()
}

fn row_with<'a>(rows: &'a [String], needle: &str) -> &'a str {
    rows.iter()
        .find(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle:?} in {rows:#?}"))
}

fn painted(canvas: &DiffCanvas, bg: ratatui::style::Color) -> String {
    canvas
        .lines
        .iter()
        .flat_map(|line| &line.spans)
        .filter(|span| span.style.bg == Some(bg))
        .map(|span| span.content.as_ref())
        .collect()
}

fn divider_columns(rows: &[String]) -> Vec<usize> {
    rows.iter()
        .filter_map(|row| row.split_once(DIVIDER))
        .map(|(left, _)| left.width())
        .collect()
}

#[test]
fn side_by_side_pairs_removed_with_added() {
    let rows = rows(&draw(DiffSource::Full(DIFF), WIDE, None));

    let (left, right) = row_with(&rows, "read(path)").split_once(DIVIDER).unwrap();
    assert!(left.starts_with("  2 "));
    assert!(right.starts_with("  2 "));
    assert!(right.contains("read_all(path)"));

    let (left, right) = row_with(&rows, "log(n)").split_once(DIVIDER).unwrap();
    assert!(left.chars().all(|c| FILLER.starts_with(c)));
    assert!(right.starts_with("  3 "));
}

#[test]
fn raw_headers_are_replaced_by_one_file_header() {
    let rows = rows(&draw(DiffSource::Full(DIFF), WIDE, None));

    assert!(rows[0].starts_with(" src/foo.rs  +2 -1"));
    assert!(rows[1].contains("line 1"));
    assert!(rows[1].contains("fn load()"));
    for noise in ["diff --git", "index ", "@@", "+++"] {
        assert!(rows.iter().all(|row| !row.contains(noise)), "{noise}");
    }
}

#[test]
fn only_changed_words_are_highlighted() {
    let canvas = draw(DiffSource::Full(DIFF), WIDE, None);

    assert_eq!(painted(&canvas, colors().removed_word_bg), "read");
    assert_eq!(painted(&canvas, colors().added_word_bg), "read_all");
}

#[test]
fn unrelated_lines_get_no_word_highlight() {
    assert_eq!(
        word_emphasis("return Ok(());", "let total = items.len();"),
        Emphasis::default()
    );
}

#[test]
fn layout_follows_width_unless_chosen() {
    assert_eq!(
        DiffLayout::for_width(SIDE_BY_SIDE_MIN_WIDTH),
        DiffLayout::SideBySide
    );
    assert_eq!(
        DiffLayout::for_width(SIDE_BY_SIDE_MIN_WIDTH - 1),
        DiffLayout::Unified
    );

    let narrow = draw(DiffSource::Full(DIFF), NARROW, None);
    assert_eq!(narrow.layout(), DiffLayout::Unified);
    let unified = rows(&narrow);
    assert!(divider_columns(&unified).is_empty());
    assert!(row_with(&unified, "read(path)").starts_with("  2     - "));
    assert!(row_with(&unified, "read_all(path)").starts_with("      2 + "));

    let forced = draw(DiffSource::Full(DIFF), NARROW, Some(DiffLayout::SideBySide));
    assert!(!divider_columns(&rows(&forced)).is_empty());
}

#[test]
fn tabs_wide_chars_and_long_lines_keep_columns() {
    let long = "保存 é\t".repeat(30);
    let diff = format!(
        "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n-\tshort\n+{long}\n \t保存\n"
    );

    for layout in [DiffLayout::SideBySide, DiffLayout::Unified] {
        let rows = rows(&draw(DiffSource::Full(&diff), NARROW, Some(layout)));

        assert!(rows.len() > 4, "the long line wraps");
        for row in &rows[2..] {
            assert_eq!(row.width(), NARROW, "{row:?}");
        }
        assert!(rows.iter().all(|row| !row.contains('\t')));
        let columns = divider_columns(&rows);
        assert!(columns.windows(2).all(|pair| pair[0] == pair[1]));
    }
}

#[test]
fn missing_final_newline_is_marked() {
    let diff = "@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a\n";
    let rows = rows(&draw(DiffSource::Full(diff), WIDE, None));

    let (left, right) = row_with(&rows, "no newline").split_once(DIVIDER).unwrap();
    assert!(left.contains("no newline"));
    assert!(!right.contains("no newline"));
}

#[test]
fn rows_are_rebuilt_only_on_change_and_keep_the_top_line() {
    let source = DiffSource::Full(DIFF);
    let mut canvas = draw(source, WIDE, None);
    let mut scroll = canvas
        .lines
        .iter()
        .position(|line| text(line).contains("// end"))
        .unwrap();

    assert!(!canvas.update(source, WIDE, None, colors(), &mut scroll));
    assert!(canvas.update(source, NARROW, None, colors(), &mut scroll));
    assert!(text(&canvas.lines[scroll]).contains("// end"));
}

#[test]
fn hunk_source_draws_one_hunk() {
    let source = DiffSource::Hunk {
        file_header: "diff --git a/x b/x\n--- a/x\n+++ b/x",
        body: "@@ -7 +7 @@\n-old value\n+new value",
    };
    let rows = rows(&draw(source, WIDE, None));

    assert!(rows[0].starts_with(" x  +1 -1"));
    assert!(row_with(&rows, "old value").starts_with("  7 "));
}

#[test]
fn files_are_placed_in_diff_order() {
    let diff = "diff --git a/dir/old.rs b/dir/new.rs
similarity index 100%
rename from dir/old.rs
rename to dir/new.rs
diff --git a/notes.txt b/notes.txt
new file mode 100644
--- /dev/null
+++ b/notes.txt
@@ -0,0 +1 @@
+hello
";
    let canvas = draw(DiffSource::Full(diff), WIDE, None);
    let entry = |filename: &str| FileEntry {
        filename: filename.to_string(),
        lines_added: 0,
        lines_removed: 0,
        start_line: 0,
        is_new: false,
    };
    let mut entries = [entry("notes.txt"), entry("dir/{old.rs => new.rs}")];

    canvas.place_files(&mut entries);

    assert_eq!(entries[0].filename, "dir/{old.rs => new.rs}");
    assert_eq!(entries[1].filename, "notes.txt");
    for entry in &entries {
        let row = text(&canvas.lines[entry.start_line]);
        assert!(
            row.contains(entry.filename.split('{').next().unwrap()),
            "{row}"
        );
    }
}

#[test]
fn pure_renames_keep_names_with_spaces() {
    let diff = "diff --git a/old name.rs b/new name.rs\nsimilarity index 100%\n\
                rename from old name.rs\nrename to new name.rs\n\
                diff --git a/some image.png b/some image.png\n\
                Binary files a/some image.png and b/some image.png differ\n";

    let rows = rows(&draw(DiffSource::Full(diff), WIDE, None));

    assert!(row_with(&rows, "new name.rs").contains("old name.rs"));
    assert!(row_with(&rows, "binary").starts_with(" some image.png"));
}
