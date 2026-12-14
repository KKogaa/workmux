//! Native quota gauges for the Usage tab.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::super::app::quota::{PoolStatus, QuotaGauge, QuotaPool, QuotaSummary, summarize};
use super::super::app::usage::{format_elapsed_since, local_time};
use super::theme::ThemePalette;

/// Narrower panels drop the outlook column and the reset time.
const WIDE_WIDTH: usize = 94;
const LABEL_WIDTH: usize = 8;
const PERCENT_WIDTH: usize = 4;
const OUTLOOK_WIDTH: usize = 19;
/// Columns a wide gauge row needs besides its bar.
const WIDE_ROW_REST: usize = 78;
/// Columns a narrow gauge row needs besides its bar.
const NARROW_ROW_REST: usize = 29;
const WIDE_BAR: (usize, usize) = (16, 30);
const NARROW_BAR: (usize, usize) = (4, 16);
const SEPARATOR: &str = " \u{b7} ";
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

struct View<'a> {
    now: i64,
    width: usize,
    block_at: f64,
    palette: &'a ThemePalette,
}

/// A summary and one block per pool, fitted to `width` columns. `now` is in Unix epoch
/// seconds and `block_at` is the used percentage at which a pool counts as blocked.
pub fn quota_lines(
    pools: &[QuotaPool],
    now: i64,
    width: u16,
    block_at: u8,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let view = View {
        now,
        width: width as usize,
        block_at: f64::from(block_at),
        palette,
    };
    if pools.is_empty() {
        return vec![Line::styled(
            "No quota data",
            Style::default().fg(palette.dimmed),
        )];
    }
    let mut lines = view.summary_lines(&summarize(pools, now, view.block_at));
    lines.extend(pools.iter().flat_map(|pool| {
        let mut block = vec![Line::default()];
        block.extend(view.pool_lines(pool));
        block
    }));
    lines
}

