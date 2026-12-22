//! Diagnostics: what the compiler tells the user, and how it is drawn.
//!
//! Every diagnostic has a headline, a primary span with a short label, and
//! optionally secondary notes (with or without their own span) and one line of
//! help that says how to fix the problem.

use crate::source::{SourceMap, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub span: Option<Span>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    /// Text placed next to the `^^^` under the primary span.
    pub label: String,
    pub notes: Vec<Note>,
    pub help: Option<String>,
}

impl Diagnostic {
    pub fn error(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            severity: Severity::Error,
            message: message.into(),
            span,
            label: String::new(),
            notes: Vec::new(),
            help: None,
        }
    }

    pub fn warning(span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            severity: Severity::Warning,
            ..Diagnostic::error(span, message)
        }
    }

    pub fn label(mut self, text: impl Into<String>) -> Diagnostic {
        self.label = text.into();
        self
    }

    /// Adds a secondary snippet with its own explanation.
    pub fn note_at(mut self, span: Span, text: impl Into<String>) -> Diagnostic {
        self.notes.push(Note {
            span: Some(span),
            text: text.into(),
        });
        self
    }

    pub fn note(mut self, text: impl Into<String>) -> Diagnostic {
        self.notes.push(Note {
            span: None,
            text: text.into(),
        });
        self
    }

    pub fn help(mut self, text: impl Into<String>) -> Diagnostic {
        self.help = Some(text.into());
        self
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// Draws the diagnostic. With `color`, ANSI escapes are used.
    pub fn render(&self, map: &SourceMap, color: bool) -> String {
        let p = Paint { on: color };
        let mut out = String::new();

        // The gutter is as wide as the largest line number shown.
        let mut width = line_number_width(map, self.span);
        for n in &self.notes {
            if let Some(s) = n.span {
                width = width.max(line_number_width(map, s));
            }
        }

        let (word, word_color) = match self.severity {
            Severity::Error => ("error", RED),
            Severity::Warning => ("warning", YELLOW),
        };
        out.push_str(&p.paint(word_color, word));
        out.push_str(&p.paint(BOLD, &format!(": {}", self.message)));
        out.push('\n');
        snippet(&mut out, map, self.span, &self.label, width, word_color, &p);

        for n in &self.notes {
            match n.span {
                Some(s) => {
                    out.push_str(&p.paint(BLUE, "note"));
                    out.push_str(&format!(": {}\n", n.text));
                    snippet(&mut out, map, s, "", width, BLUE, &p);
                }
                None => {
                    out.push_str(&p.paint(BLUE, "note"));
                    out.push_str(&format!(": {}\n", n.text));
                }
            }
        }
        if let Some(h) = &self.help {
            out.push_str(&p.paint(GREEN, "help"));
            out.push_str(&format!(": {h}\n"));
        }
        out
    }
}

/// Renders a list of diagnostics separated by blank lines, in source order.
pub fn render_all(diags: &[Diagnostic], map: &SourceMap, color: bool) -> String {
    let mut sorted: Vec<&Diagnostic> = diags.iter().collect();
    sorted.sort_by_key(|d| (d.span.file, d.span.lo));
    let mut out = String::new();
    for (i, d) in sorted.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&d.render(map, color));
    }
    out
}

const RED: &str = "\x1b[1;31m";
const YELLOW: &str = "\x1b[1;33m";
const BLUE: &str = "\x1b[1;34m";
const GREEN: &str = "\x1b[1;32m";
const BOLD: &str = "\x1b[1m";

struct Paint {
    on: bool,
}

