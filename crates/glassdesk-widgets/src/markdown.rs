//! 100% Safe Rust, zero-dependency, UTF-8-safe Markdown & Checklist parser (`WP-3.3`).
//!
//! Extracts structured blocks with exact 0-based `source_line_index` aligned to
//! `glassdesk_core::AppCommand::ToggleChecklistLine`, plus lightweight inline spans
//! (`Plain`, `Bold`, `Italic`, `Code`, `Strikethrough`) safe across Vietnamese diacritics.

use serde::{Deserialize, Serialize};

/// Inline text style for a [`MarkdownSpan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkdownInlineStyle {
    /// Regular unstyled text.
    Plain,
    /// `**bold**` emphasis.
    Bold,
    /// `*italic*` emphasis.
    Italic,
    /// `` `inline code` `` monospace span.
    Code,
    /// `~~strikethrough~~` text.
    Strikethrough,
}

/// A single styled inline run inside a [`MarkdownBlock`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkdownSpan {
    /// UTF-8 text content of this run.
    pub text: String,
    /// Visual style for this run.
    pub style: MarkdownInlineStyle,
}

/// Structured block parsed from a Markdown note line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkdownBlock {
    /// Heading (`#`, `##`, `###`), with `level` in `1..=3`.
    Heading {
        /// Heading level (`1..=3`).
        level: u8,
        /// Inline styled spans.
        spans: Vec<MarkdownSpan>,
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
    /// Interactive checklist item (`- [ ] `, `- [x] `, `- [X] `, `* [ ] `, `* [x] `, `* [X] `).
    ///
    /// `source_line_index` maps 1-to-1 to `AppCommand::ToggleChecklistLine { note_id, line_index }`.
    ChecklistItem {
        /// `true` when checked (`[x]` / `[X]`), `false` when unchecked (`[ ]`).
        checked: bool,
        /// Nesting level derived from leading indentation (every 2 spaces or 1 tab = 1 level).
        indent_level: u8,
        /// Inline styled spans.
        spans: Vec<MarkdownSpan>,
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
    /// Unordered bullet item (`- `, `* `, `+ `).
    BulletItem {
        /// Nesting level derived from leading indentation.
        indent_level: u8,
        /// Inline styled spans.
        spans: Vec<MarkdownSpan>,
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
    /// Ordered list item (`1. `, `2. `, ...).
    OrderedItem {
        /// Numeric list prefix.
        number: u32,
        /// Nesting level derived from leading indentation.
        indent_level: u8,
        /// Inline styled spans.
        spans: Vec<MarkdownSpan>,
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
    /// Blockquote (`> `).
    Blockquote {
        /// Inline styled spans.
        spans: Vec<MarkdownSpan>,
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
    /// Horizontal divider (`---`, `***`, `___`).
    Divider {
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
    /// Regular paragraph line.
    Paragraph {
        /// Inline styled spans.
        spans: Vec<MarkdownSpan>,
        /// Zero-based line index in `NoteEntry::markdown_body`.
        source_line_index: usize,
    },
}

/// Full-document checklist completion metrics computed before any size-preset truncation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ChecklistProgress {
    /// Number of checked (`[x]`/`[X]`) items in the document.
    pub completed: usize,
    /// Total number of checklist items in the document.
    pub total: usize,
    /// Completion ratio in `0.0..=1.0` (`0.0` when `total == 0`).
    pub ratio: f32,
}

impl ChecklistProgress {
    /// Constructs a [`ChecklistProgress`] from `completed` and `total`.
    #[must_use]
    pub fn from_counts(completed: usize, total: usize) -> Self {
        let ratio = if total == 0 {
            0.0
        } else {
            (completed as f32 / total as f32).clamp(0.0, 1.0)
        };
        Self {
            completed,
            total,
            ratio,
        }
    }
}

/// Result of parsing a complete Markdown note body.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedMarkdown {
    /// Non-empty parsed blocks in document order.
    pub blocks: Vec<MarkdownBlock>,
    /// Checklist progress aggregated across the entire document.
    pub checklist_progress: ChecklistProgress,
}

/// Parses inline Markdown spans (`` `code` ``, `**bold**`, `~~strike~~`, `*italic*`) cleanly on
/// UTF-8 character boundaries, falling back to [`MarkdownInlineStyle::Plain`] on unclosed delimiters.
#[must_use]
pub fn parse_inline_spans(text: &str) -> Vec<MarkdownSpan> {
    let mut spans: Vec<MarkdownSpan> = Vec::new();
    let mut plain = String::new();
    let mut rest = text;

    let flush_plain = |plain: &mut String, spans: &mut Vec<MarkdownSpan>| {
        if !plain.is_empty() {
            spans.push(MarkdownSpan {
                text: std::mem::take(plain),
                style: MarkdownInlineStyle::Plain,
            });
        }
    };

    while !rest.is_empty() {
        if let Some((inner, after)) = take_delimited(rest, "`") {
            flush_plain(&mut plain, &mut spans);
            spans.push(MarkdownSpan {
                text: inner.to_string(),
                style: MarkdownInlineStyle::Code,
            });
            rest = after;
            continue;
        }
        if rest.starts_with("**") {
            if let Some((inner, after)) = take_delimited(rest, "**") {
                flush_plain(&mut plain, &mut spans);
                spans.push(MarkdownSpan {
                    text: inner.to_string(),
                    style: MarkdownInlineStyle::Bold,
                });
                rest = after;
            } else {
                plain.push_str("**");
                rest = &rest[2..];
            }
            continue;
        }
        if let Some((inner, after)) = take_delimited(rest, "~~") {
            flush_plain(&mut plain, &mut spans);
            spans.push(MarkdownSpan {
                text: inner.to_string(),
                style: MarkdownInlineStyle::Strikethrough,
            });
            rest = after;
            continue;
        }
        if let Some((inner, after)) = take_delimited(rest, "*") {
            flush_plain(&mut plain, &mut spans);
            spans.push(MarkdownSpan {
                text: inner.to_string(),
                style: MarkdownInlineStyle::Italic,
            });
            rest = after;
            continue;
        }

        if let Some(ch) = rest.chars().next() {
            plain.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }

    flush_plain(&mut plain, &mut spans);
    spans
}

fn take_delimited<'a>(input: &'a str, delim: &str) -> Option<(&'a str, &'a str)> {
    let after_open = input.strip_prefix(delim)?;
    let close_idx = after_open.find(delim)?;
    if close_idx == 0 {
        return None;
    }
    let inner = &after_open[..close_idx];
    let after_close = &after_open[close_idx + delim.len()..];
    Some((inner, after_close))
}

/// Parses a Markdown document into structured blocks with exact 0-based `source_line_index`
/// aligned to `glassdesk_core::AppCommand::ToggleChecklistLine`.
#[must_use]
pub fn parse_markdown_document(markdown: &str) -> ParsedMarkdown {
    let mut blocks = Vec::new();
    let mut completed = 0usize;
    let mut total = 0usize;

    for (line_index, raw_line) in markdown.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if is_horizontal_divider(trimmed) {
            blocks.push(MarkdownBlock::Divider {
                source_line_index: line_index,
            });
            continue;
        }

        if let Some((level, content)) = parse_heading(trimmed) {
            blocks.push(MarkdownBlock::Heading {
                level,
                spans: parse_inline_spans(content),
                source_line_index: line_index,
            });
            continue;
        }

        if let Some(quote_body) = trimmed
            .strip_prefix("> ")
            .or_else(|| (trimmed == ">").then_some(""))
        {
            blocks.push(MarkdownBlock::Blockquote {
                spans: parse_inline_spans(quote_body),
                source_line_index: line_index,
            });
            continue;
        }

        let (indent_level, rest) = split_indent(line);

        // Checklist syntax matches `glassdesk-core::state::store::toggle_markdown_checkbox` 1-to-1.
        if let Some((checked, body)) = parse_checklist(rest) {
            total += 1;
            if checked {
                completed += 1;
            }
            blocks.push(MarkdownBlock::ChecklistItem {
                checked,
                indent_level,
                spans: parse_inline_spans(body),
                source_line_index: line_index,
            });
            continue;
        }

        if let Some(body) = rest
            .strip_prefix("- ")
            .or_else(|| rest.strip_prefix("* "))
            .or_else(|| rest.strip_prefix("+ "))
        {
            blocks.push(MarkdownBlock::BulletItem {
                indent_level,
                spans: parse_inline_spans(body),
                source_line_index: line_index,
            });
            continue;
        }

        if let Some((number, body)) = parse_ordered_item(rest) {
            blocks.push(MarkdownBlock::OrderedItem {
                number,
                indent_level,
                spans: parse_inline_spans(body),
                source_line_index: line_index,
            });
            continue;
        }

        blocks.push(MarkdownBlock::Paragraph {
            spans: parse_inline_spans(trimmed),
            source_line_index: line_index,
        });
    }

    ParsedMarkdown {
        blocks,
        checklist_progress: ChecklistProgress::from_counts(completed, total),
    }
}

fn split_indent(line: &str) -> (u8, &str) {
    let mut spaces = 0usize;
    let mut byte_idx = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => {
                spaces += 1;
                byte_idx += 1;
            }
            '\t' => {
                spaces += 2;
                byte_idx += 1;
            }
            _ => break,
        }
    }
    let level = u8::try_from(spaces / 2).unwrap_or(u8::MAX);
    (level, &line[byte_idx..])
}

fn parse_checklist(rest: &str) -> Option<(bool, &str)> {
    let after_marker = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))?;
    if let Some(body) = after_marker.strip_prefix("[ ] ") {
        Some((false, body))
    } else if let Some(body) = after_marker
        .strip_prefix("[x] ")
        .or_else(|| after_marker.strip_prefix("[X] "))
    {
        Some((true, body))
    } else {
        None
    }
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str)> {
    if let Some(body) = trimmed.strip_prefix("### ") {
        Some((3, body.trim()))
    } else if let Some(body) = trimmed.strip_prefix("## ") {
        Some((2, body.trim()))
    } else if let Some(body) = trimmed.strip_prefix("# ") {
        Some((1, body.trim()))
    } else {
        None
    }
}

fn parse_ordered_item(rest: &str) -> Option<(u32, &str)> {
    let dot_idx = rest.find(". ")?;
    let num_str = &rest[..dot_idx];
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str.parse::<u32>().ok()?;
    let body = &rest[dot_idx + 2..];
    Some((number, body))
}

fn is_horizontal_divider(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && chars.all(|c| c == first)
}