impl View<'_> {
    fn wide(&self) -> bool {
        self.width >= WIDE_WIDTH
    }

    fn summary_lines(&self, summary: &QuotaSummary) -> Vec<Line<'static>> {
        let QuotaSummary { total, free, .. } = summary;
        let pools = if self.wide() { " pools" } else { "" };
        let mut head = format!("{} of {total}{pools} free", free.len());
        if !free.is_empty() {
            head = format!("{head}: {}", free.join(", "));
        }
        let color = if free.is_empty() {
            self.palette.danger
        } else {
            self.palette.success
        };
        let mut lines = self.paragraph(&head, "", color);
        let (detail, color) = self.blocked_summary(summary);
        lines.extend(self.paragraph(&detail, "", color));
        lines
    }

    fn blocked_summary(&self, summary: &QuotaSummary) -> (String, Color) {
        let unreadable = match summary.unreadable {
            0 => String::new(),
            count => format!("{SEPARATOR}{count} stale or unknown"),
        };
        if summary.blocked.is_empty() {
            let reset = summary.next_reset.map_or_else(String::new, |at| {
                format!(
                    "{SEPARATOR}next reset in {}",
                    format_countdown(at - self.now)
                )
            });
            return (
                format!("none blocked{reset}{unreadable}"),
                self.palette.dimmed,
            );
        }
        let mut text = format!(
            "{} blocked at \u{2265}{:.0}%",
            summary.blocked.len(),
            self.block_at
        );
        if self.wide() {
            text = format!("{text}: {}", summary.blocked.join(", "));
        }
        if let Some((at, name)) = &summary.next_unblock {
            let countdown = format_countdown(at - self.now);
            text = format!("{text}{SEPARATOR}next unblock in {countdown}");
            if self.wide() {
                text = format!("{text} ({name})");
            }
        }
        (format!("{text}{unreadable}"), self.palette.danger)
    }

    fn paragraph(&self, text: &str, indent: &str, color: Color) -> Vec<Line<'static>> {
        let options = textwrap::Options::new(self.width)
            .initial_indent(indent)
            .subsequent_indent(indent);
        textwrap::wrap(text, options)
            .into_iter()
            .map(|part| Line::styled(part.into_owned(), Style::default().fg(color)))
            .collect()
    }

    fn pool_lines(&self, pool: &QuotaPool) -> Vec<Line<'static>> {
        let mut lines = self.title_lines(pool);
        if let Some(error) = &pool.error {
            lines.extend(self.paragraph(error, "  ", self.palette.danger));
        }
        lines.extend(
            pool.windows
                .iter()
                .filter_map(|gauge| Some((gauge, gauge.known_used()?)))
                .flat_map(|(gauge, used)| self.gauge_lines(pool, gauge, used)),
        );
        lines
    }

    /// Name and plan on the left; windows without a gauge and the status on the right.
    fn title_lines(&self, pool: &QuotaPool) -> Vec<Line<'static>> {
        let dimmed = Style::default().fg(self.palette.dimmed);
        let bold = Style::default()
            .fg(if pool.stale {
                self.palette.dimmed
            } else {
                self.palette.header
            })
            .add_modifier(Modifier::BOLD);

        let harness = Span::styled(format!(" {}", pool.harness), bold);
        let mut names = Vec::new();
        names.extend(
            pool.group_label()
                .map(|g| Span::styled(g.to_string(), bold)),
        );
        names.extend(pool.plan.clone().map(|plan| Span::styled(plan, dimmed)));

        let mut notes: Vec<Span<'static>> = pool
            .windows
            .iter()
            .filter(|gauge| gauge.known_used().is_none())
            .map(|gauge| {
                let why = if gauge.disabled {
                    "disabled"
                } else {
                    "unknown"
                };
                Span::styled(format!("{} {why}", gauge.label), dimmed)
            })
            .collect();
        notes.push(self.status_badge(pool));

        let left: usize = std::iter::once(&harness)
            .chain(&names)
            .map(|span| span.content.width() + SEPARATOR.width())
            .sum::<usize>()
            - SEPARATOR.width();
        let right: usize = notes.iter().map(|s| s.content.width() + 2).sum::<usize>() - 2;
        let edge = self.width.min(WIDE_WIDTH);
        if left + 2 + right > edge {
            names.extend(notes);
            return self.wrap(harness, names);
        }

        let mut spans = vec![harness];
        spans.extend(names.into_iter().enumerate().flat_map(|(index, name)| {
            // The plan is set apart by spacing, the pool by a separator.
            let gap = match (index, pool.group_label()) {
                (0, Some(_)) => SEPARATOR,
                _ => "  ",
            };
            [Span::styled(gap, dimmed), name]
        }));
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        spans.push(Span::raw(" ".repeat(edge.saturating_sub(used + right))));
        spans.extend(notes.into_iter().enumerate().flat_map(|(index, note)| {
            let gap = if index == 0 { "" } else { "  " };
            [Span::raw(gap), note]
        }));
        vec![Line::from(spans)]
    }

    /// Flow `segments` after `head`, continuing on indented lines when they do not fit.
    fn wrap(&self, head: Span<'static>, segments: Vec<Span<'static>>) -> Vec<Line<'static>> {
        const INDENT: &str = "   ";
        let mut used = head.content.width();
        let mut current = vec![head];
        let mut lines = Vec::new();
        for segment in segments {
            let needed = SEPARATOR.width() + segment.content.width();
            if used + needed <= self.width {
                let style = Style::default().fg(self.palette.border);
                current.push(Span::styled(SEPARATOR, style));
                used += needed;
            } else {
                lines.push(Line::from(std::mem::take(&mut current)));
                current.push(Span::raw(INDENT));
                used = INDENT.width() + segment.content.width();
            }
            current.push(segment);
        }
        lines.push(Line::from(current));
        lines
    }

    fn status_badge(&self, pool: &QuotaPool) -> Span<'static> {
        let (text, color) = match pool.status(self.block_at) {
            PoolStatus::Free => ("\u{2713} free".to_string(), self.palette.success),
            PoolStatus::Tight => ("! tight".to_string(), self.palette.warning),
            PoolStatus::Blocked => ("\u{2717} blocked".to_string(), self.palette.danger),
            PoolStatus::Unknown => ("? unknown".to_string(), self.palette.dimmed),
            PoolStatus::Stale => (self.stale_note(pool), self.palette.warning),
        };
        Span::styled(
            text,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )
    }

    fn stale_note(&self, pool: &QuotaPool) -> String {
        let Some(at) = pool.fetched_at else {
            return "? stale".to_string();
        };
        let age = std::time::Duration::from_secs(self.now.saturating_sub(at).max(0) as u64);
        format!("? stale {}", format_elapsed_since(age))
    }

    fn gauge_color(&self, pool: &QuotaPool, gauge: &QuotaGauge) -> Color {
        if pool.stale {
            return self.palette.dimmed;
        }
        match gauge.status(pool.fetched_at, self.block_at) {
            PoolStatus::Blocked => self.palette.danger,
            PoolStatus::Tight => self.palette.warning,
            _ => self.palette.success,
        }
    }

    /// One row per window, plus a second one in narrow panels when it will run out.
    fn gauge_lines(&self, pool: &QuotaPool, gauge: &QuotaGauge, used: f64) -> Vec<Line<'static>> {
        let dimmed = Style::default().fg(self.palette.dimmed);
        let color = self.gauge_color(pool, gauge);
        let (rest, (min, max)) = if self.wide() {
            (WIDE_ROW_REST, WIDE_BAR)
        } else {
            (NARROW_ROW_REST, NARROW_BAR)
        };
        let bar_width = self.width.saturating_sub(rest).clamp(min, max);

        let label = if pool.stale {
            self.palette.dimmed
        } else {
            self.palette.text
        };
        let mut spans = vec![Span::styled(
            format!("   {:<LABEL_WIDTH$}", gauge.label),
            Style::default().fg(label),
        )];
        spans.extend(self.bar(used, bar_width, color));
        spans.push(Span::styled(
            format!("  {:>PERCENT_WIDTH$}", format!("{used:.0}%")),
            Style::default().fg(color),
        ));

        // A stale reading says nothing about the current rate.
        let runs_out = gauge.runs_out_at(pool.fetched_at).filter(|_| !pool.stale);
        let runs_out = runs_out.map(|at| format!("runs out ~{}", self.run_out_clock(at)));
        let reset = gauge.resets_at.filter(|at| *at > self.now);

        if !self.wide() {
            spans.extend(reset.map(|at| {
                Span::styled(format!("  in {}", format_countdown(at - self.now)), dimmed)
            }));
            let mut lines = vec![Line::from(spans)];
            if let Some(text) = runs_out {
                let indent = " ".repeat(3 + LABEL_WIDTH);
                lines.extend(self.paragraph(&text, &indent, color));
            }
            return lines;
        }

        let (outlook, outlook_color) = match runs_out {
            _ if pool.stale => (String::new(), self.palette.dimmed),
            _ if used.round() >= 100.0 => ("used up".to_string(), self.palette.danger),
            Some(text) => (text, color),
            None if reset.is_some() && gauge.projectable_elapsed(pool.fetched_at).is_some() => {
                ("on track".to_string(), self.palette.success)
            }
            None => (String::new(), self.palette.dimmed),
        };
        spans.push(Span::styled(
            format!("   {outlook:<OUTLOOK_WIDTH$}"),
            Style::default().fg(outlook_color),
        ));
        spans.extend(reset.map(|at| {
            Span::styled(
                format!(
                    "   resets {}{SEPARATOR}in {}",
                    format_clock(at, self.now),
                    format_countdown(at - self.now)
                ),
                dimmed,
            )
        }));
        vec![Line::from(spans)]
    }

    /// A gauge with a marker at the block threshold.
    fn bar(&self, used: f64, width: usize, color: Color) -> Vec<Span<'static>> {
        let cells = |share: f64| (share.clamp(0.0, 100.0) / 100.0 * width as f64).round() as usize;
        let filled = cells(used);
        let marker = cells(self.block_at).min(width.saturating_sub(1));
        let segment = |from: usize, to: usize| {
            let full = filled.clamp(from, to) - from;
            [
                Span::styled("\u{2588}".repeat(full), Style::default().fg(color)),
                Span::styled(
                    "\u{2591}".repeat(to - from - full),
                    Style::default().fg(self.palette.dimmed),
                ),
            ]
        };
        let mut spans = segment(0, marker).to_vec();
        spans.push(Span::styled(
            "\u{2502}",
            Style::default().fg(self.palette.text),
        ));
        spans.extend(segment(marker + 1, width));
        spans
    }

    /// Like [`format_clock`], shortened to the weekday for the coming week.
    fn run_out_clock(&self, at: i64) -> String {
        let clock = format_clock(at, self.now);
        let parts: Vec<&str> = clock.split(' ').collect();
        match parts.as_slice() {
            [weekday, _, _, time] if at - self.now < 6 * 86_400 => format!("{weekday} {time}"),
            [_, day, month, _] => format!("{day} {month}"),
            _ => clock,
        }
    }
}

