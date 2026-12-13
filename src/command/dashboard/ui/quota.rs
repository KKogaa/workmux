//! Native quota gauges for the Usage tab.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::super::app::quota::{QuotaGauge, QuotaPool};
use super::super::app::usage::{format_elapsed_since, local_time};
use super::theme::ThemePalette;

const LABEL_WIDTH: usize = 8;
const MIN_BAR_WIDTH: usize = 4;
const MAX_BAR_WIDTH: usize = 30;
/// Room kept beside the bar for " 100% used".
const PERCENT_WIDTH: usize = 10;
const SEPARATOR: &str = " \u{b7} ";
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Lines for all pools, wrapped to `width` columns. `now` is in Unix epoch seconds.
pub fn quota_lines(
    pools: &[QuotaPool],
    now: i64,
    width: u16,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let width = width as usize;
    if pools.is_empty() {
        return vec![Line::styled(
            "No quota data",
            Style::default().fg(palette.dimmed),
        )];
    }
    let blocks: Vec<_> = pools
        .iter()
        .map(|pool| pool_lines(pool, now, width, palette))
        .collect();
    blocks.join(&Line::default())
}

fn pool_lines(
    pool: &QuotaPool,
    now: i64,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let gauges = pool
        .windows
        .iter()
        .flat_map(|gauge| gauge_lines(gauge, now, width, palette));
    let mut lines = header_lines(pool, now, width, palette);
    lines.extend(gauges);
    lines
}

fn header_lines(
    pool: &QuotaPool,
    now: i64,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let title = match &pool.plan {
        Some(plan) => format!("{} ({plan})", pool.harness),
        None => pool.harness.clone(),
    };
    let bold = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);
    let head = vec![Span::styled(title, bold)];
    let mut notes = vec![Span::styled(pool.group.clone(), bold)];
    if pool.stale {
        let note = match pool.fetched_at {
            Some(at) => {
                let age = std::time::Duration::from_secs(now.saturating_sub(at).max(0) as u64);
                format!("stale, fetched {}", format_elapsed_since(age))
            }
            None => "stale, never fetched".to_string(),
        };
        notes.push(Span::styled(note, Style::default().fg(palette.warning)));
    }
    let mut lines = wrap(head, notes, 2, width, palette);
    if let Some(error) = &pool.error {
        let options = textwrap::Options::new(width)
            .initial_indent("  ")
            .subsequent_indent("  ");
        let style = Style::default().fg(palette.danger);
        lines.extend(
            textwrap::wrap(error, options)
                .into_iter()
                .map(|part| Line::styled(part.into_owned(), style)),
        );
    }
    lines
}

fn gauge_lines(
    gauge: &QuotaGauge,
    now: i64,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let dimmed = Style::default().fg(palette.dimmed);
    let indent = 2 + LABEL_WIDTH;
    let bar_width = width
        .saturating_sub(indent + PERCENT_WIDTH)
        .clamp(MIN_BAR_WIDTH, MAX_BAR_WIDTH);
    let used = gauge.used_pct.filter(|_| !gauge.disabled);
    let color = match used {
        // Matches the rounded percentage shown beside the bar.
        Some(used) if used.round() >= 100.0 => palette.danger,
        Some(_) if gauge.pace.is_some_and(|pace| pace > 1.0) => palette.warning,
        Some(_) => palette.success,
        None => palette.dimmed,
    };
    let filled = used.map_or(0, |used| {
        (used.clamp(0.0, 100.0) / 100.0 * bar_width as f64).round() as usize
    });
    let status = match used {
        Some(used) => format!(" {used:.0}% used"),
        None if gauge.disabled => " disabled".to_string(),
        None => " unknown".to_string(),
    };
    let head = vec![
        Span::styled(
            format!("  {:<LABEL_WIDTH$}", gauge.label),
            Style::default().fg(palette.text),
        ),
        Span::styled("\u{2588}".repeat(filled), Style::default().fg(color)),
        Span::styled("\u{2591}".repeat(bar_width - filled), dimmed),
        Span::styled(status, Style::default().fg(color)),
    ];

    let mut details = Vec::new();
    if let Some(used) = used {
        let left = (100.0 - used).max(0.0);
        details.push(Span::styled(format!("{left:.0}% left"), dimmed));
        if let Some(pace) = gauge.pace {
            details.push(Span::styled(
                format!("pace {pace:.2}"),
                Style::default().fg(color),
            ));
        }
    }
    if let Some(resets_at) = gauge.resets_at.filter(|_| !gauge.disabled) {
        match resets_at - now {
            left if left > 0 => {
                details.push(Span::styled(
                    format!("resets {}", format_clock(resets_at, now)),
                    dimmed,
                ));
                details.push(Span::styled(
                    format!("in {}", format_countdown(left)),
                    dimmed,
                ));
            }
            _ => details.push(Span::styled("reset due", dimmed)),
        }
    }
    wrap(head, details, indent, width, palette)
}

/// Append `segments` to `head`, continuing on indented lines when they do not fit.
fn wrap(
    head: Vec<Span<'static>>,
    segments: Vec<Span<'static>>,
    indent: usize,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let mut used: usize = head.iter().map(|s| s.content.width()).sum();
    let mut current = head;
    let mut lines = Vec::new();
    for segment in segments {
        let needed = SEPARATOR.width() + segment.content.width();
        if used + needed <= width {
            current.push(Span::styled(SEPARATOR, Style::default().fg(palette.border)));
            used += needed;
        } else {
            lines.push(Line::from(std::mem::take(&mut current)));
            current.push(Span::raw(" ".repeat(indent)));
            used = indent + segment.content.width();
        }
        current.push(segment);
    }
    lines.push(Line::from(current));
    lines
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

    fn render(width: u16) -> Vec<String> {
        let pools = parse_quota_report(include_str!("../testdata/quota.json")).unwrap();
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        quota_lines(&pools, NOW, width, &palette)
            .iter()
            .map(Line::to_string)
            .collect()
    }

    #[test]
    fn wide_layout_puts_each_window_on_one_line() {
        let lines = render(120);
        let five_hour = &lines[1];
        for part in [
            "5h",
            "\u{2588}",
            "49% used",
            "51% left",
            "pace 0.50",
            "resets ",
            "in 9m",
        ] {
            assert!(five_hour.contains(part), "{part}: {five_hour}");
        }
        assert!(lines[2].contains("weekly"), "{lines:?}");
        assert!(lines[2].contains("in 1d 6h"), "{lines:?}");
        let text = lines.join("\n");
        assert!(text.contains("stale, fetched 2h ago"), "{text}");
        assert!(text.contains("agy timed out"), "{text}");
        assert!(text.contains("unknown"), "{text}");
        assert!(
            text.contains("monthly") && text.contains("disabled"),
            "{text}"
        );
    }

    #[test]
    fn narrow_layout_wraps_details_within_the_width() {
        let lines = render(34);
        assert!(lines.len() > render(120).len());
        for line in &lines {
            assert!(line.width() <= 34, "{line:?}");
        }
        let text = lines.join("\n");
        assert!(
            text.contains("51% left") && text.contains("in 9m"),
            "{text}"
        );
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
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        let lines: Vec<String> = quota_lines(&pools, NOW, 34, &palette)
            .iter()
            .map(Line::to_string)
            .collect();
        for line in &lines {
            assert!(line.width() <= 34, "{line:?}");
        }
        let text = lines.join("\n");
        assert!(text.contains("premium requests"), "{text}");
        assert!(text.contains("gh auth login"), "{text}");
    }
}
