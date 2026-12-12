//! The game design interview (docs/GDD.md): a guided form, led by an AI game designer, that ends in a
//! complete game design document in the game's docs folder, where its agents read it.
//!
//! The questions are fixed (`templates/gdd/questions.toml`) so that nothing is forgotten; the AI fills
//! the gaps around them: it proposes options for a question, drafts a whole section from what it knows,
//! reviews answers (vague, incoherent or risky ones, with a better proposal) and adds follow-up
//! questions. The user decides: an answer counts only once the user confirmed it, and the document is
//! written only when every question has a confirmed answer.
//!
//! The AI is Claude Code in print mode (`claude -p`), one stateless call per request with everything
//! answered so far; no tools, no MCP servers. Answers are saved in `{docs}/.rovibe-gdd/interview.json`
//! (hidden: agents do not get the raw interview, only the document).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::games::Game;
use crate::paths::Paths;
use crate::util::now;

/// Folder of the interview inside the docs folder (hidden: never listed, never given to agents).
pub const STATE_DIR: &str = ".rovibe-gdd";
/// The document's usual name in the docs folder.
pub const OUTPUT: &str = "GDD.md";

// ---------------------------------------------------------------------------------------------
// Questions

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub text_fr: String,
    pub help: String,
    pub help_fr: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub title_fr: String,
    pub intro: String,
    pub intro_fr: String,
    #[serde(rename = "question")]
    pub questions: Vec<Question>,
}

#[derive(Deserialize)]
struct Bank {
    section: Vec<Section>,
}

/// Every section of the interview, in order.
pub fn sections() -> &'static [Section] {
    static BANK: OnceLock<Vec<Section>> = OnceLock::new();
    BANK.get_or_init(|| {
        toml::from_str::<Bank>(include_str!("../templates/gdd/questions.toml"))
            .expect("templates/gdd/questions.toml is valid")
            .section
    })
}

pub fn section(id: &str) -> Option<&'static Section> {
    sections().iter().find(|s| s.id == id)
}

pub fn question(id: &str) -> Option<(&'static Section, &'static Question)> {
    sections()
        .iter()
        .find_map(|s| s.questions.iter().find(|q| q.id == id).map(|q| (s, q)))
}

/// `fr` or `en`.
pub fn lang(cfg: &Config) -> &'static str {
    let pick = |s: &str| -> Option<&'static str> {
        let s = s.trim().to_lowercase();
        if s.starts_with("fr") {
            Some("fr")
        } else if s.starts_with("en") {
            Some("en")
        } else {
            None
        }
    };
    pick(&cfg.gdd.language)
        .or_else(|| pick(&cfg.voice.language))
        .or_else(|| {
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.is_empty())
                .and_then(|v| pick(&v))
        })
        .unwrap_or("en")
}

/// One of two texts, by language.
pub fn tr<'a>(lang: &str, en: &'a str, fr: &'a str) -> &'a str {
    if lang == "fr" { fr } else { en }
}

impl Section {
    pub fn title(&self, lang: &str) -> &str {
        tr(lang, &self.title, &self.title_fr)
    }
    pub fn intro(&self, lang: &str) -> &str {
        tr(lang, &self.intro, &self.intro_fr)
    }
}

impl Question {
    pub fn text(&self, lang: &str) -> &str {
        tr(lang, &self.text, &self.text_fr)
    }
    pub fn help(&self, lang: &str) -> &str {
        tr(lang, &self.help, &self.help_fr)
    }
}

fn language_name(lang: &str) -> &'static str {
    tr(lang, "English", "French")
}

// ---------------------------------------------------------------------------------------------
// The saved interview

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Answer {
    pub text: String,
    /// The user accepted it. Typed or dictated answers are confirmed as they are written; answers the
    /// AI wrote wait for the user's ✓.
    pub confirmed: bool,
    /// Written by the AI (a draft or a chosen proposal), maybe edited since.
    pub by_ai: bool,
    pub at: i64,
}

impl Answer {
    pub fn is_done(&self) -> bool {
        self.confirmed && !self.text.trim().is_empty()
    }
}