impl Paint {
    fn paint(&self, code: &str, text: &str) -> String {
        if self.on {
            format!("{code}{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
}

fn line_number_width(map: &SourceMap, span: Span) -> usize {
    let (line, _) = map.file(span.file).line_col(span.lo);
    line.to_string().len()
}

/// Draws one source line with a row of `^` under the span.
///
/// ```text
///  --> path:3:17
///   |
/// 3 |   w.out.print("hi"
///   |                   ^ expected `)`
/// ```
fn snippet(
    out: &mut String,
    map: &SourceMap,
    span: Span,
    label: &str,
    width: usize,
    mark_color: &str,
    p: &Paint,
) {
    let file = map.file(span.file);
    let (line, col) = file.line_col(span.lo);
    let pad = " ".repeat(width);
    let bar = p.paint(BLUE, "|");

    out.push_str(&format!(
        "{pad}{} {}:{line}:{col}\n",
        p.paint(BLUE, "-->"),
        file.path
    ));
    out.push_str(&format!("{pad} {bar}\n"));

    // Tabs are drawn as single spaces so the marks line up with the text.
    let full = file.line_text(line - 1).replace('\t', " ");
    let full_chars = full.chars().count();
    let (end_line, end_col) = file.line_col(span.hi);
    // Underline to the end of the span, or the end of the line if the span
    // runs on to later lines. An empty span still gets one mark.
    let end = if end_line == line {
        end_col
    } else {
        full_chars + 1
    };
    let mut marks = end.saturating_sub(col).max(1);

    // A very long line is cut down to a window around the marked spot.
    let mut text = full;
    let mut col = col;
    if full_chars > MAX_LINE {
        let start = col - 1;
        let from = start.saturating_sub(WINDOW_BEFORE);
        let to = (from + MAX_LINE).min(full_chars.max(start + 1));
        let prefix = if from > 0 { "..." } else { "" };
        let suffix = if to < full_chars { "..." } else { "" };
        let shown: String = text.chars().skip(from).take(to - from).collect();
        text = format!("{prefix}{shown}{suffix}");
        marks = marks.min(to - start).max(1);
        col = start - from + prefix.len() + 1;
    }

    let number = p.paint(BLUE, &format!("{line:>width$}"));
    out.push_str(&format!("{number} {bar} {text}\n").replace(" \n", "\n"));

    let mut under = format!("{}{}", " ".repeat(col - 1), "^".repeat(marks));
    if !label.is_empty() {
        under.push(' ');
        under.push_str(label);
    }
    out.push_str(&format!("{pad} {bar} {}\n", p.paint(mark_color, &under)));
}

/// Source lines longer than this are shown in part.
const MAX_LINE: usize = 120;
/// How much of a long line is shown before the marked column.
const WINDOW_BEFORE: usize = 60;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SourceMap;

    #[test]
    fn renders_primary_note_and_help() {
        let mut map = SourceMap::new();
        let file = map.add("demo.tarn", "fn main() {\n  let x = (1 + 2\n}\n");
        let open = Span::new(file, 22, 23);
        let at = Span::new(file, 28, 28);
        let d = Diagnostic::error(at, "expected `)`")
            .label("the expression ends here")
            .note_at(open, "the `(` is here")
            .help("add `)`");
        let text = d.render(&map, false);
        let expected = "\
error: expected `)`
 --> demo.tarn:2:17
  |
2 |   let x = (1 + 2
  |                 ^ the expression ends here
note: the `(` is here
 --> demo.tarn:2:11
  |
2 |   let x = (1 + 2
  |           ^
help: add `)`
";
        assert_eq!(text, expected);
    }

    #[test]
    fn multi_line_span_is_underlined_to_end_of_line() {
        let mut map = SourceMap::new();
        let file = map.add("m.tarn", "ab {\n  c\n}\n");
        let d = Diagnostic::error(Span::new(file, 3, 10), "block").label("here");
        let text = d.render(&map, false);
        assert!(text.contains("1 | ab {\n  |    ^ here\n"), "{text}");
    }

    #[test]
    fn long_lines_are_shown_in_part() {
        let mut map = SourceMap::new();
        let line = format!("let x = {}oops{}", "a".repeat(300), "b".repeat(300));
        let file = map.add("long.tarn", line);
        let d = Diagnostic::error(Span::new(file, 308, 312), "here").label("this");
        let text = d.render(&map, false);
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows[1], " --> long.tarn:1:309");
        assert!(
            rows[3].starts_with("1 | ...aaaa") && rows[3].ends_with("bbb..."),
            "{text}"
        );
        assert!(rows[3].chars().count() < 140, "{text}");
        // The marks sit exactly under `oops`.
        let at = rows[3].find("oops").expect("oops is visible");
        assert_eq!(&rows[4][at..at + 4], "^^^^", "{text}");
        assert!(rows[4].ends_with("^^^^ this"), "{text}");
    }
}
