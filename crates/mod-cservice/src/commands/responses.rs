//! RustWorld's own response ids for the texts the phase 6 commands hard-code in English in GNUWorld (U4h, the user's
//! decision of 2026-12-28): SUSPEND's and UNSUSPEND's, MODINFO's TOTP texts and the potato and ego lines, ADDCOMMENT's,
//! "Error updating channel status." and `dbErrorMessage`; and MODINFO TOTP OFF's refusal when `enable_totp` is off
//! (U4e), which GNUWorld does not have.
//!
//! Each is looked up in the recipient's language like GNUWorld's own responses ([`Cservice::own_response`]), then in
//! English, and its [`Response::text`] (GNUWorld's English) is the default, so English output is GNUWorld's whether
//! or not the rows are there. The ids follow the enforcement notices' (1001-1006, [`crate::channel::responses`]):
//! GNUWorld's `responses.h` ends at 234 (then 9998 and 9999), as do its `doc/cservice.translations.sql` and the web's
//! translation migrations. `docs/mod/cservice-responses.sql` ([`english_rows_script`]) adds the English rows.

use crate::Cservice;
use crate::store::texts::ENGLISH;

/// A response of RustWorld's own: its id in `translations` and GNUWorld's English text, the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response {
    /// `translations.response_id`.
    pub id: i32,
    /// GNUWorld's English text (a printf format as the translations are).
    pub text: &'static str,
}

/// The global SUSPEND of a user suspended already (SUSPENDCommand.cc 103-104).
pub const ALREADY_GLOBALLY_SUSPENDED: Response = Response {
    id: 1007,
    text: "%s is already suspended, you could always try execution?",
};
/// The global SUSPEND, to the sender (SUSPENDCommand.cc 112-114).
pub const GLOBALLY_SUSPENDED: Response = Response {
    id: 1008,
    text: "%s has been globally suspended and will have level 0 access in all channels until unsuspended.",
};
/// The global SUSPEND, to each of the target's sessions (SUSPENDCommand.cc 137).
pub const ACCOUNT_GLOBALLY_SUSPENDED: Response = Response {
    id: 1009,
    text: "Your user account has been globally suspended.",
};
/// The global UNSUSPEND of a user not suspended (UNSUSPENDCommand.cc 85).
pub const GLOBAL_NOT_SUSPENDED: Response = Response {
    id: 1010,
    text: "%s isn't suspended.",
};
/// The global UNSUSPEND, to the sender (UNSUSPENDCommand.cc 93).
pub const GLOBALLY_UNSUSPENDED: Response = Response {
    id: 1011,
    text: "%s has been unsuspended.",
};
/// The global UNSUSPEND, the target's note (UNSUSPENDCommand.cc 96-97).
pub const ACCOUNT_GLOBALLY_UNSUSPENDED: Response = Response {
    id: 1012,
    text: "Your user account's global suspension has been cancelled.",
};
/// UNSUSPEND of a suspension set at a level above the sender's access (UNSUSPENDCommand.cc 177-179; SUSPEND's cancel
/// form had it too, SUSPENDCommand.cc 243-245).
pub const HIGHER_SUSPEND_LEVEL: Response = Response {
    id: 1013,
    text: "Cannot unsuspend a user that was suspended at a higher level than your own access.",
};
/// UNSUSPEND of a target at or above the sender's access (UNSUSPENDCommand.cc 166-168).
pub const UNSUSPEND_ACCESS_HIGHER: Response = Response {
    id: 1014,
    text: "Cannot unsuspend a user with equal or higher access than your own.",
};
/// The channel UNSUSPEND of an unknown target (UNSUSPENDCommand.cc 139).
pub const UNSUSPEND_UNKNOWN_USER: Response = Response {
    id: 1015,
    text: "I don't know who %s is",
};
/// MODINFO TOTP of an unknown user (MODINFOCommand.cc 83).
pub const TOTP_CANT_FIND: Response = Response {
    id: 1016,
    text: "I can't find %s anywhere",
};
/// MODINFO TOTP of the sender itself (MODINFOCommand.cc 87).
pub const TOTP_NOT_OWN: Response = Response {
    id: 1017,
    text: "Sorry, you can not disable your own TOTP setting",
};
/// MODINFO TOTP OFF of a user without TOTP (MODINFOCommand.cc 102).
pub const TOTP_ALREADY_DISABLED: Response = Response {
    id: 1018,
    text: "TOTP Authentication already disabled for %s",
};
/// MODINFO TOTP OFF whose write failed (MODINFOCommand.cc 96).
pub const TOTP_DISABLE_FAILED: Response = Response {
    id: 1019,
    text: "Failed to disable totp for %s",
};
/// MODINFO TOTP OFF done (MODINFOCommand.cc 99).
pub const TOTP_DISABLED: Response = Response {
    id: 1020,
    text: "TOTP Authentication disabled for %s",
};
/// MODINFO TOTP ON (MODINFOCommand.cc 105).
pub const TOTP_CANT_ENABLE: Response = Response {
    id: 1021,
    text: "Cannot enable TOTP for other users",
};
/// MODINFO TOTP with another option (MODINFOCommand.cc 108).
pub const TOTP_UNKNOWN_OPTION: Response = Response {
    id: 1022,
    text: "Unknown option %s , valid option is OFF",
};
/// MODINFO INVITE on `*` (MODINFOCommand.cc 159-160).
pub const POTATOES: Response = Response {
    id: 1023,
    text: "It is a mistake to think you can solve any major problems just with potatoes.",
};
/// MODINFO AUTOMODE on `*` (MODINFOCommand.cc 316-317).
pub const EGO: Response = Response {
    id: 1024,
    text: "If there's anything more important than my ego around, I want it caught and shot now.",
};
/// ADDCOMMENT with no comment (ADDCOMMENTCommand.cc 67).
pub const COMMENT_BLANKED: Response = Response {
    id: 1025,
    text: "Comment Blanked for %s.",
};
/// ADDCOMMENT with a comment (ADDCOMMENTCommand.cc 69).
pub const COMMENT_ADDED: Response = Response {
    id: 1026,
    text: "Done. Added comment to %s",
};
/// A failed commit of UNSUSPEND's cancellation (UNSUSPENDCommand.cc 198).
pub const UPDATE_FAILED: Response = Response {
    id: 1027,
    text: "Error updating channel status.",
};
/// `dbErrorMessage`'s notice (cservice.cc 5959-5960).
pub const DB_ERROR: Response = Response {
    id: 1028,
    text: "An error occured while performing this action, the database may be unavailable. Please try again later.",
};
/// MODINFO TOTP OFF with `enable_totp` off (U4e): RustWorld's text, GNUWorld has none (its other TOTP texts, SET TOTP's,
/// are commented out).
pub const TOTP_NOT_ENABLED: Response = Response {
    id: 1029,
    text: "TOTP Authentication is not enabled",
};