/// A question the AI added after reading the answers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FollowUp {
    pub id: String,
    pub section: String,
    pub text: String,
    /// Why the AI asks.
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ReviewItem {
    /// The question it is about (a question or follow-up id); none: the section as a whole.
    pub question: Option<String>,
    /// `ok`, `vague`, `incoherent`, `risky` or `missing`.
    pub level: String,
    pub comment: String,
    /// A better answer the user can take as is.
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Review {
    pub at: i64,
    pub summary: String,
    pub items: Vec<ReviewItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Interview {
    /// Answers by question (or follow-up) id.
    pub answers: BTreeMap<String, Answer>,
    pub followups: Vec<FollowUp>,
    /// Last review by section id; `all` is the review of the whole design.
    pub reviews: BTreeMap<String, Review>,
    /// The game's words and what each means (kept by the AI's reviews; one word per thing).
    pub glossary: BTreeMap<String, String>,
    /// The document written last, relative to the docs folder.
    pub output: Option<String>,
    pub written_at: Option<i64>,
    pub updated_at: i64,
}

/// Where the interview is saved, inside a docs folder.
pub fn file_in(docs: &Path) -> PathBuf {
    docs.join(STATE_DIR).join("interview.json")
}

pub fn file(cfg: &Config, g: &Game) -> anyhow::Result<PathBuf> {
    Ok(file_in(&crate::docs::dir(cfg, g)?))
}

pub fn load_in(docs: &Path) -> anyhow::Result<Interview> {
    let f = file_in(docs);
    match std::fs::read_to_string(&f) {
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("reading {}", f.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Interview::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", f.display())),
    }
}

pub fn load(cfg: &Config, g: &Game) -> anyhow::Result<Interview> {
    load_in(&crate::docs::dir(cfg, g)?)
}

pub fn save_in(docs: &Path, iv: &Interview) -> anyhow::Result<()> {
    let f = file_in(docs);
    std::fs::create_dir_all(f.parent().expect("a parent"))
        .with_context(|| format!("creating {}", docs.display()))?;
    crate::util::write_atomic(&f, serde_json::to_string_pretty(iv)?.as_bytes())
        .with_context(|| format!("writing {}", f.display()))
}

pub fn save(cfg: &Config, g: &Game, iv: &Interview) -> anyhow::Result<()> {
    save_in(&crate::docs::dir(cfg, g)?, iv)
}

/// The questions of a section, fixed ones first, then the AI's follow-ups: (id, text, help).
pub fn questions_of<'a>(
    iv: &'a Interview,
    s: &'a Section,
    lang: &str,
) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = s
        .questions
        .iter()
        .map(|q| {
            (
                q.id.clone(),
                q.text(lang).to_string(),
                q.help(lang).to_string(),
            )
        })
        .collect();
    out.extend(
        iv.followups
            .iter()
            .filter(|f| f.section == s.id)
            .map(|f| (f.id.clone(), f.text.clone(), f.why.clone())),
    );
    out
}

impl Interview {
    pub fn answer(&self, id: &str) -> Option<&Answer> {
        self.answers.get(id)
    }

    pub fn text(&self, id: &str) -> &str {
        self.answers.get(id).map(|a| a.text.as_str()).unwrap_or("")
    }

    /// The user's own text (typed, dictated, or an AI text they edited and kept).
    pub fn set_user(&mut self, id: &str, text: &str) {
        let a = self.answers.entry(id.to_string()).or_default();
        if a.text == text {
            return;
        }
        a.text = text.to_string();
        a.confirmed = !text.trim().is_empty();
        a.at = now();
        self.updated_at = a.at;
    }

    /// A text the AI wrote: waits for the user's ✓ unless the user picked it (`chosen`).
    pub fn set_ai(&mut self, id: &str, text: &str, chosen: bool) {
        let a = self.answers.entry(id.to_string()).or_default();
        a.text = text.trim().to_string();
        a.by_ai = true;
        a.confirmed = chosen && !a.text.is_empty();
        a.at = now();
        self.updated_at = a.at;
    }

    pub fn confirm(&mut self, id: &str, yes: bool) {
        if let Some(a) = self.answers.get_mut(id) {
            a.confirmed = yes && !a.text.trim().is_empty();
            a.at = now();
            self.updated_at = a.at;
        }
    }

    /// (done, total) for a section.
    pub fn progress_of(&self, s: &Section) -> (usize, usize) {
        let ids = questions_of(self, s, "en");
        let done = ids
            .iter()
            .filter(|(id, _, _)| self.answers.get(id).is_some_and(Answer::is_done))
            .count();
        (done, ids.len())
    }

    /// (done, total) for the whole interview.
    pub fn progress(&self) -> (usize, usize) {
        sections().iter().fold((0, 0), |(d, t), s| {
            let (a, b) = self.progress_of(s);
            (d + a, t + b)
        })
    }

    /// Questions without a confirmed answer: (section id, question id).
    pub fn missing(&self) -> Vec<(String, String)> {
        let mut out = vec![];
        for s in sections() {
            for (id, _, _) in questions_of(self, s, "en") {
                if !self.answers.get(&id).is_some_and(Answer::is_done) {
                    out.push((s.id.clone(), id));
                }
            }
        }
        out
    }

    fn next_followup_id(&self, section: &str) -> String {
        (1..)
            .map(|n| format!("{section}.ai{n}"))
            .find(|id| !self.followups.iter().any(|f| f.id == *id))
            .expect("a free id")
    }

    pub fn add_followup(&mut self, section: &str, text: &str, why: &str) -> Option<String> {
        let text = text.trim();
        if text.is_empty()
            || section_id_ok(section).is_none()
            || self
                .followups
                .iter()
                .any(|f| f.section == section && f.text.trim().eq_ignore_ascii_case(text))
        {
            return None;
        }
        let id = self.next_followup_id(section);
        self.followups.push(FollowUp {
            id: id.clone(),
            section: section.to_string(),
            text: text.to_string(),
            why: why.trim().to_string(),
        });
        self.updated_at = now();
        Some(id)
    }

    /// Removes a follow-up question the user does not want (fixed questions cannot be removed).
    pub fn remove_followup(&mut self, id: &str) -> bool {
        let before = self.followups.len();
        self.followups.retain(|f| f.id != id);
        self.answers.remove(id);
        self.updated_at = now();
        before != self.followups.len()
    }

    /// Takes in a review: its items, follow-up questions and glossary.
    pub fn apply_review(&mut self, key: &str, r: ParsedReview) -> Vec<String> {
        let mut added = vec![];
        for f in &r.followups {
            let sec = if key == "all" {
                f.section.as_deref().unwrap_or("")
            } else {
                key
            };
            if let Some(id) = self.add_followup(sec, &f.text, &f.why) {
                added.push(id);
            }
        }
        for (k, v) in r.glossary {
            if !k.trim().is_empty() && !v.trim().is_empty() {
                self.glossary
                    .insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        self.reviews.insert(
            key.to_string(),
            Review {
                at: now(),
                summary: r.summary,
                items: r.items,
            },
        );
        self.updated_at = now();
        added
    }

    /// The review comments about one question, newest review first (section review, then global).
    pub fn comments_for(&self, section: &str, id: &str) -> Vec<&ReviewItem> {
        [section, "all"]
            .iter()
            .filter_map(|k| self.reviews.get(*k))
            .flat_map(|r| r.items.iter())
            .filter(|i| i.question.as_deref() == Some(id) && i.level != "ok")
            .collect()
    }

    /// Drops the review comments about a question (the user answered them).
    pub fn clear_comments(&mut self, id: &str) {
        for r in self.reviews.values_mut() {
            r.items.retain(|i| i.question.as_deref() != Some(id));
        }
    }
}

fn section_id_ok(id: &str) -> Option<&'static Section> {
    section(id)
}

// ---------------------------------------------------------------------------------------------
// Prompts

/// The AI's role, appended to Claude Code's system prompt.
pub fn brief(lang: &str) -> String {
    format!(
        "You are a senior Roblox game designer leading a game design interview inside RoVibe, a control \
         room for a solo developer who builds Roblox games with AI coding agents. The developer says they \
         are not good at game design: you lead, they decide. Your job is to pull the best ideas out of \
         them and turn their game into a complete, buildable design where nothing is left vague.\n\n\
         How you work:\n\
         - The developer's answers are the source of truth for their intent. Never silently replace a \
         decision; when you think something is wrong, say so plainly and propose a better option with the \
         reason, and let them choose.\n\
         - Flag every incoherence: between two answers (e.g. a 4-player server with a 20-player raid, a \
         phone-first game with keyboard-only controls, prices that the income rate cannot pay), and \
         between an answer and the stated pillars, audience or scope.\n\
         - Be concrete: numbers, timings, names, lists, examples a player would see. Probe with concrete \
         scenarios (\"a new phone player spawns with 0 coins: what is the very first tap and what does it \
         give?\").\n\
         - Keep one word for each thing (one currency name, one name per item type) and reuse the words \
         the developer chose.\n\
         - Know Roblox: most players are young and on phones; the first fun action must come within 10 \
         to 30 seconds with no text walls or long tutorials; social play early raises retention; Roblox's \
         recommendations favour experiences people click when shown (icon and thumbnails), play long and \
         come back to (D1, D7), so design for those; monetization must stay fair (speed and cosmetics, \
         not exclusive power over other players); anything valuable (currency, inventory, purchases, \
         damage) is decided by the server; content that runs out in two or three hours loses players; \
         a solo developer's scope must fit the time they have.\n\
         - Write in {lang_name}, in plain words, as answers the developer could have written themselves \
         (no meta talk, no \"as an AI\").\n\
         - When asked for JSON, reply with that JSON object only, nothing before or after it.",
        lang_name = language_name(lang),
    )
}

/// Everything answered so far, as Markdown, for the AI.
pub fn context(iv: &Interview, game: &str, lang: &str) -> String {
    let mut s = format!("# Game: {game}\n\n");
    for sec in sections() {
        s.push_str(&format!("## {} [{}]\n", sec.title(lang), sec.id));
        for (id, text, _) in questions_of(iv, sec, lang) {
            let a = iv.answers.get(&id);
            let ans = a.map(|a| a.text.trim()).unwrap_or("");
            let state = match a {
                _ if ans.is_empty() => " (not answered yet)",
                Some(a) if !a.confirmed => " (AI draft, not confirmed by the developer yet)",
                Some(a) if a.by_ai => " (AI proposal the developer accepted)",
                _ => "",
            };
            s.push_str(&format!("\n### [{id}] {text}\n"));
            if !ans.is_empty() {
                s.push_str(ans);
                s.push('\n');
            }
            if !state.is_empty() {
                s.push_str(&format!("_{}_\n", state.trim()));
            }
        }
        s.push('\n');
    }
    if !iv.glossary.is_empty() {
        s.push_str("## Glossary (one word per thing)\n");
        for (k, v) in &iv.glossary {
            s.push_str(&format!("- **{k}**: {v}\n"));
        }
    }
    s
}

fn question_block(iv: &Interview, id: &str, lang: &str) -> String {
    let (text, help) = question(id)
        .map(|(_, q)| (q.text(lang).to_string(), q.help(lang).to_string()))
        .or_else(|| {
            iv.followups
                .iter()
                .find(|f| f.id == id)
                .map(|f| (f.text.clone(), f.why.clone()))
        })
        .unwrap_or_default();
    format!("[{id}] {text}\n(Why it matters: {help})")
}

/// Asks for three options for one question.
pub fn prompt_options(iv: &Interview, game: &str, id: &str, lang: &str) -> String {
    let current = iv.text(id).trim();
    format!(
        "{ctx}\n---\nThe developer asks for help with this question:\n{q}\n\n{cur}\
         Propose exactly 3 distinct, strong answers that fit everything above (or that fix it, saying \
         what they fix). Each must be a complete answer they could keep as is: specific, with numbers \
         and names where useful, a few sentences or a short list. Mark the one you recommend. If an \
         answer elsewhere contradicts these options, say which in `note`.\n\n\
         Reply with JSON: {{\"options\": [{{\"title\": \"2-5 words\", \"answer\": \"the full answer\", \
         \"why\": \"one or two sentences: why it works, what it costs\"}}], \"recommended\": 0, \
         \"note\": \"\"}}",
        ctx = context(iv, game, lang),
        q = question_block(iv, id, lang),
        cur = if current.is_empty() {
            String::new()
        } else {
            format!("Their current answer:\n{current}\n\n")
        },
    )
}

/// Asks for draft answers for the unanswered questions of a section.
pub fn prompt_draft(iv: &Interview, game: &str, section_id: &str, lang: &str) -> Option<String> {
    let s = section(section_id)?;
    let todo: Vec<String> = questions_of(iv, s, lang)
        .into_iter()
        .filter(|(id, _, _)| iv.text(id).trim().is_empty())
        .map(|(id, _, _)| question_block(iv, &id, lang))
        .collect();
    if todo.is_empty() {
        return None;
    }
    Some(format!(
        "{ctx}\n---\nDraft answers for the unanswered questions of the section \"{title}\" below, from \
         everything the developer said (above all their own idea, in the first section). Stay true to \
         their idea; where they said nothing, pick the strongest option for this game and Roblox, \
         consistent with the other answers. Each answer complete and specific (numbers, names, lists), \
         ready to keep. The developer will confirm or change each one.\n\n{qs}\n\n\
         Reply with JSON: {{\"answers\": {{\"<question id>\": \"answer\"}}}}",
        ctx = context(iv, game, lang),
        title = s.title(lang),
        qs = todo.join("\n\n"),
    ))
}

/// Asks for a review of a section (`all`: the whole design, across sections).
pub fn prompt_review(iv: &Interview, game: &str, key: &str, lang: &str) -> String {
    let scope = if key == "all" {
        "the whole design, across sections: contradictions between sections, numbers that do not add up \
         (income against prices, pacing against content, server size against modes), gaps that would \
         block building the game, and anything that works against the pillars, the audience, the scope \
         or what Roblox rewards"
            .to_string()
    } else {
        let s = section(key).map(|s| s.title(lang)).unwrap_or(key);
        format!(
            "the section \"{s}\" [{key}]: each answer in it, and how it fits the rest of the design"
        )
    };
    let fu_section = if key == "all" {
        ", \"section\": \"<section id where it belongs>\""
    } else {
        ""
    };
    format!(
        "{ctx}\n---\nReview {scope}.\n\
         For every answer with a problem, give an item: level `vague` (not precise enough to build), \
         `incoherent` (contradicts another answer: name it), `risky` (likely to hurt fun, retention, \
         fairness or the solo developer's scope), or `missing` (not answered or not confirmed). In \
         `suggestion`, write a better complete answer the developer can take as is (keep their intent). \
         Do not list answers that are fine. Then add follow-up questions only for what the fixed \
         questions do not cover and the game needs (at most 5, none that repeat a question above). \
         Add to the glossary the game's own words (currencies, items, zones, modes) with one-line \
         meanings, choosing one word when several are used for the same thing.\n\n\
         Reply with JSON: {{\"summary\": \"two or three sentences: overall state and the most important \
         fix\", \"items\": [{{\"question\": \"<question id>\", \"level\": \"vague|incoherent|risky|missing\", \
         \"comment\": \"what is wrong and why\", \"suggestion\": \"better answer or empty\"}}], \
         \"follow_ups\": [{{\"question\": \"the question\", \"why\": \"why it matters for this game\"{fu_section}}}], \
         \"glossary\": {{\"word\": \"meaning\"}}}}",
        ctx = context(iv, game, lang),
    )
}

/// The parts of the document, written in parallel: (title, section ids). The first is the summary.
pub fn parts() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        ("summary", vec![]),
        (
            "vision",
            vec!["vision", "core", "first_session", "controls"],
        ),
        (
            "systems",
            vec!["mechanics", "progression", "economy", "monetization"],
        ),
        (
            "world",
            vec!["social", "world", "story", "art", "audio", "ui"],
        ),
        ("live", vec!["retention", "discovery", "tech", "scope"]),
    ]
}

