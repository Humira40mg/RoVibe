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

/// What one tool put in the conversation: its calls and the size of its answers. An answer stays in
/// the conversation, so it is sent again (from the cache) with every later turn of the session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ToolCost {
    pub name: String,
    pub calls: u64,
    /// Estimated tokens of its answers: text by length (about 4 characters a token), pictures by size.
    pub tokens: u64,
}

/// Tokens of a picture: about one per 28 × 28 pixels; 1,600 when its size cannot be read.
fn image_tokens(base64: &str) -> u64 {
    use base64::Engine;
    let head: String = base64.chars().take(65_536).collect();
    let head = &head[..head.len() / 4 * 4];
    let Ok(b) = base64::engine::general_purpose::STANDARD.decode(head) else {
        return 1_600;
    };
    let dims = if b.starts_with(b"\x89PNG") && b.len() >= 24 {
        let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
        let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
        Some((w, h))
    } else if b.starts_with(&[0xFF, 0xD8]) {
        jpeg_size(&b)
    } else {
        None
    };
    match dims {
        Some((w, h)) if w > 0 && h > 0 => (w.div_ceil(28) as u64) * (h.div_ceil(28) as u64),
        _ => 1_600,
    }
}

fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if matches!(m, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
            let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

fn result_tokens(c: &serde_json::Value) -> u64 {
    match c {
        serde_json::Value::String(s) => (s.chars().count() as u64).div_ceil(4),
        serde_json::Value::Array(a) => a
            .iter()
            .map(|b| match b["type"].as_str() {
                Some("image") => image_tokens(b["source"]["data"].as_str().unwrap_or("")),
                Some("text") => result_tokens(&b["text"]),
                _ => 0,
            })
            .sum(),
        _ => 0,
    }
}

/// The tools of a transcript, by name: each call (`tool_use`) and the size of its answer (`tool_result`).
pub fn tools_of_transcript(jsonl: &str) -> Vec<ToolCost> {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut by: HashMap<String, ToolCost> = HashMap::new();
    for line in jsonl.lines() {
        if !line.contains("\"tool_use\"") && !line.contains("\"tool_result\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(blocks) = v["message"]["content"].as_array() else {
            continue;
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("tool_use") => {
                    let (Some(id), Some(name)) = (b["id"].as_str(), b["name"].as_str()) else {
                        continue;
                    };
                    if names.insert(id.to_string(), name.to_string()).is_none() {
                        let t = by.entry(name.to_string()).or_default();
                        t.name = name.to_string();
                        t.calls += 1;
                    }
                }
                Some("tool_result") => {
                    let Some(name) = b["tool_use_id"].as_str().and_then(|id| names.get(id)) else {
                        continue;
                    };
                    if let Some(t) = by.get_mut(name) {
                        t.tokens += result_tokens(&b["content"]);
                    }
                }
                _ => {}
            }
        }
    }
    let mut v: Vec<ToolCost> = by.into_values().collect();
    v.sort_by(|a, b| b.tokens.cmp(&a.tokens).then(a.name.cmp(&b.name)));
    v
}

/// Adds `more` into `into`, by tool name, biggest first.
pub fn add_tools(into: &mut Vec<ToolCost>, more: &[ToolCost]) {
    for m in more {
        match into.iter_mut().find(|t| t.name == m.name) {
            Some(t) => {
                t.calls += m.calls;
                t.tokens += m.tokens;
            }
            None => into.push(m.clone()),
        }
    }
    into.sort_by(|a, b| b.tokens.cmp(&a.tokens).then(a.name.cmp(&b.name)));
}

/// The tools of one agent's session (empty when its transcript is unknown).
pub fn tools_of_agent(paths: &Paths, a: &crate::agents::Agent) -> Vec<ToolCost> {
    let Some(p) = crate::agents::transcript_path(paths, a.id) else {
        return vec![];
    };
    let Ok(len) = std::fs::metadata(&p).map(|m| m.len()) else {
        return vec![];
    };
    {
        let c = TOOLS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((l, t)) = c.as_ref().and_then(|m| m.get(&p)) {
            if *l == len {
                return t.clone();
            }
        }
    }
    let t = std::fs::read_to_string(&p)
        .map(|s| tools_of_transcript(&s))
        .unwrap_or_default();
    let mut c = TOOLS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.get_or_insert_with(HashMap::new)
        .insert(p, (len, t.clone()));
    t
}

type ToolsByFile = HashMap<PathBuf, (u64, Vec<ToolCost>)>;
static TOOLS_CACHE: Mutex<Option<ToolsByFile>> = Mutex::new(None);

/// A tool's name as the user knows it: `mcp__rovibe__studio_views` → `studio_views`.
pub fn tool_label(name: &str) -> &str {
    name.strip_prefix("mcp__")
        .and_then(|r| r.split_once("__").map(|(_, t)| t))
        .unwrap_or(name)
}

/// "1.4 M" / "12 k" / "800".
pub fn count(t: u64) -> String {
    if t >= 1_000_000 {
        format!("{:.1} M", t as f64 / 1e6)
    } else if t >= 1_000 {
        format!("{} k", t / 1_000)
    } else {
        t.to_string()
    }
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
    let n = count(u.tokens());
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

    #[test]
    fn what_each_tool_put_in_the_conversation() {
        use base64::Engine;
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        let img = base64::engine::general_purpose::STANDARD.encode(&png);
        let t = format!(
            r#"{{"type":"assistant","message":{{"id":"m1","content":[{{"type":"tool_use","id":"t1","name":"mcp__rovibe__studio_views","input":{{}}}},{{"type":"tool_use","id":"t2","name":"Read","input":{{}}}}]}}}}
{{"type":"assistant","message":{{"id":"m1","content":[{{"type":"tool_use","id":"t1","name":"mcp__rovibe__studio_views","input":{{}}}}]}}}}
{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t1","content":[{{"type":"text","text":"12345678"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"{img}"}}}}]}},{{"type":"tool_result","tool_use_id":"t2","content":"abcd"}}]}}}}
"#
        );
        let v = tools_of_transcript(&t);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "mcp__rovibe__studio_views");
        assert_eq!(v[0].calls, 1);
        // 2 text tokens + 23 × 18 picture tokens.
        assert_eq!(v[0].tokens, 2 + 23 * 18);
        assert_eq!((v[1].calls, v[1].tokens), (1, 1));
        let mut all = v.clone();
        add_tools(&mut all, &v);
        assert_eq!(all[0].calls, 2);
        assert_eq!(tool_label("mcp__rovibe__studio_views"), "studio_views");
        assert_eq!(tool_label("Read"), "Read");
    }
}
