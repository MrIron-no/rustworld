//! The texts GNUWorld keeps in its database, held in memory: `variables` (`loadConfigData`, cservice.cc 6914-6931),
//! `languages` and `translations` (`loadTranslationTable`, 2106-2135) and `help` (`loadHelpTable`, 2049-2058), read
//! with GNUWorld's own queries and looked up as GNUWorld does ([`Texts::response`], [`Texts::help`],
//! [`Texts::variable`]). [`Texts::load`] is the one function that (re)reads them, for the load and for REHASH.
//!
//! As GNUWorld's `std::map::insert`, the first row of a key wins; a NULL reads as GNUWorld's `GetValue` gives it, an
//! empty text (or 0 through `atoi`).
//!
//! # Encoding
//!
//! GNUWorld reads and sends its texts as bytes, whatever they are. A GNUWorld database is often `SQL_ASCII` holding
//! Latin-1 (what `doc/cservice.help.sql` gives when loaded without a client encoding), which a UTF-8 read refuses. So
//! every text column is read as the database's own bytes (`convert_to(<column>, server_encoding)`, no conversion)
//! and decoded as UTF-8 where it is valid, else as Latin-1 ([`decode`]). X sends the texts as UTF-8.

use std::collections::BTreeMap;

use sqlx::{PgPool, Row};

/// GNUWorld's English, `languages.id` 1: the default language and the fallback (cservice.cc 2067, 2088).
pub const ENGLISH: i32 = 1;

/// The text `getResponse` gives when neither the user's language, English nor the caller has one (cservice.cc
/// 2097-2098).
pub const NO_RESPONSE: &str =
    "Unable to retrieve response. Please contact a cservice administrator.";

/// A language: `languages.id` and `languages.name`, by `languages.code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    /// `languages.id`.
    pub id: i32,
    /// `languages.name`.
    pub name: String,
}

/// The texts in memory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Texts {
    /// `variables` by `var_name`, uppercased: GNUWorld's `configTable` compares names without case
    /// (`noCaseCompare`, cservice.h 187).
    variables: BTreeMap<String, String>,
    /// `languages` by `code` (GNUWorld's `languageTable`, cservice.h 712).
    languages: BTreeMap<String, Language>,
    /// `translations` by (language, response) (`translationTable`, cservice.h 716).
    translations: BTreeMap<(i32, i32), String>,
    /// `help` by (language, topic) (`helpTable`, cservice.h 727); the topic as stored.
    help: BTreeMap<(i32, String), String>,
}

/// GNUWorld's `atoi`: optional leading whitespace and sign, then digits; anything else ends it, none gives 0.
/// Out of range it saturates as glibc's `strtol` does: `i64::MAX` above, `i64::MIN` below (so a caller that
/// narrows to `int` as `(int)strtol(...)` gets -1 and 0).
pub fn atoi(s: &str) -> i64 {
    let s = s.trim_start();
    let (negative, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let mut n: i64 = 0;
    for b in digits.bytes().take_while(u8::is_ascii_digit) {
        let d = i64::from(b - b'0');
        n = if negative {
            n.saturating_mul(10).saturating_sub(d)
        } else {
            n.saturating_mul(10).saturating_add(d)
        };
    }
    n
}

/// `bytes` as text: UTF-8 where valid, else each byte as Latin-1.
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|b| char::from(*b)).collect(),
    }
}

/// A text column read as bytes, NULL read as empty (libpq's `GetValue`).
fn text(row: &sqlx::postgres::PgRow, i: usize) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<Vec<u8>>, _>(i)?
        .map(|b| decode(&b))
        .unwrap_or_default())
}

/// The SQL that reads the text column `$c` as the database's bytes.
macro_rules! raw {
    ($c:literal) => {
        concat!("convert_to(", $c, ", current_setting('server_encoding'))")
    };
}

/// An integer column, NULL read as 0 (`atoi` of an empty value).
fn int(row: &sqlx::postgres::PgRow, i: usize) -> Result<i32, sqlx::Error> {
    Ok(row.try_get::<Option<i32>, _>(i)?.unwrap_or(0))
}

impl Texts {
    /// No texts.
    pub const fn empty() -> Texts {
        Texts {
            variables: BTreeMap::new(),
            languages: BTreeMap::new(),
            translations: BTreeMap::new(),
            help: BTreeMap::new(),
        }
    }

    /// Reads the four tables with GNUWorld's queries, each text column as bytes (see the module documentation).
    pub async fn load(pool: &PgPool) -> Result<Texts, sqlx::Error> {
        let mut texts = Texts::default();
        for row in sqlx::query(concat!(
            "SELECT ",
            raw!("var_name"),
            ",",
            raw!("contents"),
            " FROM variables"
        ))
        .fetch_all(pool)
        .await?
        {
            let name = text(&row, 0)?.to_ascii_uppercase();
            texts.variables.entry(name).or_insert(text(&row, 1)?);
        }
        for row in sqlx::query(concat!(
            "SELECT id,",
            raw!("code"),
            ",",
            raw!("name"),
            " FROM languages"
        ))
        .fetch_all(pool)
        .await?
        {
            let language = Language {
                id: int(&row, 0)?,
                name: text(&row, 2)?,
            };
            texts.languages.entry(text(&row, 1)?).or_insert(language);
        }
        for row in sqlx::query(concat!(
            "SELECT language_id,response_id,",
            raw!("text"),
            " FROM translations"
        ))
        .fetch_all(pool)
        .await?
        {
            let key = (int(&row, 0)?, int(&row, 1)?);
            texts.translations.entry(key).or_insert(text(&row, 2)?);
        }
        for row in sqlx::query(concat!(
            "SELECT language_id,",
            raw!("topic"),
            ",",
            raw!("contents"),
            " FROM help"
        ))
        .fetch_all(pool)
        .await?
        {
            let key = (int(&row, 0)?, text(&row, 1)?);
            texts.help.entry(key).or_insert(text(&row, 2)?);
        }
        Ok(texts)
    }

