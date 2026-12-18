//! Channel mode strings: which letters an [`crate::Action::Mode`] may carry and which of them take an argument.
//!
//! [`parse_channel_modes`] walks a mode string such as `"+o-v+l"` with a cursor over its arguments, following IRCu's
//! rules: `o v b e` always take an argument, `k` takes one when adding and consumes one when removing if present, `l`
//! takes one only when adding, and the boolean modes ([`CHANNEL_FLAGS`]) take none. It is pure: a backend maps the
//! items to its own mode changes, and a module can look at what a mode change does (who `-o` removes, say) before it
//! submits it.

/// The boolean channel modes, which take no argument.
pub const CHANNEL_FLAGS: &str = "imntsprDRcCuMZ";

/// One letter of a parsed channel mode string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeItem {
    /// `true` when adding (`+`), `false` when removing (`-`).
    pub on: bool,
    /// The mode letter.
    pub letter: char,
    /// The argument it consumed, if any.
    pub arg: Option<String>,
}

/// Parses `modes` (`"+o-v"`) and its `args` (`["nick1", "nick2"]`) into one [`ModeItem`] per letter, each with the
/// argument it consumes. A string starts in adding mode. Every error (an unknown letter, a missing argument,
/// arguments left over) refuses the whole string.
pub fn parse_channel_modes(modes: &str, args: &[String]) -> Result<Vec<ModeItem>, String> {
    let mut out = Vec::new();
    let mut args = args.iter();
    let mut on = true;
    for letter in modes.chars() {
        let arg = match letter {
            '+' | '-' => {
                on = letter == '+';
                continue;
            }
            'o' | 'v' | 'b' | 'e' => Some(required(&mut args, letter)?),
            'k' if on => Some(required(&mut args, letter)?),
            'k' => args.next().cloned(),
            'l' if on => Some(required(&mut args, letter)?),
            'l' => None,
            c if CHANNEL_FLAGS.contains(c) => None,
            other => return Err(format!("unknown channel mode {other:?}")),
        };
        out.push(ModeItem { on, letter, arg });
    }
    if args.next().is_some() {
        return Err("too many mode arguments".into());
    }
    Ok(out)
}

/// The next argument, which mode `letter` needs.
fn required<'a>(
    args: &mut impl Iterator<Item = &'a String>,
    letter: char,
) -> Result<String, String> {
    args.next()
        .cloned()
        .ok_or_else(|| format!("mode {letter} needs an argument"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    fn item(on: bool, letter: char, arg: Option<&str>) -> ModeItem {
        ModeItem {
            on,
            letter,
            arg: arg.map(str::to_owned),
        }
    }

    #[test]
    fn arguments_are_consumed_in_order() {
        let items = parse_channel_modes(
            "+o-v+b+k+l-ntR+e",
            &args(&["alice", "bob", "*!*@h", "key", "10", "*!*@x"]),
        )
        .unwrap();
        assert_eq!(
            items,
            [
                item(true, 'o', Some("alice")),
                item(false, 'v', Some("bob")),
                item(true, 'b', Some("*!*@h")),
                item(true, 'k', Some("key")),
                item(true, 'l', Some("10")),
                item(false, 'n', None),
                item(false, 't', None),
                item(false, 'R', None),
                item(true, 'e', Some("*!*@x")),
            ]
        );
    }

    #[test]
    fn removals_take_optional_or_no_arguments() {
        assert_eq!(
            parse_channel_modes("-lk", &[]).unwrap(),
            [item(false, 'l', None), item(false, 'k', None)]
        );
        assert_eq!(
            parse_channel_modes("-k", &args(&["old"])).unwrap(),
            [item(false, 'k', Some("old"))]
        );
        // Without a sign the string adds.
        assert_eq!(
            parse_channel_modes("m", &[]).unwrap(),
            [item(true, 'm', None)]
        );
    }

    #[test]
    fn errors_refuse_the_whole_string() {
        assert_eq!(
            parse_channel_modes("+o", &[]).unwrap_err(),
            "mode o needs an argument"
        );
        assert_eq!(
            parse_channel_modes("+l", &[]).unwrap_err(),
            "mode l needs an argument"
        );
        assert_eq!(
            parse_channel_modes("+q", &[]).unwrap_err(),
            "unknown channel mode 'q'"
        );
        assert_eq!(
            parse_channel_modes("+m", &args(&["x"])).unwrap_err(),
            "too many mode arguments"
        );
    }
}
