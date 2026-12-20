//! TOML deserialization errors without the offending value.
//!
//! serde's type errors quote the value they could not use (`invalid type: string "postgres://u:pw@db/x", expected
//! u32`), and a value put in the wrong key may be a secret: a database URL, a password, a token hash. The messages
//! here name the key and the expected type, and show only the kind of the value.

/// `e`'s message, safe to show: `key.path: message`, with any quoted value replaced by its kind (`a string`). Never
/// the error's `Display` with its input, which quotes the source line.
pub fn toml_error_message(e: &toml::de::Error) -> String {
    let message = redact(e.message());
    match keys(e) {
        Some(keys) => format!("{keys}: {message}"),
        None => message,
    }
}

/// The dotted key path `e` is about, when it has one. The error keeps its keys private; its `Display` without input
/// is the message followed by a line ``in `a.b` ``.
fn keys(e: &toml::de::Error) -> Option<String> {
    let mut bare = e.clone();
    bare.set_input(None);
    let shown = bare.to_string();
    shown
        .strip_prefix(e.message())?
        .strip_prefix("\nin `")?
        .strip_suffix("`\n")
        .map(str::to_owned)
}

/// `message` with the value of serde's `invalid type`, `invalid value` and `unknown variant` errors left out.
pub(crate) fn redact(message: &str) -> String {
    for prefix in ["invalid type: ", "invalid value: "] {
        if let Some(rest) = message.strip_prefix(prefix) {
            return match unexpected_kind(rest) {
                Some((kind, tail)) => format!("{prefix}{kind}{tail}"),
                None => format!("{prefix}(the value is not shown)"),
            };
        }
    }
    if let Some(rest) = message.strip_prefix("unknown variant `") {
        return match rest.rfind("`, expected ") {
            Some(end) => format!("unknown variant{}", &rest[end + 1..]),
            None => "unknown variant (the value is not shown)".to_owned(),
        };
    }
    message.to_owned()
}

/// Splits serde's `Unexpected` display at the start of `rest` into a kind without the value (`a string`, `an
/// integer`) and what follows it (`, expected u32`). `None` when its shape is not known.
fn unexpected_kind(rest: &str) -> Option<(String, &str)> {
    if let Some(quoted) = rest.strip_prefix("string \"") {
        // A Rust debug string: ends at the first quote not escaped by a backslash.
        let mut escaped = false;
        for (i, c) in quoted.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return Some(("a string".to_owned(), &quoted[i + 1..])),
                _ => {}
            }
        }
        return None;
    }
    // `integer `5``, `floating point `1.5``, `boolean `true``, `character `c``: a kind, then a value in backticks.
    if let Some(open) = rest.find(" `") {
        let kind = &rest[..open];
        let after = &rest[open + 2..];
        // The value of these kinds holds no `, expected `; a character may be a backtick, so skip one char first.
        let skip = after.chars().next()?.len_utf8();
        let close = after[skip..].find('`')? + skip;
        return Some((article(kind), &after[close + 1..]));
    }
    // A kind shown without a value (`sequence`, `map`, `unit value`).
    let end = rest.find(", expected ").unwrap_or(rest.len());
    Some((rest[..end].to_owned(), &rest[end..]))
}

fn article(kind: &str) -> String {
    let an = kind.starts_with(['a', 'e', 'i', 'o', 'u']);
    format!("{} {kind}", if an { "an" } else { "a" })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Pool {
        max_connections: u32,
    }

    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Outer {
        pool: Pool,
    }

    #[test]
    fn values_are_replaced_by_their_kind() {
        for (message, want) in [
            (
                r#"invalid type: string "postgres://u:S3cr3t@db/x", expected u32"#,
                "invalid type: a string, expected u32",
            ),
            (
                r#"invalid type: string "a \"quoted, expected x\" pw", expected u32"#,
                "invalid type: a string, expected u32",
            ),
            (
                "invalid type: integer `5`, expected a string",
                "invalid type: an integer, expected a string",
            ),
            (
                "invalid value: floating point `1.5`, expected u8",
                "invalid value: a floating point, expected u8",
            ),
            (
                "invalid type: boolean `true`, expected u32",
                "invalid type: a boolean, expected u32",
            ),
            (
                "invalid type: character ```, expected u32",
                "invalid type: a character, expected u32",
            ),
            (
                "invalid type: sequence, expected a string",
                "invalid type: sequence, expected a string",
            ),
            (
                "unknown variant `S3cr3t`, expected `read` or `write`",
                "unknown variant, expected `read` or `write`",
            ),
            ("missing field `url`", "missing field `url`"),
            (
                "unknown field `urll`, expected `url`",
                "unknown field `urll`, expected `url`",
            ),
            (
                r#"invalid type: string "unterminated"#,
                "invalid type: (the value is not shown)",
            ),
        ] {
            assert_eq!(redact(message), want, "{message}");
        }
    }

    #[test]
    fn a_url_in_a_numeric_key_names_the_key_and_type_only() {
        let text = "[pool]\nmax_connections = \"postgres://u:S3cr3t@db/x\"\n";
        let e = toml::from_str::<Outer>(text).unwrap_err();
        let msg = toml_error_message(&e);
        assert_eq!(
            msg,
            "pool.max_connections: invalid type: a string, expected u32"
        );

        let table: toml::Table = toml::from_str(text).unwrap();
        let e = toml::Value::Table(table).try_into::<Outer>().unwrap_err();
        let msg = toml_error_message(&e);
        assert_eq!(
            msg,
            "pool.max_connections: invalid type: a string, expected u32"
        );
    }
}
