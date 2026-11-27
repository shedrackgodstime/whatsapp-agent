//! Outbound WhatsApp presentation.
//!
//! WhatsApp does not receive a styling field from this bridge. The client
//! renders formatting from literal marker characters in the message text:
//! `*bold*`, `_italic_`, `~strike~`, three backticks for monospace, one backtick
//! for inline code, and line-leading `- `, `1. `, or `> ` for lists and quotes.
//!
//! This module normalizes the Markdown a model tends to write into those
//! WhatsApp-native markers. It must only be applied to outbound text. Inbound
//! group text is data, and must never be rewritten as a side effect of reading
//! it.

const FENCE: &str = "```";

/// Convert common Markdown in outbound text to WhatsApp-native formatting.
///
/// Code spans and fenced blocks are preserved verbatim. Native WhatsApp markers
/// are left alone. The result is not truncated here; the use case applies its
/// own bounded send limit after presentation.
pub fn whatsapp_text(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut blank_run = 0usize;

    for raw_line in normalized.split('\n') {
        let trimmed = raw_line.trim();

        if is_fence_delimiter(trimmed) {
            in_fence = !in_fence;
            lines.push(FENCE.to_owned());
            blank_run = 0;
            continue;
        }

        if in_fence {
            lines.push(raw_line.to_owned());
            blank_run = 0;
            continue;
        }

        if is_horizontal_rule(trimmed) {
            continue;
        }

        let line = convert_list_marker(raw_line);
        let line = convert_heading(&line);
        let line = convert_inline(&line);
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run == 1 {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(line);
        }
    }

    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn is_horizontal_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|ch| ch == '-')
            || compact.chars().all(|ch| ch == '_')
            || compact.chars().all(|ch| ch == '*'))
}

/// A fence delimiter has no closing backticks on the same line. This keeps a
/// single-line span like ```code``` intact instead of opening a fake block.
fn is_fence_delimiter(line: &str) -> bool {
    line.starts_with(FENCE) && !line[FENCE.len()..].contains('`')
}

/// Normalize common copied list and quote forms into the markers WhatsApp
/// renders. Indentation is preserved so the line still reads naturally.
fn convert_list_marker(line: &str) -> String {
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    let indent = &line[..indent_len];

    if let Some(rest) = trimmed.strip_prefix("+ ") {
        return format!("{indent}- {rest}");
    }
    if let Some(rest) = trimmed.strip_prefix("• ") {
        return format!("{indent}- {rest}");
    }
    if let Some(rest) = trimmed.strip_prefix('>')
        && !rest.is_empty()
        && !rest.starts_with(' ')
    {
        return format!("{indent}> {rest}");
    }

    line.to_owned()
}

fn convert_heading(line: &str) -> String {
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    let indent = &line[..indent_len];
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    if !(1..=6).contains(&hashes) {
        return line.to_owned();
    }
    let Some(after_hashes) = trimmed.get(hashes..) else {
        return line.to_owned();
    };
    let Some(title) = after_hashes.strip_prefix(' ').map(str::trim) else {
        return line.to_owned();
    };
    let mut title = title;
    let without_hashes = title.trim_end_matches('#');
    if without_hashes.len() < title.len()
        && without_hashes
            .chars()
            .last()
            .is_some_and(char::is_whitespace)
    {
        title = without_hashes.trim_end();
    }
    if title.is_empty() {
        return line.to_owned();
    }
    if title.len() > 2 && title.starts_with('*') && title.ends_with('*') {
        return format!("{indent}{title}");
    }
    format!("{indent}*{title}*")
}

fn convert_inline(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;

    while !rest.is_empty() {
        let Some((offset, run)) = first_backtick_run(rest) else {
            out.push_str(&convert_markdown(rest));
            break;
        };

        out.push_str(&convert_markdown(&rest[..offset]));
        let tail = &rest[offset + run..];
        if let Some(end) = find_backtick_run(tail, run) {
            let end_abs = offset + run + end;
            out.push_str(&rest[offset..end_abs + run]);
            rest = &rest[end_abs + run..];
        } else {
            out.push_str(&rest[offset..]);
            break;
        }
    }

    out
}

fn first_backtick_run(text: &str) -> Option<(usize, usize)> {
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch != '`' {
            continue;
        }
        let mut run = 1usize;
        while let Some(&(_, next)) = chars.peek() {
            if next != '`' {
                break;
            }
            chars.next();
            run += 1;
        }
        return Some((index, run));
    }
    None
}

fn find_backtick_run(text: &str, expected: usize) -> Option<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index].1 != '`' {
            index += 1;
            continue;
        }
        let start = chars[index].0;
        let mut run = 0usize;
        while index < chars.len() && chars[index].1 == '`' {
            run += 1;
            index += 1;
        }
        if run == expected {
            return Some(start);
        }
    }
    None
}

fn convert_markdown(text: &str) -> String {
    let images = convert_links_with_prefix(text, "![");
    let links = convert_links_with_prefix(&images, "[");
    let triple_stars = replace_delimited(&links, "***", "*_", "_*");
    let triple_underscores = replace_delimited(&triple_stars, "___", "*_", "_*");
    let bold = replace_pairs(&triple_underscores, "**", "*");
    let underscore_bold = replace_pairs(&bold, "__", "*");
    replace_pairs(&underscore_bold, "~~", "~")
}

