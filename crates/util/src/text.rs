//! Text helpers for reply lines: control-character sanitising, formatting-code stripping, splitting over-long lines,
//! wrapping item lists and aligning columns.

/// Replaces C0 control characters (CR, LF, NUL, …) with a space, keeping the IRC formatting codes bold `\x02`, colour
/// `\x03`, reset `\x0f`, reverse `\x16`, italic `\x1d` and underline `\x1f`. Apply it to every untrusted string a reply
/// prints, so a stray control byte cannot break a reply line.
pub fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\x02' | '\x03' | '\x0f' | '\x16' | '\x1d' | '\x1f' => c,
            c if c < ' ' => ' ',
            c => c,
        })
        .collect()
}

/// `s` without IRC formatting codes: bold `\x02`, colour `\x03` with its `fg[,bg]` numbers (one or two digits each),
/// reset `\x0f`, reverse `\x16`, italic `\x1d`, underline `\x1f`, monospace `\x11` and strikethrough `\x1e`. The
/// text between them is kept. Use it on untrusted text a reply echoes, so it cannot restyle the reply around it.
pub fn strip_format(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    // Consumes up to two ASCII digits; returns whether it took any.
    fn digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
        let mut took = false;
        for _ in 0..2 {
            if chars.next_if(char::is_ascii_digit).is_none() {
                break;
            }
            took = true;
        }
        took
    }
    while let Some(c) = chars.next() {
        match c {
            '\x02' | '\x0f' | '\x16' | '\x1d' | '\x1f' | '\x11' | '\x1e' => {}
            '\x03' => {
                // A background needs a foreground before it, and a digit after the comma.
                if digits(&mut chars) {
                    let mut ahead = chars.clone();
                    if ahead.next() == Some(',') && ahead.peek().is_some_and(char::is_ascii_digit) {
                        chars.next();
                        digits(&mut chars);
                    }
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Longest reply line, in bytes, before [`split_lines`] breaks it.
pub const LINE_MAX: usize = 400;

/// Continuation prefix of the lines after the first of a split line.
const CONTINUATION: &str = "  ";

/// `line` as lines of at most `max` bytes: broken at the last space that fits (the space dropped), each line after the
/// first led by two spaces. A run without a space that fits is broken at the last char boundary that does. A line
/// that fits is returned as is.
pub fn split_line(line: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    let mut prefix = "";
    // Never less than one char of payload per line, so a tiny `max` still ends.
    while prefix.len() + rest.len() > max {
        let room = max.saturating_sub(prefix.len());
        let mut cut = room;
        while cut > 0 && !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let (head, tail) = match rest[..cut].rfind(' ') {
            Some(sp) if sp > 0 => (&rest[..sp], &rest[sp + 1..]),
            _ => {
                let cut = if cut == 0 {
                    rest.chars().next().map_or(rest.len(), char::len_utf8)
                } else {
                    cut
                };
                (&rest[..cut], &rest[cut..])
            }
        };
        out.push(format!("{prefix}{head}"));
        rest = tail;
        prefix = CONTINUATION;
    }
    out.push(format!("{prefix}{rest}"));
    out
}

/// Every line of `lines` put through [`split_line`] with [`LINE_MAX`].
pub fn split_lines(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .flat_map(|l| split_line(&l, LINE_MAX))
        .collect()
}

/// `first` then the items, space-separated, starting a new line led by `cont` whenever the next item would take the
/// line past `max` bytes. An item too long for even a fresh line gets a line of its own.
pub fn wrap(first: &str, cont: &str, items: &[String], max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = first.to_owned();
    let mut empty = true;
    for item in items {
        if !empty && line.len() + 1 + item.len() > max {
            lines.push(std::mem::replace(&mut line, cont.to_owned()));
        }
        line.push(' ');
        line.push_str(item);
        empty = false;
    }
    lines.push(line);
    lines
}

/// `rows` as left-aligned columns: each cell padded to the widest cell of its column (counted in chars), cells
/// separated by two spaces. Rows may have different lengths; no line has trailing spaces.
pub fn columns(rows: &[Vec<String>]) -> Vec<String> {
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            let w = cell.chars().count();
            match widths.get_mut(i) {
                Some(max) => *max = (*max).max(w),
                None => widths.push(w),
            }
        }
    }
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (i, (cell, width)) in row.iter().zip(&widths).enumerate() {
                if i > 0 {
                    line.push_str("  ");
                }
                line.push_str(cell);
                let pad = width.saturating_sub(cell.chars().count());
                line.extend(std::iter::repeat_n(' ', pad));
            }
            line.truncate(line.trim_end_matches(' ').len());
            line
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|&c| c.to_owned()).collect()
    }

    #[test]
    fn sanitize_replaces_controls_but_keeps_formatting() {
        assert_eq!(sanitize("a\r\nb\0c\x01d\x7fe"), "a  b c d\x7fe");
        assert_eq!(
            sanitize("\x02b\x03c\x0fo\x16r\x1di\x1fu\t"),
            "\x02b\x03c\x0fo\x16r\x1di\x1fu "
        );
        assert_eq!(sanitize("plain ünïcode"), "plain ünïcode");
    }

    #[test]
    fn strip_format_removes_every_formatting_code() {
        assert_eq!(
            strip_format("\x02b\x0fo\x16r\x1di\x1fu\x11m\x1es"),
            "boriums"
        );
        assert_eq!(strip_format("plain ünïcode"), "plain ünïcode");
        assert_eq!(strip_format(""), "");
    }

    #[test]
    fn strip_format_removes_colour_numbers() {
        assert_eq!(strip_format("\x034red\x03 off"), "red off");
        assert_eq!(strip_format("\x0304,12both"), "both");
        assert_eq!(strip_format("\x031,2x"), "x");
        // At most two digits each; a third is text.
        assert_eq!(strip_format("\x03123"), "3");
        assert_eq!(strip_format("\x0312,345"), "5");
        // A comma without a background digit is text.
        assert_eq!(strip_format("\x034,x"), ",x");
        assert_eq!(strip_format("\x03,4"), ",4");
        assert_eq!(strip_format("end\x03"), "end");
        // Other control characters are left to `sanitize`.
        assert_eq!(strip_format("a\tb"), "a\tb");
    }

    #[test]
    fn short_line_is_kept() {
        assert_eq!(split_line("a b c", 5), vec!["a b c"]);
        assert_eq!(split_line("", 5), vec![""]);
    }

    #[test]
    fn long_line_splits_at_spaces_with_continuation() {
        assert_eq!(
            split_line("aaa bbb ccc ddd", 8),
            vec!["aaa bbb", "  ccc", "  ddd"]
        );
        assert_eq!(split_line("aaaa bbbbb", 8), vec!["aaaa", "  bbbbb"]);
    }

    #[test]
    fn spaceless_run_is_cut_at_a_char_boundary() {
        assert_eq!(
            split_line("abcdefghij", 4),
            vec!["abcd", "  ef", "  gh", "  ij"]
        );
        // `é` is two bytes: the cut moves back to the boundary before it.
        assert_eq!(split_line("abcé", 4), vec!["abc", "  é"]);
    }

    #[test]
    fn over_long_reply_line_splits_under_400_bytes() {
        let words: Vec<String> = (0..100).map(|i| format!("word{i:03}")).collect();
        let line = words.join(" ");
        let lines = split_lines(vec![line.clone(), "short".to_owned()]);
        assert!(lines.len() > 2, "{lines:?}");
        assert!(lines.iter().all(|l| l.len() <= LINE_MAX));
        assert!(
            lines[1..lines.len() - 1]
                .iter()
                .all(|l| l.starts_with("  "))
        );
        assert_eq!(lines.last().unwrap(), "short");
        let rejoined: Vec<&str> = lines[..lines.len() - 1]
            .iter()
            .map(|l| l.trim_start())
            .collect();
        assert_eq!(rejoined.join(" "), line);
    }

    #[test]
    fn wrap_fills_lines_up_to_max() {
        let items: Vec<String> = ["aaa", "bbb", "ccc"].map(str::to_owned).to_vec();
        assert_eq!(wrap("F:", "C:", &items, 10), vec!["F: aaa bbb", "C: ccc"]);
        assert_eq!(wrap("F:", "C:", &[], 10), vec!["F:"]);
    }

    #[test]
    fn wrap_gives_an_over_long_item_its_own_line() {
        let items: Vec<String> = ["a", "bbbbbbbbbbbb", "c"].map(str::to_owned).to_vec();
        assert_eq!(
            wrap("F:", "C:", &items, 6),
            vec!["F: a", "C: bbbbbbbbbbbb", "C: c"]
        );
    }

    #[test]
    fn columns_align_ragged_rows_without_trailing_spaces() {
        let rows = vec![
            row(&["NAME", "LEVEL", "NOTE"]),
            row(&["alice", "1"]),
            row(&["b", "1000", "x"]),
            row(&["ünï", "", "z"]),
            row(&[]),
        ];
        assert_eq!(
            columns(&rows),
            vec![
                "NAME   LEVEL  NOTE",
                "alice  1",
                "b      1000   x",
                "ünï           z",
                "",
            ]
        );
    }

    #[test]
    fn columns_of_nothing_is_empty() {
        assert!(columns(&[]).is_empty());
        assert_eq!(columns(&[row(&["only"])]), vec!["only"]);
    }
}
