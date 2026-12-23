//! UTF-8-safe Markdown and unified diff renderer for `ratatui`.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

pub const ACCENT: Color = Color::Rgb(217, 160, 95);
pub const CYAN: Color = Color::Cyan;
pub const GREEN: Color = Color::Green;
pub const RED: Color = Color::Red;
pub const YELLOW: Color = Color::Yellow;
pub const BLUE: Color = Color::Rgb(96, 165, 250);
pub const MUTED: Color = Color::DarkGray;
pub const CODE_BG: Color = Color::Rgb(30, 34, 44);
pub const CODE_FG: Color = Color::Rgb(230, 236, 248);

/// Converts markdown text (headings, fenced code blocks, bullets, inline backticks, diff lines)
/// into styled `ratatui` lines. All parsing operates on UTF-8 char slices so Cyrillic & emoji are safe.
pub fn render_markdown(text: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();

    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if !in_code {
                in_code = true;
                code_lang = rest.trim().to_string();
                let header = if code_lang.is_empty() {
                    "┌─ code".to_string()
                } else {
                    format!("┌─ {code_lang}")
                };
                lines.push(Line::from(Span::styled(header, Style::default().fg(MUTED))));
            } else {
                in_code = false;
                code_lang.clear();
                lines.push(Line::from(Span::styled("└─", Style::default().fg(MUTED))));
            }
            continue;
        }

        if in_code {
            let style = if matches!(code_lang.as_str(), "diff" | "patch") {
                diff_line_style(raw)
            } else {
                Style::default().fg(CODE_FG).bg(CODE_BG)
            };
            lines.push(Line::from(vec![
                Span::styled("│ ", Style::default().fg(MUTED)),
                Span::styled(raw.to_string(), style),
            ]));
            continue;
        }

        if let Some(h) = trimmed.strip_prefix("### ") {
            lines.push(Line::from(Span::styled(
                h.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            lines.push(Line::from(Span::styled(
                h.to_string(),
                Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            lines.push(Line::from(Span::styled(
                h.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            )));
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let mut spans = vec![Span::styled("  • ", Style::default().fg(ACCENT))];
            spans.extend(render_inline(item));
            lines.push(Line::from(spans));
        } else if is_diff_marker(raw) {
            lines.push(Line::from(Span::styled(
                raw.to_string(),
                diff_line_style(raw),
            )));
        } else {
            lines.push(Line::from(render_inline(raw)));
        }
    }
    lines
}

/// Renders unified git diff text with green/red/cyan highlighting.
pub fn render_diff(diff: &str) -> Vec<Line<'static>> {
    if diff.trim().is_empty() {
        return vec![Line::from(Span::styled(
            "No uncommitted changes.",
            Style::default().fg(MUTED),
        ))];
    }
    diff.lines()
        .map(|l| Line::from(Span::styled(l.to_string(), diff_line_style(l))))
        .collect()
}

fn is_diff_marker(line: &str) -> bool {
    line.starts_with("@@")
        || line.starts_with("diff --git ")
        || line.starts_with("+++ ")
        || line.starts_with("--- ")
        || (line.starts_with('+') && !line.starts_with("+++"))
        || (line.starts_with('-') && !line.starts_with("---"))
}

fn diff_line_style(line: &str) -> Style {
    if line.starts_with("+++ ") || line.starts_with("--- ") || line.starts_with("diff --git ") {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else if line.starts_with("@@") {
        Style::default().fg(CYAN).add_modifier(Modifier::BOLD)
    } else if line.starts_with('+') {
        Style::default().fg(GREEN)
    } else if line.starts_with('-') {
        Style::default().fg(RED)
    } else {
        Style::default().fg(Color::Reset)
    }
}

fn render_inline(input: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut chars = input.chars().peekable();
    let mut in_code = false;
    let mut bold = false;

    while let Some(ch) = chars.next() {
        if ch == '`' {
            if !buf.is_empty() {
                let st = if in_code {
                    Style::default().fg(ACCENT).bg(CODE_BG)
                } else if bold {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                spans.push(Span::styled(std::mem::take(&mut buf), st));
            }
            in_code = !in_code;
            continue;
        }
        if !in_code && ch == '*' && chars.peek() == Some(&'*') {
            chars.next();
            if !buf.is_empty() {
                let st = if bold {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                spans.push(Span::styled(std::mem::take(&mut buf), st));
            }
            bold = !bold;
            continue;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        let st = if in_code {
            Style::default().fg(ACCENT).bg(CODE_BG)
        } else if bold {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        spans.push(Span::styled(buf, st));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_markdown_diff_and_cyrillic_safely() {
        let md = "# Привет мир\n- Проверка `код` и **жирный**\n```diff\n@@ -1,2 +1,2 @@\n-old\n+new\n```\n";
        let lines = render_markdown(md);
        assert!(lines.len() >= 6);
        let first = lines[0].to_string();
        assert_eq!(first, "Привет мир");

        let diff_lines = render_diff("@@ -1 +1 @@\n-foo\n+bar\n");
        assert_eq!(diff_lines.len(), 3);
        assert_eq!(diff_lines[1].spans[0].style.fg, Some(RED));
        assert_eq!(diff_lines[2].spans[0].style.fg, Some(GREEN));
    }
}
