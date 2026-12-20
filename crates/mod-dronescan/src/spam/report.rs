//! A rule's fire: its actions resolved (GNUWorld's `fireRuleActions`, `dronescan.cc` 3300-3352) and the `[S]` line
//! (`buildSpamReportLine` and `sanitizeSpamTextForReport`, `dronescan.cc` 3196-3283).

use rand::RngExt;
use rand::rngs::StdRng;

use super::graph::RuleNode;

/// The most bytes of trigger text the `[S]` line shows (`dronescan.cc` 3197).
pub const REPORT_TEXT_MAX: usize = 200;

/// One action resolved from a rule's binding (GNUWorld's `ResolvedSpamAction`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Resolved {
    /// `GLINE` or `KILL`: the binding's type.
    pub action_type: String,
    /// The reason.
    pub reason: String,
    /// The G-line's length in seconds.
    pub duration: i64,
    /// Seconds to wait, jitter included.
    pub delay: i64,
    /// Whether a G-line's reason starts with `AUTO `.
    pub prefix_auto: bool,
}

/// Resolves the enabled actions of `rule`, in binding order (`dronescan.cc` 3310-3352): the binding's reason, else
/// the action's, else `Spam detected`; the binding's duration, else the action's, else 3600; the binding's delay,
/// else the action's, at least 0, plus a draw in `[rand_min, rand_max]` (swapped when the wrong way round) when the
/// action has both.
pub fn resolve(rule: &RuleNode, rng: &mut StdRng) -> Vec<Resolved> {
    rule.actions
        .iter()
        .filter(|b| b.action.enabled)
        .map(|b| {
            let (ra, act) = (&b.binding, &b.action);
            let reason = ra
                .action_reason_override
                .clone()
                .filter(|r| !r.is_empty())
                .or_else(|| act.reason.clone())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "Spam detected".to_owned());
            let duration = ra
                .action_duration_override
                .filter(|d| *d >= 0)
                .or(act.duration)
                .filter(|d| *d >= 0)
                .map_or(3600, i64::from);
            let mut delay = i64::from(
                ra.delay_override
                    .filter(|d| *d >= 0)
                    .unwrap_or(act.delay)
                    .max(0),
            );
            if let (Some(lo), Some(hi)) = (
                act.rand_min.filter(|v| *v >= 0),
                act.rand_max.filter(|v| *v >= 0),
            ) {
                let (lo, hi) = if hi < lo { (hi, lo) } else { (lo, hi) };
                delay += i64::from(rng.random_range(lo..=hi));
            }
            Resolved {
                action_type: ra.action_type.clone(),
                reason,
                duration,
                delay,
                prefix_auto: act.prefix_auto,
            }
        })
        .collect()
}

/// Whether byte `c` is shown as a space: a control byte, DEL or a C1 byte (`dronescan.cc` 3201).
fn blanked(c: u8) -> bool {
    c < 0x20 || c == 0x7f || (0x80..=0x9f).contains(&c)
}

/// GNUWorld's `sanitizeSpamTextForLog` (`dronescan.cc` 3213-3221): control bytes as spaces, uncut. Text is UTF-8
/// here: a control character is blanked whole, and the C1 range is that of the characters U+0080 to U+009F.
pub fn sanitize_for_log(text: &str) -> String {
    text.chars()
        .map(|c| {
            if (c as u32) < 0x100 && blanked(c as u8) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// GNUWorld's `sanitizeSpamTextForReport` (`dronescan.cc` 3196-3207): [`sanitize_for_log`], then cut after
/// [`REPORT_TEXT_MAX`] bytes (back to a character boundary) with `...` when the text was longer.
pub fn sanitize_for_report(text: &str) -> String {
    let clean = sanitize_for_log(text);
    if text.len() <= REPORT_TEXT_MAX {
        return clean;
    }
    let mut end = REPORT_TEXT_MAX.min(clean.len());
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = clean.get(..end).unwrap_or_default().to_owned();
    out.push_str("...");
    out
}

/// What the `[S]` line says about a fire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportFields<'a> {
    /// The rule's name.
    pub rule: &'a str,
    /// The actor's nick.
    pub nick: &'a str,
    /// Its ident.
    pub user: &'a str,
    /// Its host.
    pub host: &'a str,
    /// Its address text.
    pub ip: &'a str,
    /// The channels shown (`(no channel)` when empty).
    pub channels: &'a str,
    /// The nick of the client that saw the text.
    pub detected_by: &'a str,
}

/// GNUWorld's `buildSpamReportLine` (`dronescan.cc` 3260-3283):
/// `[S] <rule>: <nick>!<user>@<host> <ip> in <channels> by <detector> -> <actions>[ - "<text>"]`, the actions comma
/// separated, a G-line with its length, each with `(now)` or `(in Ns)`; `report only` without actions; no text part
/// for an empty text. `text` is used as given (already sanitised).
pub fn report_line(f: &ReportFields<'_>, text: &str, resolved: &[Resolved]) -> String {
    let channels = if f.channels.is_empty() {
        "(no channel)"
    } else {
        f.channels
    };
    let mut line = format!(
        "[S] {}: {}!{}@{} {} in {channels} by {} -> ",
        f.rule, f.nick, f.user, f.host, f.ip, f.detected_by
    );
    if resolved.is_empty() {
        line.push_str("report only");
    } else {
        let parts: Vec<String> = resolved
            .iter()
            .map(|r| {
                let mut part = r.action_type.clone();
                if r.action_type == "GLINE" {
                    part.push_str(&format!(" {}s", r.duration));
                }
                if r.delay <= 0 {
                    part.push_str(" (now)");
                } else {
                    part.push_str(&format!(" (in {}s)", r.delay));
                }
                part
            })
            .collect();
        line.push_str(&parts.join(", "));
    }
    if !text.is_empty() {
        line.push_str(&format!(" - \"{text}\""));
    }
    line
}