fn replace_pairs(text: &str, from: &str, to: &str) -> String {
    replace_delimited(text, from, to, to)
}

fn replace_delimited(text: &str, marker: &str, open: &str, close: &str) -> String {
    let mut out = String::new();
    let mut rest = text;

    while let Some(start) = rest.find(marker) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + marker.len()..];
        if let Some(end) = after_open.find(marker) {
            if end == 0 {
                out.push_str(marker);
                rest = after_open;
                continue;
            }
            out.push_str(open);
            out.push_str(&after_open[..end]);
            out.push_str(close);
            rest = &after_open[end + marker.len()..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }

    out.push_str(rest);
    out
}

fn convert_links_with_prefix(text: &str, open: &str) -> String {
    let mut out = String::new();
    let mut rest = text;

    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + open.len()..];
        let Some(close) = after_open.find(']') else {
            out.push_str(open);
            rest = after_open;
            continue;
        };
        let label = &after_open[..close];
        let after_close = &after_open[close + 1..];
        let Some(args) = after_close.strip_prefix('(') else {
            out.push_str(open);
            rest = after_open;
            continue;
        };
        let Some(end) = args.find(')') else {
            out.push_str(open);
            rest = after_open;
            continue;
        };
        let url = args[..end].trim();
        if url.is_empty() || url.chars().any(char::is_whitespace) {
            out.push_str(open);
            rest = after_open;
            continue;
        }

        if !label.is_empty() {
            out.push_str(label);
            out.push_str(": ");
        }
        out.push_str(url);
        rest = &args[end + 1..];
    }

    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::whatsapp_text;

    #[test]
    fn markdown_emphasis_becomes_whatsapp_markers() {
        assert_eq!(
            whatsapp_text("**bold** _italic_ ~~gone~~ __also bold__ ~gone too~"),
            "*bold* _italic_ ~gone~ *also bold* ~gone too~"
        );
    }

    #[test]
    fn native_whatsapp_markers_are_preserved() {
        let native =
            "*bold*\n_italic_\n~strike~\n- item\n1. item\n> quote\n`code`\n```\nblock\n```";
        assert_eq!(whatsapp_text(native), native);
    }

    #[test]
    fn headings_become_bold_lines() {
        assert_eq!(whatsapp_text("## Photosynthesis"), "*Photosynthesis*");
        assert_eq!(whatsapp_text("### *Already bold*"), "*Already bold*");
        assert_eq!(whatsapp_text("no # hash"), "no # hash");
    }

    #[test]
    fn named_links_become_label_and_raw_url() {
        assert_eq!(
            whatsapp_text("See [JAMB syllabus](https://example.org/syllabus)."),
            "See JAMB syllabus: https://example.org/syllabus."
        );
        assert_eq!(
            whatsapp_text("![diagram](https://example.org/diagram.png)"),
            "diagram: https://example.org/diagram.png"
        );
    }

    #[test]
    fn code_spans_and_fences_are_not_rewritten() {
        let text = "Use `**literal**` and ~~real strike~~.\n```rust\n**stay**\n~~stay~~\n```";
        assert_eq!(
            whatsapp_text(text),
            "Use `**literal**` and ~real strike~.\n```\n**stay**\n~~stay~~\n```"
        );
    }

    #[test]
    fn blank_runs_and_rules_are_bounded() {
        assert_eq!(whatsapp_text("One\n\n\n\n---\nTwo\n\n"), "One\n\nTwo");
    }

    #[test]
    fn unmatched_markers_do_not_panic_or_corrupt_text() {
        assert_eq!(
            whatsapp_text("unmatched ** and ~~ plus [label without close"),
            "unmatched ** and ~~ plus [label without close"
        );
    }

    #[test]
    fn triple_emphasis_becomes_native_combination() {
        assert_eq!(
            whatsapp_text("***both*** and ___also___"),
            "*_both_* and *_also_*"
        );
    }

    #[test]
    fn single_line_monospace_spans_are_not_mistaken_for_fences() {
        assert_eq!(whatsapp_text("Use ```x``` here"), "Use ```x``` here");
        assert_eq!(whatsapp_text("```code```"), "```code```");
        assert_eq!(
            whatsapp_text("```rust\nlet x = 1;\n```"),
            "```\nlet x = 1;\n```"
        );
    }

    #[test]
    fn copied_lists_quotes_and_headings_are_normalized() {
        assert_eq!(whatsapp_text("+ first\n• second"), "- first\n- second");
        assert_eq!(whatsapp_text(">quote"), "> quote");
        assert_eq!(whatsapp_text("## Photosynthesis ##"), "*Photosynthesis*");
        assert_eq!(whatsapp_text("# C#"), "*C#*");
    }

    #[test]
    fn presentation_is_idempotent() {
        let once = whatsapp_text("## **Bold**\n***both***\n+ item\n>quote\n```rust\n**stay**\n```");
        assert_eq!(whatsapp_text(&once), once);
    }
}