/// Every response of this module, by id.
pub const ALL: [Response; 23] = [
    ALREADY_GLOBALLY_SUSPENDED,
    GLOBALLY_SUSPENDED,
    ACCOUNT_GLOBALLY_SUSPENDED,
    GLOBAL_NOT_SUSPENDED,
    GLOBALLY_UNSUSPENDED,
    ACCOUNT_GLOBALLY_UNSUSPENDED,
    HIGHER_SUSPEND_LEVEL,
    UNSUSPEND_ACCESS_HIGHER,
    UNSUSPEND_UNKNOWN_USER,
    TOTP_CANT_FIND,
    TOTP_NOT_OWN,
    TOTP_ALREADY_DISABLED,
    TOTP_DISABLE_FAILED,
    TOTP_DISABLED,
    TOTP_CANT_ENABLE,
    TOTP_UNKNOWN_OPTION,
    POTATOES,
    EGO,
    COMMENT_BLANKED,
    COMMENT_ADDED,
    UPDATE_FAILED,
    DB_ERROR,
    TOTP_NOT_ENABLED,
];

impl Cservice {
    /// Response `r` in `language` (`None`: English), else in English, else its English text (`getResponse` with
    /// GNUWorld's text as the default).
    pub fn own_response(&self, language: Option<i32>, r: Response) -> String {
        self.texts().response(language, r.id, r.text)
    }
}

/// `docs/mod/cservice-responses.sql`: the English rows of [`ALL`], each inserted unless a row of its id is there.
pub fn english_rows_script() -> String {
    let rows: Vec<String> = ALL
        .iter()
        .map(|r| {
            format!(
                "    ({ENGLISH}, {}, '{}', extract(epoch FROM now())::int4, 0)",
                r.id,
                r.text.replace('\'', "''")
            )
        })
        .collect();
    format!(
        "-- mod.cservice: the English rows of RustWorld's own response ids {}-{} (docs/mod/cservice.md, \"Response ids\n\
         -- of RustWorld's own\"). Generated from crates/mod-cservice/src/commands/responses.rs; a test checks that they\n\
         -- agree. Optional: without them X shows the same English texts. A row already there (a translator's) is kept.\n\
         -- Run with GNUWorld's schema on the search path:\n\
         --   psql -v ON_ERROR_STOP=1 -f cservice-responses.sql <database>\n\
         -- X reads them when it loads its translations (at its start).\n\
         BEGIN;\n\
         INSERT INTO translations (language_id, response_id, text, last_updated, deleted) VALUES\n\
         {}\n\
         ON CONFLICT (language_id, response_id) DO NOTHING;\n\
         COMMIT;\n",
        ALL[0].id,
        ALL[ALL.len() - 1].id,
        rows.join(",\n")
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
