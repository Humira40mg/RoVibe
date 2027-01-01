//! Every text of the window and of the Discord bot wrapped in `tr!` / `tr_noop!` / `i18n::tr` (and every question and
//! document heading of the game design interview) has a translation in each catalog of `rovibe-core/i18n/`, and no catalog keeps texts
//! that are gone from the code.

use std::collections::BTreeSet;
use std::path::Path;

use rovibe_core::i18n::{LANGUAGES, catalog};

/// The value of the Rust string literal starting at `s` (just after its opening quote), and the
/// length read.
fn literal(s: &str) -> (String, usize) {
    let mut out = String::new();
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        match c {
            '"' => return (out, i + 1),
            '\\' => {
                let (_, e) = it.next().expect("escape");
                match e {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '0' => out.push('\0'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    'u' => {
                        let mut hex = String::new();
                        for (_, h) in it.by_ref() {
                            match h {
                                '{' => {}
                                '}' => break,
                                h => hex.push(h),
                            }
                        }
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                    }
                    '\n' => {
                        while matches!(it.peek(), Some((_, w)) if w.is_whitespace()) {
                            it.next();
                        }
                    }
                    e => panic!("unknown escape \\{e}"),
                }
            }
            c => out.push(c),
        }
    }
    panic!("unterminated string");
}

/// Texts passed to the translation macros in a Rust file (its test module left out).
fn texts_of(src: &str, out: &mut BTreeSet<String>) {
    let src = src.split("#[cfg(test)]").next().unwrap_or(src);
    for pat in ["tr!(", "tr_noop!(", "tr("] {
        let mut from = 0;
        while let Some(i) = src[from..].find(pat) {
            let at = from + i;
            from = at + pat.len();
            let before = src[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let line_start = src[..at].rfind('\n').map_or(0, |n| n + 1);
            if src[line_start..at].contains("//") {
                continue;
            }
            let mut rest = src[from..].trim_start();
            // gdd::tr(lang, "…")
            if let Some(r) = rest.strip_prefix("lang") {
                rest = r.trim_start().strip_prefix(',').unwrap_or(r).trim_start();
            }
            if let Some(lit) = rest.strip_prefix('"') {
                out.insert(literal(lit).0);
            }
        }
    }
}

/// The `.rs` files of a folder and its subfolders (`stats_page/feedback_view.rs`).
fn rust_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut v = vec![];
    for p in std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
    {
        if p.is_dir() {
            v.extend(rust_files(&p));
        } else if p.extension().is_some_and(|e| e == "rs") {
            v.push(p);
        }
    }
    v.sort();
    v
}

fn all_texts() -> BTreeSet<String> {
    let gtk = Path::new(env!("CARGO_MANIFEST_DIR"));
    let core = gtk.join("../rovibe-core");
    let mut texts = BTreeSet::new();
    for f in rust_files(&gtk.join("src"))
        .into_iter()
        .chain(rust_files(&core.join("src")))
        .chain(rust_files(&gtk.join("../rovibe-cli/src")))
    {
        texts_of(&std::fs::read_to_string(&f).unwrap(), &mut texts);
    }
    for s in rovibe_core::gdd::sections() {
        texts.insert(s.title.clone());
        texts.insert(s.intro.clone());
        for q in &s.questions {
            texts.insert(q.text.clone());
            texts.insert(q.help.clone());
        }
    }
    texts
}

#[test]
fn the_extractor_reads_literals() {
    let mut t = BTreeSet::new();
    texts_of(
        "let a = tr!(\"One\");\n// tr!(\"Comment\")\nb(tr!(\n    \"Two \\\n     lines {n}\", n));\nx.str!(\"No\");",
        &mut t,
    );
    assert_eq!(
        t.into_iter().collect::<Vec<_>>(),
        vec!["One".to_string(), "Two lines {n}".to_string()]
    );
}

#[test]
fn every_text_is_translated() {
    let texts = all_texts();
    assert!(texts.len() > 500, "found only {} texts", texts.len());
    let mut problems = vec![];
    for l in LANGUAGES.iter().filter(|l| l.code != "en") {
        let c = catalog(l.code);
        for t in &texts {
            if c.get(t).is_none_or(|v| v.trim().is_empty()) {
                problems.push(format!("{}: no translation for {t:?}", l.code));
            }
        }
        for k in c.keys() {
            if !texts.contains(k) {
                problems.push(format!("{}: {k:?} is not in the code any more", l.code));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} problem(s):\n{}",
        problems.len(),
        problems.join("\n")
    );
}
