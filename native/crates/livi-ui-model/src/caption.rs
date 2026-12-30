// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

const JOINER: char = '\u{2060}';

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
}

pub fn markdown(markup: &str) -> String {
    let mut look = Look::default();
    let mut lines: Vec<Vec<(Look, String)>> = vec![Vec::new()];
    let mut rest = markup;
    while !rest.is_empty() {
        if let Some((tag, after)) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) {
            look = after_tag(look, tag);
            rest = after;
            continue;
        }
        let end = rest[1..].find('<').map_or(rest.len(), |i| i + 1);
        let (text, after) = rest.split_at(end);
        rest = after;
        for (i, words) in unescaped(text).split('\n').enumerate() {
            if i > 0 {
                lines.push(Vec::new());
            }
            if let Some(line) = lines.last_mut() {
                match line.last_mut() {
                    Some((l, t)) if *l == look => t.push_str(words),
                    _ => line.push((look, words.to_owned())),
                }
            }
        }
    }
    lines
        .iter()
        .map(|line| line_of(line))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn after_tag(look: Look, tag: &str) -> Look {
    let on = !tag.starts_with('/');
    match tag.trim_matches('/').trim() {
        "b" => Look { bold: on, ..look },
        "i" => Look { italic: on, ..look },
        "u" => Look {
            underline: on,
            ..look
        },
        _ => look,
    }
}

fn line_of(runs: &[(Look, String)]) -> String {
    let mut out = String::new();
    for (look, text) in runs {
        let words = text.trim();
        let start = text.len() - text.trim_start().len();
        if start > 0 && !out.is_empty() {
            out.push(' ');
        }
        if words.is_empty() {
            continue;
        }
        let stars = "*".repeat(usize::from(look.italic) + 2 * usize::from(look.bold));
        let (open, close) = if look.underline {
            ("<u>", "</u>")
        } else {
            ("", "")
        };
        if !stars.is_empty() {
            out.push(JOINER);
        }
        out.push_str(open);
        out.push_str(&stars);
        if !stars.is_empty() {
            out.push(JOINER);
        }
        for c in words.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
        if !stars.is_empty() {
            out.push(JOINER);
        }
        out.push_str(&stars);
        out.push_str(close);
        if text.len() > start + words.len() {
            out.push(' ');
        }
    }
    out.trim().to_owned()
}

fn unescaped(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(markup: &str) -> String {
        markdown(markup).replace(JOINER, "")
    }

    #[test]
    fn bold_italic_and_underline_stay() {
        assert_eq!(shown("<i>one</i> two"), "*one* two");
        assert_eq!(shown("<b>one</b><i>two</i>"), "**one***two*");
        assert_eq!(shown("<u>one <b>two</b></u>"), "<u>one</u> <u>**two**</u>");
        assert_eq!(shown("<b><i>both</b> one</i>"), "***both*** *one*");
    }

    #[test]
    fn a_look_goes_on_in_the_next_line() {
        assert_eq!(shown("<i>one\n\ntwo </i>three"), "*one*\n*two* three");
    }

    #[test]
    fn other_marks_are_left_out_and_text_stays_text() {
        assert_eq!(shown("<span size='x'>Hi</span>"), "Hi");
        assert_eq!(
            shown("- 1 &lt; 2 &amp;amp; *no*"),
            r"\- 1 \< 2 \&amp\; \*no\*"
        );
        assert_eq!(shown("a < b"), r"a \< b");
        assert_eq!(shown("<i> </i>\n"), "");
        assert_eq!(shown(""), "");
    }
}