fn format_clock(at: i64, now: i64) -> String {
    let (Some(then), Some(today)) = (local_time(at), local_time(now)) else {
        return "?".to_string();
    };
    let time = format!("{:02}:{:02}", then.tm_hour, then.tm_min);
    if then.tm_year == today.tm_year && then.tm_yday == today.tm_yday {
        return time;
    }
    format!(
        "{} {} {} {time}",
        WEEKDAYS[then.tm_wday as usize % WEEKDAYS.len()],
        then.tm_mday,
        MONTHS[then.tm_mon as usize % MONTHS.len()],
    )
}

fn format_countdown(secs: i64) -> String {
    let mins = (secs.max(0) + 59) / 60;
    match (mins / 1440, mins / 60 % 24, mins % 60) {
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m:02}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::app::quota::parse_quota_report;
    use super::*;
    use crate::config::{ThemeConfig, ThemeMode};

    // 2026-12-13T18:01:00Z, nine minutes before the fixture's 5h reset.
    const NOW: i64 = 1_797_184_860;

    fn render_pools(pools: &[QuotaPool], width: u16) -> Vec<String> {
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        quota_lines(pools, NOW, width, 80, &palette)
            .iter()
            .map(Line::to_string)
            .collect()
    }

    fn render(width: u16) -> Vec<String> {
        let pools = parse_quota_report(include_str!("../testdata/quota.json")).unwrap();
        render_pools(&pools, width)
    }

    fn line_with<'a>(lines: &'a [String], part: &str) -> &'a str {
        lines
            .iter()
            .find(|line| line.contains(part))
            .unwrap_or_else(|| panic!("{part}: {lines:#?}"))
    }

    fn assert_parts(line: &str, parts: &[&str]) {
        for part in parts {
            assert!(line.contains(part), "{part}: {line}");
        }
    }

    fn assert_fits(lines: &[String], width: usize) {
        for line in lines {
            assert!(line.width() <= width, "{line:?}");
        }
    }

    #[test]
    fn wide_layout_summarizes_and_puts_each_window_on_one_line() {
        let lines = render(126);
        assert_fits(&lines, 126);
        assert_parts(&lines[0], &["0 of 3 pools free"]);
        assert_parts(
            &lines[1],
            &[
                "1 blocked at \u{2265}80%: Claude Code",
                "next unblock in 1d 6h (Claude Code)",
                "2 stale or unknown",
            ],
        );
        assert_parts(line_with(&lines, "Claude Code  max"), &["\u{2717} blocked"]);
        assert_parts(
            line_with(&lines, "5h "),
            &[
                "\u{2588}", "\u{2502}", "49%", "on track", "resets ", "in 9m",
            ],
        );
        assert_parts(
            line_with(&lines, "weekly"),
            &["85%", "runs out ~", "in 1d 6h"],
        );
        assert_parts(
            line_with(&lines, "Gemini Models"),
            &["5h unknown", "? stale 2h"],
        );
        assert_parts(
            line_with(&lines, "premium"),
            &["monthly disabled", "? unknown"],
        );
        assert!(lines.iter().any(|line| line.contains("agy timed out")));
    }

    #[test]
    fn narrow_layouts_fit_the_width() {
        for width in [56, 34] {
            let lines = render(width);
            assert_fits(&lines, width.into());
            let text = lines.join("\n");
            assert!(text.contains("in 9m"), "{text}");
            assert!(text.contains("runs out ~"), "{text}");
            assert!(!text.contains("on track"), "{text}");
            assert!(!text.contains("resets "), "{text}");
        }
    }

    /// One window, read at `NOW`.
    fn single(used_pct: f64, window_seconds: i64, resets_in: i64) -> [QuotaPool; 1] {
        [QuotaPool {
            harness: "p".to_string(),
            group: "all".to_string(),
            plan: None,
            stale: false,
            error: None,
            fetched_at: Some(NOW),
            windows: vec![QuotaGauge {
                label: "monthly".to_string(),
                used_pct: Some(used_pct),
                resets_at: Some(NOW + resets_in),
                window_seconds: Some(window_seconds),
                disabled: false,
            }],
        }]
    }

    #[test]
    fn longest_rows_fit_every_width() {
        // A dated reset clock with a seven character countdown, running out and not.
        for used in [10.0, 99.0] {
            let pools = single(used, 30 * 86_400, 86_000);
            for width in 34..=140 {
                assert_fits(&render_pools(&pools, width), width.into());
            }
        }
    }

    #[test]
    fn on_track_needs_a_projection() {
        let row = |resets_in| {
            let lines = render_pools(&single(60.0, 18_000, resets_in), 120);
            line_with(&lines, "60%").to_string()
        };
        assert!(row(600).contains("on track"));
        // 3% of the window gone.
        assert!(!row(17_460).contains("on track"));
    }

    #[test]
    fn long_titles_and_errors_wrap_instead_of_being_cut() {
        let pools = [QuotaPool {
            harness: "GitHub Copilot".to_string(),
            group: "premium requests".to_string(),
            plan: Some("business".to_string()),
            stale: false,
            error: Some(
                "request to https://api.github.com/copilot_internal/user failed: \
                 401 Unauthorized, run gh auth login"
                    .to_string(),
            ),
            fetched_at: None,
            windows: Vec::new(),
        }];
        let lines = render_pools(&pools, 34);
        assert_fits(&lines, 34);
        let text = lines.join("\n");
        assert!(text.contains("premium requests"), "{text}");
        assert!(text.contains("gh auth login"), "{text}");
    }
}
