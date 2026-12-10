//! A small Markdown-to-HTML renderer for the project's own documents
//! (SECURITY.md, SPEC.md, WORKLOG.md): headings, tables, fenced code, lists
//! and paragraphs, with `code` and **bold** inline.
//!
//! All text is escaped and no attribute is ever built from document text,
//! so a document cannot inject markup or links into the page.

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Inline `code`, **bold** and [text](url) (shown as text only).
fn inline(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(body) = rest.strip_prefix('`') {
            if let Some(end) = body.find('`') {
                out += &format!("<code>{}</code>", escape(&body[..end]));
                rest = &body[end + 1..];
                continue;
            }
        }
        if let Some(body) = rest.strip_prefix("**") {
            if let Some(end) = body.find("**") {
                out += &format!("<strong>{}</strong>", inline(&body[..end]));
                rest = &body[end + 2..];
                continue;
            }
        }
        if let Some(body) = rest.strip_prefix('[') {
            if let Some((label, after)) = body.split_once("](") {
                if let Some(close) = after.find(')') {
                    if !label.contains('[') {
                        out += &inline(label);
                        rest = &after[close + 1..];
                        continue;
                    }
                }
            }
        }
        // Plain text up to the next marker. Skip the first character whole
        // (it may be multi-byte, or a marker that matched nothing above).
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let cut = rest[first..]
            .find(['`', '*', '['])
            .map_or(rest.len(), |i| i + first);
        out += &escape(&rest[..cut]);
        rest = &rest[cut..];
    }
    out
}

fn table_cells(line: &str) -> Vec<&str> {
    line.trim()
        .trim_start_matches('|')
        .trim_end_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}

fn is_table_rule(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Strip a list marker: `- x`, `* x` or `12. x`.
fn list_item(line: &str) -> Option<(bool, &str)> {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
        return Some((false, rest));
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        if let Some(rest) = t[digits..].strip_prefix(". ") {
            return Some((true, rest));
        }
    }
    None
}

/// Anchor for a numbered heading such as `## 6. Protocol` or `### 6.1 Handshake`:
/// `sec-6`, `sec-6-1`. Built from digits only.
fn heading_anchor(text: &str) -> Option<String> {
    let number: String = text
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let number = number.trim_matches('.');
    (!number.is_empty()).then(|| format!("sec-{}", number.replace('.', "-")))
}

