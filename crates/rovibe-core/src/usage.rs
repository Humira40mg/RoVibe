//! What sessions cost: tokens read from Claude Code's transcripts (each answer carries its `usage`)
//! and time from the agents' start and last activity, per session and per mission.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

use crate::paths::Paths;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// New input tokens (not read from the cache).
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Answers of the model.
    pub answers: u64,
    /// Seconds the sessions ran (start to last activity).
    pub seconds: u64,
}

impl Usage {
    /// Tokens that count against a budget: everything but cache reads, which cost a tenth.
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_write + self.cache_read / 10
    }

    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.answers += o.answers;
        self.seconds += o.seconds;
    }
}

/// Tokens of a Claude Code transcript. Claude Code writes one line per content block of an answer,
/// each with the answer's usage: an answer is counted once, by its message id.
pub fn of_transcript(jsonl: &str) -> Usage {
    let mut u = Usage::default();
    let mut seen: HashSet<String> = HashSet::new();
    for line in jsonl.lines() {
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let m = &v["message"];
        let usage = &m["usage"];
        if !usage.is_object() {
            continue;
        }
        if let Some(id) = m["id"].as_str() {
            if !seen.insert(id.to_string()) {
                continue;
            }
        }
        let n = |k: &str| usage[k].as_u64().unwrap_or(0);
        u.input += n("input_tokens");
        u.output += n("output_tokens");
        u.cache_read += n("cache_read_input_tokens");
        u.cache_write += n("cache_creation_input_tokens");
        u.answers += 1;
    }
    u
}

/// Parsed transcripts, by path and size: a transcript only grows.
static CACHE: Mutex<Option<HashMap<PathBuf, (u64, Usage)>>> = Mutex::new(None);

fn of_file(p: &Path) -> Option<Usage> {
    let len = std::fs::metadata(p).ok()?.len();
    {
        let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((l, u)) = c.as_ref().and_then(|m| m.get(p)) {
            if *l == len {
                return Some(*u);
            }
        }
    }
    let u = of_transcript(&std::fs::read_to_string(p).ok()?);
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.get_or_insert_with(HashMap::new)
        .insert(p.to_path_buf(), (len, u));
    Some(u)
}

/// One agent's session: tokens from its transcript (when a hook gave its path), time from the agent.
pub fn of_agent(paths: &Paths, a: &crate::agents::Agent) -> Usage {
    let mut u = crate::agents::transcript_path(paths, a.id)
        .and_then(|p| of_file(&p))
        .unwrap_or_default();
    if let Some(s) = a.started_at {
        let end = a.ended_at.or(a.updated_at).unwrap_or(s);
        u.seconds = end.saturating_sub(s).max(0) as u64;
    }
    u
}

/// Every session of an employee's mission.
pub fn of_mission(
    paths: &Paths,
    agents: &[crate::agents::Agent],
    employee: &str,
    mission: &str,
) -> Usage {
    let mut u = Usage::default();
    for a in agents.iter().filter(|a| {
        a.employee.as_deref() == Some(employee) && a.mission.as_deref() == Some(mission)
    }) {
        u.add(&of_agent(paths, a));
    }
    u
}

/// "12 min · 1.4 M tokens".
pub fn short(u: &Usage) -> String {
    let t = u.tokens();
    let n = if t >= 1_000_000 {
        format!("{:.1} M", t as f64 / 1e6)
    } else if t >= 1_000 {
        format!("{} k", t / 1_000)
    } else {
        t.to_string()
    };
    let tokens = crate::tr!("{n} tokens", n);
    let m = u.seconds / 60;
    let time = if m >= 60 {
        format!("{} h {:02}", m / 60, m % 60)
    } else {
        format!("{m} min")
    };
    format!("{time} · {tokens}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_answer_once() {
        let t = r#"{"type":"user","message":{"role":"user","content":"hi"}}
{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":1000,"cache_creation_input_tokens":200}}}
{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":1000,"cache_creation_input_tokens":200}}}
{"type":"assistant","message":{"id":"m2","usage":{"input_tokens":3,"output_tokens":7}}}
not json "usage"
"#;
        let u = of_transcript(t);
        assert_eq!(
            (u.input, u.output, u.cache_read, u.cache_write, u.answers),
            (13, 12, 1000, 200, 2)
        );
        assert_eq!(u.tokens(), 13 + 12 + 200 + 100);
        let mut x = u;
        x.seconds = 3720;
        assert_eq!(short(&x), "1 h 02 · 325 tokens");
        x.input = 2_000_000;
        assert_eq!(short(&x), "1 h 02 · 2.0 M tokens");
    }
}
