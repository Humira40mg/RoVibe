//! The window's language: `[ui] language` in the config, English by default.
//!
//! Texts are written in English in the code and wrapped in [`tr!`](crate::tr); each other language has a
//! catalog in `i18n/<code>.toml` mapping the English text to its translation. A text missing from a
//! catalog shows in English. Values go in by name: `tr!("{n} agents running", n)` or
//! `tr!("Could not save: {e}", e = format!("{err:#}"))`; translations keep the same `{names}`.
//!
//! The command line, the MCP server and the agents' briefings stay in English: agents read them.
//! A test in the window crate checks that every wrapped text has a translation in every catalog.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::{OnceLock, RwLock};

/// A language the window can show: code (as in the config), its own name.
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    catalog: &'static str,
}

/// Every language, English first.
pub const LANGUAGES: &[Language] = &[
    Language {
        code: "en",
        name: "English",
        catalog: "",
    },
    Language {
        code: "fr",
        name: "Français",
        catalog: include_str!("../i18n/fr.toml"),
    },
    Language {
        code: "es",
        name: "Español",
        catalog: include_str!("../i18n/es.toml"),
    },
    Language {
        code: "pt",
        name: "Português (Brasil)",
        catalog: include_str!("../i18n/pt.toml"),
    },
    Language {
        code: "de",
        name: "Deutsch",
        catalog: include_str!("../i18n/de.toml"),
    },
];

/// The code of a supported language from a setting such as `fr`, `fr_FR.UTF-8`, `pt-BR` or `French`;
/// `None` when it is none of them.
pub fn normalize(s: &str) -> Option<&'static str> {
    let s = s.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    LANGUAGES
        .iter()
        .find(|l| {
            s == l.code
                || s.starts_with(&format!("{}_", l.code))
                || s.starts_with(&format!("{}-", l.code))
                || s.starts_with(&format!("{}.", l.code))
                || l.name.to_lowercase().starts_with(&s)
        })
        .map(|l| l.code)
}

fn current() -> &'static RwLock<&'static str> {
    static CUR: OnceLock<RwLock<&'static str>> = OnceLock::new();
    CUR.get_or_init(|| RwLock::new("en"))
}

/// The language texts are shown in now.
pub fn language() -> &'static str {
    *current().read().unwrap_or_else(|e| e.into_inner())
}

/// Shows texts in `lang` from now on (a code or anything [`normalize`] reads; English when unknown).
pub fn set_language(lang: &str) {
    *current().write().unwrap_or_else(|e| e.into_inner()) = normalize(lang).unwrap_or("en");
}

/// The parsed catalog of a language (English text → translation); empty for English.
pub fn catalog(code: &str) -> &'static HashMap<String, String> {
    static CATALOGS: OnceLock<HashMap<&'static str, HashMap<String, String>>> = OnceLock::new();
    static EMPTY: OnceLock<HashMap<String, String>> = OnceLock::new();
    CATALOGS
        .get_or_init(|| {
            LANGUAGES
                .iter()
                .map(|l| {
                    let map = if l.catalog.is_empty() {
                        HashMap::new()
                    } else {
                        toml::from_str(l.catalog)
                            .unwrap_or_else(|e| panic!("i18n/{}.toml is not valid: {e}", l.code))
                    };
                    (l.code, map)
                })
                .collect()
        })
        .get(code)
        .unwrap_or_else(|| EMPTY.get_or_init(HashMap::new))
}

/// `text` in `lang`, or `text` itself when the catalog has no translation.
pub fn tr_in(lang: &str, text: &str) -> String {
    match catalog(lang).get(text) {
        Some(t) if !t.is_empty() => t.clone(),
        _ => text.to_string(),
    }
}

/// `text` in the current language. Catalogs live as long as the program, so the translation does too.
pub fn tr(text: &'static str) -> &'static str {
    match catalog(language()).get(text) {
        Some(t) if !t.is_empty() => t.as_str(),
        _ => text,
    }
}

/// Replaces each `{name}` of `template` with its value; `{{` and `}}` stay literal braces.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        if tail.starts_with('{')
            && let Some(end) = tail.find('}')
            && let Some((_, v)) = values.iter().find(|(k, _)| *k == &tail[1..end])
        {
            out.push_str(&v.to_string());
            rest = &tail[end + 1..];
            continue;
        }
        out.push_str(&tail[..1]);
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// The `{name}` placeholders of a text, sorted (for the catalog checks).
pub fn placeholders(text: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut rest = text.replace("{{", "").replace("}}", "");
    while let Some(i) = rest.find('{') {
        let Some(end) = rest[i..].find('}') else {
            break;
        };
        let name = &rest[i + 1..i + end];
        if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            v.push(name.to_string());
        }
        rest = rest[i + end + 1..].to_string();
    }
    v.sort();
    v.dedup();
    v
}

/// A text of the window in the current language (see the module docs): a `&'static str`, or a
/// `String` when values are filled in.
#[macro_export]
macro_rules! tr {
    ($text:literal $(,)?) => {
        $crate::i18n::tr($text)
    };
    ($text:literal, $($name:ident $(= $value:expr)?),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::tr($text),
            &[$((stringify!($name), &$crate::__tr_value!($name $(, $value)?) as &dyn ::std::fmt::Display)),+],
        )
    };
}

/// Marks a text to translate where it cannot be translated yet (a `const`): it stays English there and
/// is translated where it is shown, with `i18n::tr`. The catalog checks find it like [`tr!`].
#[macro_export]
macro_rules! tr_noop {
    ($text:literal) => {
        $text
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __tr_value {
    ($name:ident) => {
        $name
    };
    ($name:ident, $value:expr) => {
        $value
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_parse_and_keep_placeholders() {
        for l in LANGUAGES {
            for (en, t) in catalog(l.code) {
                assert_eq!(
                    placeholders(en),
                    placeholders(t),
                    "{}: « {en} » → « {t} »",
                    l.code
                );
            }
        }
    }

    #[test]
    fn fills_names_and_braces() {
        let n = 3;
        assert_eq!(
            fill("{n} of {total} {{x}}", &[("n", &n), ("total", &"7")]),
            "3 of 7 {x}"
        );
        assert_eq!(fill("{unknown} }", &[]), "{unknown} }");
        assert_eq!(placeholders("a {b} {{c}} {d:?} {e}"), vec!["b", "e"]);
    }

    #[test]
    fn normalizes_settings() {
        assert_eq!(normalize("fr_FR.UTF-8"), Some("fr"));
        assert_eq!(normalize("pt-BR"), Some("pt"));
        assert_eq!(normalize("Deutsch"), Some("de"));
        assert_eq!(normalize("auto"), None);
        assert_eq!(normalize(""), None);
    }

    #[test]
    fn macro_fills_by_name() {
        let e = "boom";
        let s = crate::tr!("Could not save: {e} ({n})", e, n = 2 + 2);
        assert_eq!(s, "Could not save: boom (4)");
    }
}