pub fn render(markdown: &str) -> String {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
        } else if trimmed.starts_with("```") {
            let mut code = String::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code += lines[i];
                code.push('\n');
                i += 1;
            }
            i += 1;
            out += &format!("<pre>{}</pre>", escape(code.trim_end()));
        } else if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count().min(6);
            let text = trimmed[level..].trim();
            let id = heading_anchor(text)
                .map(|a| format!(" id=\"{a}\""))
                .unwrap_or_default();
            // Document h1 becomes h2: the page already has its own h1.
            let tag = (level + 1).min(6);
            out += &format!("<h{tag}{id}>{}</h{tag}>", inline(text));
            i += 1;
        } else if trimmed.starts_with('|') && lines.get(i + 1).is_some_and(|l| is_table_rule(l)) {
            out += "<div class=\"table-scroll\"><table><thead><tr>";
            for cell in table_cells(trimmed) {
                out += &format!("<th scope=\"col\">{}</th>", inline(cell));
            }
            out += "</tr></thead><tbody>";
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                out += "<tr>";
                for cell in table_cells(lines[i]) {
                    out += &format!("<td>{}</td>", inline(cell));
                }
                out += "</tr>";
                i += 1;
            }
            out += "</tbody></table></div>";
        } else if let Some((ordered, _)) = list_item(line) {
            let tag = if ordered { "ol" } else { "ul" };
            out += &format!("<{tag}>");
            while i < lines.len() {
                let Some((_, item)) = list_item(lines[i]) else {
                    break;
                };
                let mut text = item.to_string();
                i += 1;
                // Continuation lines of the same item are indented.
                while i < lines.len()
                    && lines[i].starts_with(' ')
                    && !lines[i].trim().is_empty()
                    && list_item(lines[i]).is_none()
                {
                    text.push(' ');
                    text += lines[i].trim();
                    i += 1;
                }
                out += &format!("<li>{}</li>", inline(&text));
            }
            out += &format!("</{tag}>");
        } else {
            let mut text = String::new();
            while i < lines.len() {
                let l = lines[i].trim();
                // A block start ends the paragraph, but never before its
                // first line: that line reached this branch because no other
                // block claimed it (a `|` line that is not a table, say), and
                // leaving it unconsumed would loop forever.
                if !text.is_empty()
                    && (l.is_empty()
                        || l.starts_with('#')
                        || l.starts_with("```")
                        || l.starts_with('|')
                        || list_item(lines[i]).is_some())
                {
                    break;
                }
                if !text.is_empty() {
                    text.push(' ');
                }
                text += l;
                i += 1;
            }
            out += &format!("<p>{}</p>", inline(&text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks() {
        let html = render("# Title\n\nSome **bold** and `code`.\n\n## 6. Protocol\n### 6.1 Handshake\n\n- one\n- two\n  more\n\n1. first\n2. second\n\n```\na < b\n```\n");
        assert!(html.contains("<h2>Title</h2>"));
        assert!(html.contains("<p>Some <strong>bold</strong> and <code>code</code>.</p>"));
        assert!(html.contains("<h3 id=\"sec-6\">6. Protocol</h3>"));
        assert!(html.contains("<h4 id=\"sec-6-1\">6.1 Handshake</h4>"));
        assert!(html.contains("<ul><li>one</li><li>two more</li></ul>"));
        assert!(html.contains("<ol><li>first</li><li>second</li></ol>"));
        assert!(html.contains("<pre>a &lt; b</pre>"));
    }

    /// Every input is finished with: no line can stall the renderer.
    #[test]
    fn lines_that_look_like_blocks_but_are_not() {
        let html = render("intro\n| not a table\nmore");
        assert!(html.contains("| not a table"), "{html}");
        assert!(html.contains("intro") && html.contains("more"));
        assert!(render("|x| is the absolute value").contains("|x| is the absolute value"));
        for odd in [
            "|",
            "| a | b |",
            "```",
            "#",
            "-",
            "1.",
            "| a |\n|",
            "\n\n|\n\n",
            "```\nunclosed",
        ] {
            let _ = render(odd);
        }
    }

    #[test]
    fn tables() {
        let html = render("| # | Assumption |\n|---|---|\n| A1 | X25519 `stays` secret |\n| A10 | Lattices |\n\nafter");
        assert!(html.contains("<th scope=\"col\">#</th><th scope=\"col\">Assumption</th>"));
        assert!(html.contains("<tr><td>A1</td><td>X25519 <code>stays</code> secret</td></tr>"));
        assert_eq!(html.matches("<tr>").count(), 3);
        assert!(html.ends_with("<p>after</p>"));
    }

    #[test]
    fn document_text_cannot_inject_markup() {
        let html = render("# <img src=x onerror=alert(1)>\n\n<script>alert(1)</script> [click](javascript:alert(1)) `<b>`\n\n| <i>a</i> |\n|---|\n| \"q\" |\n\n## 1\" onmouseover=\"x");
        assert!(!html.contains("<img") && !html.contains("<script") && !html.contains("<i>"));
        assert!(!html.contains("javascript:"), "{html}");
        assert!(html.contains("click"));
        assert!(html.contains("&lt;b&gt;"));
        assert!(html.contains("id=\"sec-1\""));
        assert!(!html.contains("onmouseover=\"x\""));
    }

    #[test]
    fn non_ascii_text_and_stray_markers() {
        let html = render("한국어 * 별표 하나 ` 백틱 [괄호\n\n廣東話 **粗體** 完");
        assert!(html.contains("한국어 * 별표 하나 ` 백틱 [괄호"));
        assert!(html.contains("<strong>粗體</strong>"));
    }
}