/// Chapter number of a section in the document (the idea section is not a chapter).
fn chapter(section_id: &str) -> usize {
    parts()
        .iter()
        .flat_map(|(_, s)| s.iter())
        .position(|s| *s == section_id)
        .map(|i| i + 1)
        .unwrap_or(0)
}

/// Asks for one part of the document, as Markdown.
pub fn prompt_write(iv: &Interview, game: &str, part: usize, lang: &str) -> String {
    let (name, secs) = &parts()[part];
    let common = format!(
        "Write in {lang_name}. Output Markdown only: no preamble, no closing remark, no code fence around \
         it. Use the developer's words and the glossary's terms. Turn every answer into precise, \
         buildable specifications: rules, numbers, timings, lists and tables (items with stats and \
         prices, unlock order with times, currency sources and sinks per minute, game passes and \
         products with prices, zones with unlock conditions…). Leave nothing vague or \"to be \
         decided\": where an answer lacks a detail an agent needs to build it, add the detail, \
         consistent with everything else, and mark it *(AI proposal)*. Never contradict an answer the \
         developer confirmed. This document is read by AI coding agents that build the game in Roblox \
         Studio: be explicit enough that two agents would build the same thing.",
        lang_name = language_name(lang),
    );
    let body = if *name == "summary" {
        "Write the one-page summary that opens the game design document, under the heading \
         `## 0. Summary` (translate the word): pitch, genre, player fantasy, target players and \
         platforms, the three pillars, the core loop in one line, what makes it different, the first \
         30 seconds, monetization in one line, launch scope and target numbers. A short paragraph then \
         a compact table or list; at most about 400 words."
            .to_string()
    } else {
        let chapters: Vec<String> = secs
            .iter()
            .filter_map(|id| section(id))
            .map(|s| format!("`## {}. {}` [{}]", chapter(&s.id), s.title(lang), s.id))
            .collect();
        format!(
            "Write these chapters of the game design document, each under exactly the heading given \
             (subsections with `###`), from the answers of the matching sections above (and everything \
             else that bears on them):\n{}\n\nEach chapter is thorough: cover every question of its \
             section and its follow-ups, then what an agent needs to build it.",
            chapters.join("\n")
        )
    };
    format!(
        "{ctx}\n---\n{body}\n\n{common}",
        ctx = context(iv, game, lang)
    )
}

