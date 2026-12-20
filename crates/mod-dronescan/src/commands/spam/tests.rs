//! The SPAM command's pure parts: the tokenizer and the target masks. The commands themselves are tested through
//! the module in `commands::tests::spam_*`.

use super::*;

/// libgnuworld/StringTokenizer.cc 101-170, respectQuotes: a `"` opens a run only at the start of a word; `\"` in a
/// run is a `"`, any other backslash is kept; the closing `"` is dropped and the word goes on; empty words are dropped.
#[test]
fn the_tokenizer_is_gnuworlds_with_quotes() {
    for (line, words) in [
        ("SPAM  EVENT   LIST ", vec!["SPAM", "EVENT", "LIST"]),
        (
            r#"SPAM ACTION ADD g GLINE 3600 "Spam detected" 0"#,
            vec![
                "SPAM",
                "ACTION",
                "ADD",
                "g",
                "GLINE",
                "3600",
                "Spam detected",
                "0",
            ],
        ),
        (r#"a "say \"hi\" now" b"#, vec!["a", r#"say "hi" now"#, "b"]),
        (r#"a "c:\dir" b"#, vec!["a", r"c:\dir", "b"]),
        (r#"a b"c d"#, vec!["a", r#"b"c"#, "d"]),
        (r#"a "b c"d e"#, vec!["a", "b cd", "e"]),
        (r#"a "" b"#, vec!["a", "b"]),
        (r#"a "unclosed run"#, vec!["a", "unclosed run"]),
        (r#"a "x\""#, vec!["a", r#"x""#]),
        ("", vec![]),
    ] {
        assert_eq!(tokenize(line), words, "{line:?}");
    }
}

/// SPAMCommand.cc 309-344: names in any case, `chan` and `ctcp` as aliases, empty names skipped; an unknown name or
/// no bit is no mask.
#[test]
fn targets_parse_as_gnuworlds() {
    for (text, mask) in [
        ("chan_priv,privmsg", Some(3)),
        ("all", Some(255)),
        ("chan", Some(5)),
        ("ctcp", Some(192)),
        ("CHAN,,Quit", Some(21)),
        (
            "part,notice,ctcp_priv,ctcp_chan,chan_not",
            Some(8 | 32 | 64 | 128 | 4),
        ),
        ("chan,bogus", None),
        ("", None),
        (",", None),
    ] {
        assert_eq!(parse_target(text), mask, "{text:?}");
    }
}

/// SPAMCommand.cc 347-392: `all` for every bit, else GNUWorld's order (chan_priv, chan_not, privmsg, notice, part,
/// quit, ctcp_priv, ctcp_chan), `(none)` for no bit.
#[test]
fn targets_print_as_gnuworlds() {
    for (mask, text) in [
        (255, "all"),
        (5, "chan_priv,chan_not"),
        (3, "chan_priv,privmsg"),
        (31, "chan_priv,chan_not,privmsg,part,quit"),
        (32 | 64 | 128, "notice,ctcp_priv,ctcp_chan"),
        (0, "(none)"),
        (256, "(none)"),
        (511, "all"),
    ] {
        assert_eq!(target_string(mask), text, "{mask}");
    }
}