    /// How many variables, languages, translations and help texts are loaded.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        (
            self.variables.len(),
            self.languages.len(),
            self.translations.len(),
            self.help.len(),
        )
    }

    /// A `variables` value by name, any case (`getConfigVar`, cservice.cc 6901-6909); `None` where GNUWorld gives
    /// its empty `ConfigData`.
    pub fn variable(&self, name: &str) -> Option<&str> {
        self.variables
            .get(&name.to_ascii_uppercase())
            .map(String::as_str)
    }

    /// A `variables` value as GNUWorld's `asInt()`: `atoi` of the text, 0 when there is none.
    pub fn variable_int(&self, name: &str) -> i64 {
        self.variable(name).map_or(0, atoi)
    }

    /// The code of the first language (in code order) whose id is `id`, as INFO looks it up (CHANINFOCommand.cc
    /// 127-133).
    pub fn language_code(&self, id: i32) -> Option<&str> {
        self.languages
            .iter()
            .find(|(_, l)| l.id == id)
            .map(|(code, _)| code.as_str())
    }

    /// Every variable and its value, by name (upper case), as `STATUS *` lists them (cservice.cc 6885-6892, S7).
    pub fn variables(&self) -> impl Iterator<Item = (&str, &str)> {
        self.variables.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// The language with `code`, as stored (GNUWorld's `languageTable` is case-sensitive).
    pub fn language(&self, code: &str) -> Option<&Language> {
        self.languages.get(code)
    }

    /// GNUWorld's `getResponse` (cservice.cc 2064-2101): response `id` in `language` (the user's; `None` for a
    /// client not logged in, English), else in English, else `default` when it is not empty, else [`NO_RESPONSE`].
    /// The text is a printf template the caller fills ([`fill`]).
    pub fn response(&self, language: Option<i32>, id: i32, default: &str) -> String {
        let lang = language.unwrap_or(ENGLISH);
        if let Some(t) = self.translations.get(&(lang, id)) {
            return t.clone();
        }
        if lang != ENGLISH
            && let Some(t) = self.translations.get(&(ENGLISH, id))
        {
            return t.clone();
        }
        if !default.is_empty() {
            return default.to_owned();
        }
        NO_RESPONSE.to_owned()
    }

    /// GNUWorld's `getHelpMessage` (cservice.cc 2021-2044): the help of `topic` (as given; HELP uppercases it) in
    /// `language` (`None`: English), else of `SET <topic>` (for a SET option asked without SET), else the same two in
    /// English; empty when there is none.
    ///
    /// GNUWorld's English fallback asks for the changed topic, `SET <topic>` (and so `SET SET <topic>`), never
    /// `<topic>` itself; this asks for `<topic>`, as the fallback means (specs/cservice-deviations.md, P2).
    pub fn help(&self, language: Option<i32>, topic: &str) -> String {
        let lang = language.unwrap_or(ENGLISH);
        if let Some(h) = self.help.get(&(lang, topic.to_owned())) {
            return h.clone();
        }
        if let Some(h) = self.help.get(&(lang, format!("SET {topic}"))) {
            return h.clone();
        }
        if lang != ENGLISH {
            return self.help(None, topic);
        }
        String::new()
    }
}

/// An argument of a printf template.
#[derive(Debug, Clone, Copy)]
pub enum Arg<'a> {
    /// For `%s`.
    Str(&'a str),
    /// For `%d`, `%i` and `%u`.
    Int(i64),
    /// For `%f` and `%.<n>f`.
    Float(f64),
}

/// `template` with its conversions (`%s`, `%d`, `%i`, `%u`, `%f`, `%.<n>f`, `%%`) replaced by `args` in order, as
/// GNUWorld's printf-style `Notice` fills a response. A conversion without an argument, or of another kind, is left
/// as written.
pub fn fill(template: &str, args: &[Arg<'_>]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut args = args.iter();
    let mut rest = template;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let spec = &rest[at + 1..];
        if let Some(after) = spec.strip_prefix('%') {
            out.push('%');
            rest = after;
            continue;
        }
        let precision_len = spec
            .strip_prefix('.')
            .map_or(0, |p| 1 + p.bytes().take_while(u8::is_ascii_digit).count());
        let Some(conv) = spec[precision_len..].chars().next() else {
            out.push('%');
            rest = spec;
            continue;
        };
        let written = &rest[at..at + 1 + precision_len + conv.len_utf8()];
        let filled = match (conv, args.clone().next()) {
            ('s', Some(Arg::Str(s))) => Some((*s).to_owned()),
            ('s', Some(Arg::Int(n))) => Some(n.to_string()),
            ('d' | 'i' | 'u', Some(Arg::Int(n))) => Some(n.to_string()),
            ('f', Some(Arg::Float(x))) => {
                let digits = spec
                    .get(1..precision_len)
                    .filter(|d| !d.is_empty())
                    .map_or(6, |d| usize::try_from(atoi(d)).unwrap_or(6));
                Some(format!("{x:.digits$}"))
            }
            _ => None,
        };
        match filled {
            Some(f) => {
                args.next();
                out.push_str(&f);
            }
            None => out.push_str(written),
        }
        rest = &rest[at + written.len()..];
    }
    out.push_str(rest);
    out
}