// ---------------------------------------------------------------------------------------------
// Reading the AI's answers

/// The JSON object in a reply (bare, or in a ```json fence, maybe after some words).
pub fn json_in(text: &str) -> anyhow::Result<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t)
        && v.is_object()
    {
        return Ok(v);
    }
    if let Some(i) = t.find("```") {
        let rest = &t[i + 3..];
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        if let Some(j) = rest.find("```")
            && let Ok(v) = serde_json::from_str::<Value>(rest[..j].trim())
        {
            return Ok(v);
        }
    }
    if let (Some(a), Some(b)) = (t.find('{'), t.rfind('}'))
        && a < b
        && let Ok(v) = serde_json::from_str::<Value>(&t[a..=b])
    {
        return Ok(v);
    }
    bail!(
        "the AI's answer is not the expected JSON: {}",
        t.chars().take(300).collect::<String>()
    )
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Proposal {
    pub title: String,
    pub answer: String,
    pub why: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Options {
    pub options: Vec<Proposal>,
    pub note: String,
}

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        Value::Array(a) => a
            .iter()
            .map(|x| format!("- {}", s(x)))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

pub fn parse_options(text: &str) -> anyhow::Result<Options> {
    let v = json_in(text)?;
    let rec = v["recommended"].as_u64().unwrap_or(0) as usize;
    let options: Vec<Proposal> = v["options"]
        .as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(i, o)| Proposal {
                    title: s(&o["title"]),
                    answer: s(&o["answer"]),
                    why: s(&o["why"]),
                    recommended: i == rec,
                })
                .filter(|p| !p.answer.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if options.is_empty() {
        bail!("the AI proposed nothing");
    }
    Ok(Options {
        options,
        note: s(&v["note"]),
    })
}

/// Draft answers by question id (only ids that exist and were asked).
pub fn parse_draft(text: &str, asked: &[String]) -> anyhow::Result<BTreeMap<String, String>> {
    let v = json_in(text)?;
    let src = if v["answers"].is_object() {
        &v["answers"]
    } else {
        &v
    };
    let out: BTreeMap<String, String> = src
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(k, _)| asked.contains(k))
                .map(|(k, v)| (k.clone(), s(v)))
                .filter(|(_, v)| !v.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if out.is_empty() {
        bail!("the AI drafted no answer");
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedFollowUp {
    pub text: String,
    pub why: String,
    pub section: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedReview {
    pub summary: String,
    pub items: Vec<ReviewItem>,
    pub followups: Vec<ParsedFollowUp>,
    pub glossary: BTreeMap<String, String>,
}

pub fn parse_review(text: &str) -> anyhow::Result<ParsedReview> {
    let v = json_in(text)?;
    let items = v["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|i| ReviewItem {
                    question: Some(s(&i["question"])).filter(|q| !q.is_empty()),
                    level: match s(&i["level"]).to_lowercase().as_str() {
                        l @ ("vague" | "incoherent" | "risky" | "missing" | "ok") => l.to_string(),
                        _ => "vague".into(),
                    },
                    comment: s(&i["comment"]),
                    suggestion: Some(s(&i["suggestion"])).filter(|q| !q.is_empty()),
                })
                .filter(|i| !i.comment.is_empty() || i.suggestion.is_some())
                .collect()
        })
        .unwrap_or_default();
    let followups = v["follow_ups"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| ParsedFollowUp {
                    text: s(&f["question"]),
                    why: s(&f["why"]),
                    section: Some(s(&f["section"])).filter(|x| !x.is_empty()),
                })
                .filter(|f| !f.text.is_empty())
                .take(5)
                .collect()
        })
        .unwrap_or_default();
    let glossary = match &v["glossary"] {
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), s(v))).collect(),
        Value::Array(a) => a
            .iter()
            .map(|e| (s(&e["term"]), s(&e["meaning"])))
            .filter(|(k, _)| !k.is_empty())
            .collect(),
        _ => BTreeMap::new(),
    };
    Ok(ParsedReview {
        summary: s(&v["summary"]),
        items,
        followups,
        glossary,
    })
}

/// A part of the document as the AI wrote it, without a fence or chatter around it.
pub fn clean_markdown(text: &str) -> String {
    let mut t = text.trim();
    if t.starts_with("```") {
        t = t.split_once('\n').map(|x| x.1).unwrap_or("");
        t = t.trim_end().strip_suffix("```").unwrap_or(t);
    }
    // Drop anything before the first heading ("Here is the chapter:").
    if let Some(i) = t.find("## ")
        && i > 0
        && t[..i].lines().count() <= 3
        && !t[..i].contains('|')
    {
        t = &t[i..];
    }
    t.trim().to_string()
}

// ---------------------------------------------------------------------------------------------
// Calling the AI

/// Runs one `claude -p` call: `prompt` on stdin, the reply's text back.
pub fn ask(cfg: &Config, paths: &Paths, prompt: &str) -> anyhow::Result<String> {
    let lang = lang(cfg);
    let dir = paths.state_dir.join("gdd");
    std::fs::create_dir_all(&dir)?;
    let settings = json!({
        "permissions": { "deny": ["Bash", "Edit", "Write", "NotebookEdit", "WebFetch", "WebSearch", "Task"] }
    });
    let mut args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(),
        "json".into(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        r#"{"mcpServers":{}}"#.into(),
        "--settings".into(),
        settings.to_string(),
        "--append-system-prompt".into(),
        brief(lang),
    ];
    if !cfg.gdd.model.trim().is_empty() {
        args.extend(["--model".into(), cfg.gdd.model.trim().into()]);
    }
    let mut c = Command::new(crate::agents::claude_bin());
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("ROVIBE_") && k != "ROVIBE_CLAUDE" {
            c.env_remove(&k);
        }
    }
    c.args(&args)
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c
        .spawn()
        .context("starting Claude Code (`claude`): is it installed and signed in?")?;
    let mut stdin = child.stdin.take();
    let p = prompt.to_string();
    let w = std::thread::spawn(move || {
        if let Some(i) = stdin.as_mut() {
            let _ = i.write_all(p.as_bytes());
        }
    });
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = so.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = se.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let limit = Duration::from_secs(cfg.gdd.timeout_min.max(1) * 60);
    let started = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "the AI took more than {} min: stopped ([gdd] timeout_min)",
                limit.as_secs() / 60
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let _ = w.join();
    let out = out_t.join().unwrap_or_default();
    let err = err_t.join().unwrap_or_default();
    match crate::orchestrator::parse_result(&out) {
        Ok(r) if !r.is_error && !r.text.trim().is_empty() => Ok(r.text),
        Ok(r) => bail!("Claude Code answered with an error: {}", r.text.trim()),
        Err(_) if !status.success() => bail!(
            "Claude Code failed: {}",
            crate::agents::summary(if err.trim().is_empty() { &out } else { &err })
                .unwrap_or_else(|| "no message".into())
        ),
        Err(e) => Err(e),
    }
}

/// Three options for a question.
pub fn options(
    cfg: &Config,
    paths: &Paths,
    iv: &Interview,
    game: &str,
    id: &str,
) -> anyhow::Result<Options> {
    parse_options(&ask(cfg, paths, &prompt_options(iv, game, id, lang(cfg)))?)
}

/// Draft answers for a section's unanswered questions (empty when nothing is left to draft).
pub fn draft(
    cfg: &Config,
    paths: &Paths,
    iv: &Interview,
    game: &str,
    section_id: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    let lang = lang(cfg);
    let Some(prompt) = prompt_draft(iv, game, section_id, lang) else {
        return Ok(BTreeMap::new());
    };
    let asked: Vec<String> = section(section_id)
        .map(|s| {
            questions_of(iv, s, lang)
                .into_iter()
                .map(|q| q.0)
                .filter(|id| iv.text(id).trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    parse_draft(&ask(cfg, paths, &prompt)?, &asked)
}

pub fn review(
    cfg: &Config,
    paths: &Paths,
    iv: &Interview,
    game: &str,
    key: &str,
) -> anyhow::Result<ParsedReview> {
    parse_review(&ask(cfg, paths, &prompt_review(iv, game, key, lang(cfg)))?)
}

/// The document from its parts (RoVibe writes the title, the contents and the glossary).
pub fn assemble(iv: &Interview, game: &str, lang: &str, parts_md: &[String]) -> String {
    let date = crate::memory::today();
    let mut doc = format!(
        "# {game} — {title}\n\n> {note}\n\n",
        title = tr(lang, "Game design document", "Game design document (GDD)"),
        note = tr(
            lang,
            &format!(
                "Written by RoVibe on {date} from the game design interview. Change the answers \
                 (game menu › Game design document…) and write it again rather than editing it by hand: \
                 the previous version is kept in docs/.rovibe-gdd/history/."
            ),
            &format!(
                "Écrit par RoVibe le {date} à partir de l'entretien game design. Modifie les réponses \
                 (menu du jeu › Game design document…) et réécris-le plutôt que de l'éditer à la main : \
                 la version précédente est gardée dans docs/.rovibe-gdd/history/."
            ),
        ),
    );
    doc.push_str(&format!("## {}\n\n", tr(lang, "Contents", "Sommaire")));
    doc.push_str(&format!("- 0. {}\n", tr(lang, "Summary", "Résumé")));
    for (_, secs) in parts().iter().skip(1) {
        for id in secs {
            if let Some(s) = section(id) {
                doc.push_str(&format!("- {}. {}\n", chapter(id), s.title(lang)));
            }
        }
    }
    let gl = parts().iter().flat_map(|p| p.1.iter()).count() + 1;
    doc.push_str(&format!(
        "- {gl}. {}\n\n",
        tr(lang, "Glossary", "Glossaire")
    ));
    for p in parts_md {
        doc.push_str(p.trim());
        doc.push_str("\n\n");
    }
    doc.push_str(&format!(
        "## {gl}. {}\n\n",
        tr(lang, "Glossary", "Glossaire")
    ));
    if iv.glossary.is_empty() {
        doc.push_str(tr(
            lang,
            "_No game-specific words yet._\n",
            "_Pas encore de mots propres au jeu._\n",
        ));
    } else {
        for (k, v) in &iv.glossary {
            doc.push_str(&format!("- **{k}**: {v}\n"));
        }
    }
    doc
}

/// What [`write`] did.
#[derive(Debug, Clone, Serialize)]
pub struct Written {
    pub path: PathBuf,
    pub bytes: usize,
    /// The previous version, kept in the history.
    pub previous: Option<PathBuf>,
}

/// Writes the document: every part in parallel, then saves it in the docs folder (`GDD.md`, or a free
/// name if a `GDD.md` RoVibe did not write is there). Refuses while a question has no confirmed answer.
/// `progress` gets (parts done, parts in all).
pub fn write(
    cfg: &Config,
    paths: &Paths,
    g: &Game,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> anyhow::Result<Written> {
    let docs = crate::docs::dir(cfg, g)?;
    let mut iv = load_in(&docs)?;
    let missing = iv.missing();
    if !missing.is_empty() {
        bail!(
            "{} question(s) still need a confirmed answer, first: {}",
            missing.len(),
            missing
                .iter()
                .take(5)
                .map(|m| m.1.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let lang = lang(cfg);
    let n = parts().len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    progress(0, n);
    let results: Vec<anyhow::Result<String>> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..n)
            .map(|i| {
                let (iv, done) = (&iv, &done);
                sc.spawn(move || {
                    let r = ask(cfg, paths, &prompt_write(iv, &g.name, i, lang))
                        .map(|t| clean_markdown(&t));
                    let d = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    progress(d, n);
                    r
                })
            })
            .collect();
        hs.into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("a writer stopped")))
            })
            .collect()
    });
    let mut md = vec![];
    for (i, r) in results.into_iter().enumerate() {
        md.push(r.with_context(|| format!("writing part {} of {n}", i + 1))?);
    }
    let doc = assemble(&iv, &g.name, lang, &md);
    std::fs::create_dir_all(&docs)?;
    let target = match iv.output.as_deref() {
        Some(o) => docs.join(o),
        None if !docs.join(OUTPUT).exists() => docs.join(OUTPUT),
        None => crate::docs::free_name(&docs, OUTPUT),
    };
    let previous = if target.is_file() {
        let h = docs.join(STATE_DIR).join("history");
        std::fs::create_dir_all(&h)?;
        let stem = target
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "GDD".into());
        let p = h.join(format!("{stem}-{}.md", crate::util::stamp(now())));
        std::fs::copy(&target, &p)?;
        Some(p)
    } else {
        None
    };
    crate::util::write_atomic(&target, doc.as_bytes())
        .with_context(|| format!("writing {}", target.display()))?;
    iv.output = target
        .strip_prefix(&docs)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    iv.written_at = Some(now());
    save_in(&docs, &iv)?;
    Ok(Written {
        path: target,
        bytes: doc.len(),
        previous,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bank_is_complete() {
        let secs = sections();
        assert!(secs.len() >= 15);
        assert_eq!(secs[0].id, "idea");
        let mut ids = std::collections::HashSet::new();
        for s in secs {
            assert!(!s.title_fr.is_empty() && !s.intro.is_empty() && !s.intro_fr.is_empty());
            assert!(!s.questions.is_empty(), "{} has no question", s.id);
            for q in &s.questions {
                assert!(ids.insert(q.id.clone()), "duplicate id {}", q.id);
                for t in [&q.text, &q.text_fr, &q.help, &q.help_fr] {
                    assert!(!t.trim().is_empty(), "{} has an empty text", q.id);
                }
            }
        }
        // Every section but the idea is a chapter of the document, once.
        let chaptered: Vec<&str> = parts().iter().flat_map(|p| p.1.iter().copied()).collect();
        for s in secs.iter().skip(1) {
            assert_eq!(
                chaptered.iter().filter(|c| **c == s.id).count(),
                1,
                "{} is not in exactly one part",
                s.id
            );
        }
        assert!(ids.len() >= 80);
    }

    #[test]
    fn answers_count_once_confirmed() {
        let mut iv = Interview::default();
        let (_, total) = iv.progress();
        iv.set_user("vision.pitch", "A boat game");
        iv.set_ai("vision.name", "Scrap Sea", false);
        assert_eq!(iv.progress(), (1, total));
        iv.confirm("vision.name", true);
        assert_eq!(iv.progress(), (2, total));
        iv.set_user("vision.name", "");
        assert_eq!(iv.progress(), (1, total));
        assert_eq!(iv.missing().len(), total - 1);
        // Picking a proposal is a decision.
        iv.set_ai("vision.genre", "Simulator", true);
        assert!(iv.answer("vision.genre").unwrap().is_done());
    }

    #[test]
    fn followups_join_their_section() {
        let mut iv = Interview::default();
        let (_, before) = iv.progress();
        let id = iv
            .add_followup("economy", "Can coins be lost?", "Risk")
            .unwrap();
        assert_eq!(id, "economy.ai1");
        assert!(
            iv.add_followup("economy", "can coins be lost?", "dup")
                .is_none()
        );
        assert!(iv.add_followup("nope", "x", "y").is_none());
        assert_eq!(iv.progress().1, before + 1);
        assert!(iv.missing().iter().any(|m| m.1 == id));
        let s = section("economy").unwrap();
        assert_eq!(
            questions_of(&iv, s, "fr").last().unwrap().1,
            "Can coins be lost?"
        );
        assert!(iv.remove_followup(&id));
        assert_eq!(iv.progress().1, before);
    }

    #[test]
    fn reads_replies() {
        let o = parse_options(
            "Sure!\n```json\n{\"options\":[{\"title\":\"A\",\"answer\":\"x\",\"why\":\"y\"},\
             {\"title\":\"B\",\"answer\":[\"1\",\"2\"],\"why\":\"z\"}],\"recommended\":1}\n```",
        )
        .unwrap();
        assert_eq!(o.options.len(), 2);
        assert!(o.options[1].recommended && !o.options[0].recommended);
        assert_eq!(o.options[1].answer, "- 1\n- 2");

        let d = parse_draft(
            r#"{"answers":{"vision.pitch":"p","vision.name":"","bogus":"b"}}"#,
            &["vision.pitch".into(), "vision.name".into()],
        )
        .unwrap();
        assert_eq!(d.len(), 1);
        assert!(parse_draft(r#"{"answers":{}}"#, &[]).is_err());

        let r = parse_review(
            r#"{"summary":"ok","items":[{"question":"core.loop","level":"Incoherent","comment":"c","suggestion":"s"},{"question":"x","level":"weird","comment":"d","suggestion":""}],
                "follow_ups":[{"question":"Q?","why":"w","section":"economy"}],"glossary":[{"term":"Scrap","meaning":"money"}]}"#,
        )
        .unwrap();
        assert_eq!(r.items[0].level, "incoherent");
        assert_eq!(r.items[1].level, "vague");
        assert_eq!(r.items[1].suggestion, None);
        assert_eq!(r.glossary["Scrap"], "money");

        let mut iv = Interview::default();
        let added = iv.apply_review("all", r);
        assert_eq!(added, vec!["economy.ai1".to_string()]);
        assert_eq!(iv.comments_for("core", "core.loop").len(), 1);
        iv.clear_comments("core.loop");
        assert!(iv.comments_for("core", "core.loop").is_empty());
        assert!(json_in("no json here").is_err());
    }

    #[test]
    fn prompts_carry_the_answers() {
        let mut iv = Interview::default();
        iv.set_user("idea.dump", "Pirates scrapping boats");
        iv.set_ai("vision.name", "Scrap Sea", false);
        let c = context(&iv, "Boats", "fr");
        assert!(c.contains("Pirates scrapping boats"));
        assert!(c.contains("not confirmed"));
        assert!(c.contains("(not answered yet)"));
        let p = prompt_draft(&iv, "Boats", "vision", "fr").unwrap();
        let ask = p.rsplit("\n---\n").next().unwrap();
        assert!(ask.contains("[vision.pitch]") && !ask.contains("[vision.name]"));
        assert!(prompt_review(&iv, "Boats", "all", "en").contains("\"section\""));
        assert!(
            prompt_write(&iv, "Boats", 2, "en")
                .contains("`## 5. Mechanics and systems` [mechanics]")
        );
        assert!(brief("fr").contains("French"));
    }

    #[test]
    fn markdown_is_cleaned() {
        assert_eq!(clean_markdown("```markdown\n## 1. A\nx\n```"), "## 1. A\nx");
        assert_eq!(clean_markdown("Here it is:\n\n## 1. A\nx"), "## 1. A\nx");
    }

    #[test]
    fn document_has_every_chapter() {
        let mut iv = Interview::default();
        iv.glossary.insert("Scrap".into(), "the currency".into());
        let d = assemble(&iv, "Boats", "en", &["## 0. Summary\nhi".into()]);
        assert!(d.starts_with("# Boats — Game design document"));
        assert!(d.contains("- 19. Scope and plan") || d.contains("Scope and plan"));
        assert!(d.contains("**Scrap**: the currency"));
    }
}
