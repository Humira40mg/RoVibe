//! Checks an agent's work must pass before it says it is done.
//!
//! - `run` checks a Rojo project with the usual Roblox tools, when they are installed: types with
//!   `luau-lsp analyze` (Roblox API types and the project's instance tree from `rojo sourcemap`), lint with
//!   `selene`, format with `stylua --check`, and `rojo build`.
//! - Claude Code agents get hooks (`rovibe check hook`): before an agent first changes a Luau file, the
//!   file's current problems are noted (the baseline); after each change, the file is checked again and the
//!   agent hears at once about problems it added; when it wants to stop, the mission's checks run and,
//!   while new errors remain, the stop is refused (`[checks] max_refusals` times in a row at most). Old
//!   problems never block: an agent fixes what it broke, not the whole game.
//! - `playtest` and `views` are proofs, not programs: `studio_test` and `studio_views` record when they
//!   last passed, and a mission that asks for them needs one after the agent's last change.
//!
//! What passed is written next to the mission (`VERIFICATION.md`), for the user.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::paths::Paths;

/// Every check a mission can ask for. The first six run programs; the last two need a proof.
pub const CHECKS: [&str; 8] = [
    "types", "lint", "format", "build", "perf", "unit", "playtest", "views",
];
/// Checks that run programs on the code.
pub const CODE_CHECKS: [&str; 6] = ["types", "lint", "format", "build", "perf", "unit"];

/// Where a game's quick logic tests live (run with Lune, no Studio): `tests/unit/*.spec.luau`.
pub const UNIT_DIR: &str = "tests/unit";

/// Roblox API types for `luau-lsp` (the language server's own copy, refreshed weekly).
pub const DEFS_URL: &str =
    "https://raw.githubusercontent.com/JohnnyMorganz/luau-lsp/main/scripts/globalTypes.d.luau";
const DEFS_MAX_AGE_S: i64 = 7 * 86_400;

/// Folders of installed packages: never the agent's work.
const IGNORED: [&str; 7] = [
    "Packages/",
    "DevPackages/",
    "ServerPackages/",
    "roblox_packages/",
    ".pesde/",
    "node_modules/",
    "_Index/",
];

/// Claude Code matcher of the tools that change files (the check hooks).
pub const EDIT_TOOLS: &str = "^(Edit|Write|MultiEdit)$";

/// The longest a check program may run.
const TIMEOUT: Duration = Duration::from_secs(120);

/// `types,lint` or several values: the checks, validated. `none` alone means no checks at all.
pub fn parse_list(values: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for v in values.iter().flat_map(|v| v.split(',')) {
        let v = v.trim().to_lowercase();
        if v.is_empty() {
            continue;
        }
        if v != "none" && !CHECKS.contains(&v.as_str()) {
            bail!(
                "unknown check « {v} » (one of {}, or none)",
                CHECKS.join(", ")
            );
        }
        if !out.contains(&v) {
            out.push(v);
        }
    }
    if out.len() > 1 && out.iter().any(|c| c == "none") {
        bail!("« none » cannot go with other checks");
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Findings and reports

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// One problem a check found.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Finding {
    /// `types`, `lint`, `format`, `build`, `perf` or `unit`.
    pub check: String,
    pub severity: Severity,
    /// Relative to the project folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
    /// `TypeError`, `unused_variable`…
    pub code: String,
    pub message: String,
}

impl Finding {
    /// What stays the same when lines move: a baseline problem is recognised by it.
    fn key(&self) -> (String, Option<String>, String, String) {
        (
            self.check.clone(),
            self.file.clone(),
            self.code.clone(),
            self.message.clone(),
        )
    }

    /// `src/server/Shop.server.luau:12:5 TypeError: Key 'Prise' not found`
    pub fn line_text(&self) -> String {
        let place = match (&self.file, self.line, self.col) {
            (Some(f), Some(l), Some(c)) => format!("{f}:{l}:{c} "),
            (Some(f), Some(l), None) => format!("{f}:{l} "),
            (Some(f), None, _) => format!("{f} "),
            _ => String::new(),
        };
        format!("{place}{}: {}", self.code, self.message)
    }
}

/// A check that could not run, and why (a tool missing, no config…).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Skipped {
    pub check: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Report {
    pub root: PathBuf,
    pub ran: Vec<String>,
    pub skipped: Vec<Skipped>,
    pub findings: Vec<Finding>,
    pub ms: u64,
}

impl Report {
    pub fn errors(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .count()
    }

    pub fn warnings(&self) -> usize {
        self.findings.len() - self.errors()
    }

    pub fn ok(&self) -> bool {
        self.errors() == 0
    }

    /// A short text for an agent or a terminal: errors first, at most `max` problem lines.
    pub fn text(&self, max: usize) -> String {
        let mut out = format!(
            "{} — {} error(s), {} warning(s) [{}]",
            if self.ok() { "OK" } else { "FAILED" },
            self.errors(),
            self.warnings(),
            if self.ran.is_empty() {
                "nothing ran".to_string()
            } else {
                self.ran.join(", ")
            }
        );
        out.push_str(&findings_text(&self.findings, max));
        for s in &self.skipped {
            out.push_str(&format!("\n(not checked: {} — {})", s.check, s.why));
        }
        out
    }
}

/// Lines of findings, errors first, cut after `max`.
pub fn findings_text(findings: &[Finding], max: usize) -> String {
    let mut sorted: Vec<&Finding> = findings.iter().collect();
    sorted.sort_by(|a, b| (a.severity, &a.file, a.line).cmp(&(b.severity, &b.file, b.line)));
    let mut out = String::new();
    for f in sorted.iter().take(max) {
        let tag = match f.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        out.push_str(&format!("\n- [{} {tag}] {}", f.check, f.line_text()));
    }
    if sorted.len() > max {
        out.push_str(&format!("\n- … and {} more", sorted.len() - max));
    }
    out
}

/// Findings of `after` that `before` did not have (same check, file, code and message; a problem that
/// appears twice now and once before counts once).
pub fn new_findings(before: &[Finding], after: &[Finding]) -> Vec<Finding> {
    let mut left: BTreeMap<(String, Option<String>, String, String), usize> = BTreeMap::new();
    for f in before {
        *left.entry(f.key()).or_default() += 1;
    }
    after
        .iter()
        .filter(|f| match left.get_mut(&f.key()) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Tools

#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub luau_lsp: Option<PathBuf>,
    pub selene: Option<PathBuf>,
    pub stylua: Option<PathBuf>,
    pub rojo: Option<PathBuf>,
    /// Performance linter for Luau (`perf`).
    pub luauperf: Option<PathBuf>,
    /// Luau runtime outside Roblox, for the quick logic tests (`unit`).
    pub lune: Option<PathBuf>,
    /// Blink, which writes a game's remotes from a `.blink` file (checked in `build`).
    pub blink: Option<PathBuf>,
    /// Roblox API types for luau-lsp (`ensure_defs`).
    pub defs: PathBuf,
}

/// A program by name: the PATH, then the folders tool managers install into (a window started from the
/// desktop often has a short PATH).
pub fn find_tool(name: &str, paths: &Paths) -> Option<PathBuf> {
    if let Some(p) = crate::util::find_program(name) {
        return Some(p);
    }
    if name.contains('/') || name.is_empty() {
        return None;
    }
    let home = crate::util::home_dir();
    [
        home.join(".rokit/bin"),
        home.join(".aftman/bin"),
        home.join(".foreman/bin"),
        home.join(".cargo/bin"),
        home.join(".local/bin"),
        paths.data_dir.join("bin"),
    ]
    .into_iter()
    .map(|d| d.join(name))
    .find(|p| p.is_file())
}

pub fn tools(cfg: &Config, paths: &Paths) -> Tools {
    Tools {
        luau_lsp: find_tool(&cfg.checks.luau_lsp, paths),
        selene: find_tool(&cfg.checks.selene, paths),
        stylua: find_tool(&cfg.checks.stylua, paths),
        rojo: find_tool(&cfg.studio.rojo, paths),
        luauperf: find_tool(&cfg.checks.luauperf, paths),
        lune: find_tool(&cfg.checks.lune, paths),
        blink: find_tool(&cfg.checks.blink, paths),
        defs: paths.data_dir.join("luau").join("globalTypes.d.luau"),
    }
}

/// How to install a missing tool.
pub fn install_hint(tool: &str) -> &'static str {
    match tool {
        "luau-lsp" => {
            "luau-lsp: `rokit add JohnnyMorganz/luau-lsp`, the AUR package luau-lsp-bin, or the zip of \
             https://github.com/JohnnyMorganz/luau-lsp/releases"
        }
        "selene" => "selene: `rokit add Kampfkarren/selene`, or `cargo install selene`",
        "stylua" => "stylua: `rokit add JohnnyMorganz/StyLua`, or `cargo install stylua`",
        "rojo" => "rojo: `rokit add rojo-rbx/rojo`",
        "luauperf" => "luauperf: `cargo install luauperf`",
        "lune" => "lune: `rokit add lune-org/lune`, or `cargo install lune --locked`",
        "blink" => "blink: `rokit add 1Axen/blink`",
        "npm" => "Node.js with npm (package `npm` of your system, or https://nodejs.org)",
        _ => "",
    }
}

/// The Roblox API types file, downloaded when missing (or, with `refresh`, when older than a week). An
/// old file is kept when the download fails.
pub fn ensure_defs(tools: &Tools, refresh: bool) -> anyhow::Result<PathBuf> {
    let f = &tools.defs;
    let age = std::fs::metadata(f)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs() as i64);
    let stale = match age {
        None => true,
        Some(a) => refresh && a > DEFS_MAX_AGE_S,
    };
    if !stale {
        return Ok(f.clone());
    }
    let got = (|| -> anyhow::Result<String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        let mut r = agent.get(DEFS_URL).call()?;
        let text = r
            .body_mut()
            .with_config()
            .limit(20 * 1024 * 1024)
            .read_to_string()?;
        anyhow::ensure!(is_definitions(&text), "not a Luau definitions file");
        Ok(text)
    })();
    match got {
        Ok(text) => {
            if let Some(d) = f.parent() {
                std::fs::create_dir_all(d)?;
            }
            crate::util::write_atomic(f, text.as_bytes())?;
            Ok(f.clone())
        }
        Err(e) if f.is_file() => {
            eprintln!("rovibe: Roblox types not refreshed ({e:#}); using the old ones");
            Ok(f.clone())
        }
        Err(e) => Err(e).context(format!("downloading the Roblox API types ({DEFS_URL})")),
    }
}

/// The plugin giving a Claude Code session luau-lsp as its language server (`checks.code_intelligence`):
/// the agent jumps to a definition or lists the uses of a function instead of reading whole files, and
/// sees type errors right after an edit. Written in the session's own folder `dir`; the sourcemap stays
/// in RoVibe's state folder (never in the game's folders). `None` when luau-lsp or the Roblox types are
/// missing (`rovibe check setup` installs them), or for a game that is not in Luau.
pub fn lsp_plugin(
    cfg: &Config,
    paths: &Paths,
    language: Option<&str>,
    code: &Path,
    dir: &Path,
) -> Option<PathBuf> {
    let plugin = dir.join("luau-lsp");
    let _ = std::fs::remove_dir_all(&plugin);
    if !cfg.checks.code_intelligence || language.is_some_and(|l| l != "luau") {
        return None;
    }
    let t = tools(cfg, paths);
    let lsp = t.luau_lsp.as_ref()?;
    if !t.defs.is_file() {
        return None;
    }
    let mut luau = json!({ "platform": { "type": "roblox" } });
    // The sourcemap tells luau-lsp which script `script.Parent.Foo` is. RoVibe makes it now and the
    // checks keep it fresh; luau-lsp must not run `rojo sourcemap --watch` into the game's folder.
    let root = project_root(code, None);
    let map = root.as_deref().and_then(|r| sourcemap(&t, paths, r).ok());
    luau["sourcemap"] = match &map {
        Some(m) => json!({ "enabled": true, "autogenerate": false, "sourcemapFile": m }),
        None => json!({ "enabled": false, "autogenerate": false }),
    };
    let server = json!({
        "luau": {
            "command": lsp,
            "args": ["lsp", format!("--definitions=@roblox={}", t.defs.display())],
            "extensionToLanguage": { ".luau": "luau", ".lua": "luau" },
            "settings": { "luau-lsp": luau },
            "startupTimeout": 30000,
            "restartOnCrash": true,
            "maxRestarts": 3
        }
    });
    let write = || -> anyhow::Result<()> {
        std::fs::create_dir_all(plugin.join(".claude-plugin"))?;
        crate::util::write_atomic(
            &plugin.join(".claude-plugin/plugin.json"),
            serde_json::to_string_pretty(&json!({
                "name": "rovibe-luau-lsp",
                "description": "luau-lsp for this game's Luau code (definitions, uses, type errors).",
                "version": "1.0.0",
                "author": { "name": "RoVibe" }
            }))?
            .as_bytes(),
        )?;
        crate::util::write_atomic(
            &plugin.join(".lsp.json"),
            serde_json::to_string_pretty(&server)?.as_bytes(),
        )?;
        Ok(())
    };
    match write() {
        Ok(()) => Some(plugin),
        Err(e) => {
            eprintln!("rovibe: luau-lsp not given to the session: {e:#}");
            None
        }
    }
}

/// Whether a downloaded file is a Luau definitions file (`declare class` before luau-lsp 1.6x, `declare
/// extern type` since).
fn is_definitions(text: &str) -> bool {
    text.contains("declare class") || text.contains("declare extern type")
}

// ---------------------------------------------------------------------------------------------
// Projects

/// The Rojo project folder holding `start` (a file or folder): the nearest folder upwards with a
/// `default.project.json`, never above `limit` when given.
pub fn project_root(start: &Path, limit: Option<&Path>) -> Option<PathBuf> {
    let mut d = if start.is_dir() {
        Some(start)
    } else {
        start.parent()
    };
    while let Some(dir) = d {
        if dir.join("default.project.json").is_file() {
            return Some(dir.to_path_buf());
        }
        if limit.is_some_and(|l| dir == l) {
            return None;
        }
        d = dir.parent();
    }
    None
}

pub fn is_luau(p: &Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()), Some("luau" | "lua"))
}

/// `file` relative to `root` (with `/`), or as given when outside it.
fn rel(root: &Path, file: &Path) -> String {
    let abs = if file.is_absolute() {
        file.to_path_buf()
    } else {
        root.join(file)
    };
    abs.strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| file.to_string_lossy().into_owned())
}

fn ignored(rel: &str) -> bool {
    IGNORED
        .iter()
        .any(|i| rel.starts_with(i) || rel.contains(&format!("/{i}")))
}

/// Runs a program with a time limit: (success, stdout, stderr).
pub(crate) fn run_tool(mut cmd: Command) -> anyhow::Result<(bool, String, String)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let out = child.stdout.take();
    let err = child.stderr.take();
    let read = |r: Option<std::process::ChildStdout>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut r) = r {
                use std::io::Read;
                let _ = r.read_to_string(&mut s);
            }
            s
        })
    };
    let out_t = read(out);
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut r) = err {
            use std::io::Read;
            let _ = r.read_to_string(&mut s);
        }
        s
    });
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            bail!("took more than {} s", TIMEOUT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok((
        status.success(),
        out_t.join().unwrap_or_default(),
        err_t.join().unwrap_or_default(),
    ))
}

/// `rojo sourcemap` of the project, written in RoVibe's state folder (never in the game's folders).
pub fn sourcemap(tools: &Tools, paths: &Paths, root: &Path) -> anyhow::Result<PathBuf> {
    let rojo = tools.rojo.as_ref().context("rojo is not installed")?;
    use sha2::Digest;
    let h = sha2::Sha256::digest(root.to_string_lossy().as_bytes());
    let name: String = h.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let out = paths
        .state_dir
        .join("checks")
        .join("sourcemaps")
        .join(format!("{name}.json"));
    std::fs::create_dir_all(out.parent().unwrap_or(root))?;
    let mut c = Command::new(rojo);
    c.current_dir(root)
        .arg("sourcemap")
        .arg("default.project.json")
        .arg("--include-non-scripts")
        .arg("--output")
        .arg(&out);
    let (ok, _, err) = run_tool(c)?;
    if !ok {
        bail!("rojo sourcemap: {}", first_lines(&err, 3));
    }
    Ok(out)
}

pub(crate) fn first_lines(s: &str, n: usize) -> String {
    s.lines()
        .filter(|l| !l.trim().is_empty())
        .take(n)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Parses `luau-lsp analyze` lines (default formatter):
/// `/abs/src/a.luau [game/ServerScriptService/a](4,19): TypeError: Key 'x' not found` or
/// `src/a.luau(4,7): LocalUnused: Variable 't' is never used`.
pub fn parse_luau_lsp(root: &Path, out: &str) -> Vec<Finding> {
    let mut v = vec![];
    for line in out.lines() {
        let line = line.trim_end();
        if line.starts_with('[') || line.is_empty() {
            continue;
        }
        let Some(close) = line.find("): ") else {
            continue;
        };
        let head = &line[..close];
        let Some(open) = head.rfind('(') else {
            continue;
        };
        let mut nums = head[open + 1..]
            .split(',')
            .map(|n| n.trim().parse::<u32>().ok());
        let (l, c) = (nums.next().flatten(), nums.next().flatten());
        let mut path = head[..open].trim_end();
        if path.ends_with(']') {
            if let Some(b) = path.rfind(" [") {
                path = &path[..b];
            }
        }
        let rest = &line[close + 3..];
        let (code, msg) = rest.split_once(": ").unwrap_or(("Error", rest));
        let file = rel(root, Path::new(path));
        if ignored(&file) {
            continue;
        }
        v.push(Finding {
            check: "types".into(),
            severity: if code.ends_with("Error") {
                Severity::Error
            } else {
                Severity::Warning
            },
            file: Some(file),
            line: l,
            col: c,
            code: code.to_string(),
            message: msg.trim().to_string(),
        });
    }
    v
}

/// Parses `selene --display-style=json2` (one JSON object a line).
pub fn parse_selene(root: &Path, out: &str) -> Vec<Finding> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|d| d["type"] == "Diagnostic")
        .filter_map(|d| {
            let label = &d["primary_label"];
            let file = label["filename"].as_str().map(|f| rel(root, Path::new(f)));
            if file.as_deref().is_some_and(ignored) {
                return None;
            }
            Some(Finding {
                check: "lint".into(),
                severity: if d["severity"] == "Error" {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                file,
                line: label["span"]["start_line"].as_u64().map(|n| n as u32 + 1),
                col: label["span"]["start_column"].as_u64().map(|n| n as u32 + 1),
                code: d["code"].as_str().unwrap_or("lint").to_string(),
                message: d["message"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect()
}

/// Parses `stylua --check --output-format=json` (one object a badly formatted file).
pub fn parse_stylua(root: &Path, out: &str) -> Vec<Finding> {
    out.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter_map(|d| {
            let file = rel(root, Path::new(d["file"].as_str()?));
            if ignored(&file) {
                return None;
            }
            let line = d["mismatches"][0]["original_start_line"]
                .as_u64()
                .map(|n| n as u32 + 1);
            Some(Finding {
                check: "format".into(),
                severity: Severity::Warning,
                file: Some(file),
                line,
                col: None,
                code: "format".into(),
                message: "not formatted like stylua.toml asks (run `stylua` on it)".into(),
            })
        })
        .collect()
}

/// Parses `luauperf --format json` (one JSON array of findings).
pub fn parse_luauperf(root: &Path, out: &str) -> Vec<Finding> {
    let start = out.find('[').unwrap_or(0);
    let Ok(Value::Array(rows)) = serde_json::from_str::<Value>(out[start..].trim()) else {
        return vec![];
    };
    rows.iter()
        .filter_map(|d| {
            let file = rel(root, Path::new(d["file"].as_str()?));
            if ignored(&file) {
                return None;
            }
            let severity = match d["severity"].as_str()? {
                "error" => Severity::Error,
                "warn" => Severity::Warning,
                _ => return None,
            };
            let mut message = d["message"].as_str().unwrap_or_default().to_string();
            if d["fixable"] == Value::Bool(true) {
                message.push_str(" (`luauperf --fix` can change it)");
            }
            Some(Finding {
                check: "perf".into(),
                severity,
                file: Some(file),
                line: d["line"].as_u64().map(|n| n as u32),
                col: d["col"].as_u64().map(|n| n as u32),
                code: d["rule"].as_str().unwrap_or("perf").to_string(),
                message,
            })
        })
        .collect()
}

/// The quick logic tests of a project: `tests/unit/**/*.spec.luau`.
pub fn unit_tests(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![];
    let mut stack = vec![root.join(UNIT_DIR)];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".spec.luau") || n.ends_with(".spec.lua"))
            {
                v.push(p);
            }
        }
    }
    v.sort();
    v
}

/// The `file:line` Lune names first in an error (`[string "tests/unit/x.spec"]:12:` or `x.spec.luau:12:`).
fn lune_location(root: &Path, err: &str) -> Option<(String, u32)> {
    for line in err.lines() {
        for (i, _) in line
            .match_indices(".luau:")
            .chain(line.match_indices(".lua:"))
        {
            let ext = if line[i..].starts_with(".luau:") {
                6
            } else {
                5
            };
            let start = line[..i]
                .rfind(|c: char| c.is_whitespace() || c == '"' || c == '[' || c == '(')
                .map(|s| s + 1)
                .unwrap_or(0);
            let num: String = line[i + ext..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = num.parse() {
                let f = &line[start..i + ext - 1];
                return Some((rel(root, Path::new(f)), n));
            }
        }
    }
    None
}

/// A `.blink` file's outputs (`option ServerOutput = "…"`), relative to the file's folder.
pub fn blink_outputs(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.strip_prefix("option")?.trim_start();
            let (name, value) = rest.split_once('=')?;
            if !matches!(name.trim(), "ServerOutput" | "ClientOutput" | "TypesOutput") {
                return None;
            }
            let v = value.trim().trim_end_matches(',').trim();
            Some(v.trim_matches('"').to_string()).filter(|v| !v.is_empty())
        })
        .collect()
}

/// `.blink` files whose generated code is missing or older than them: the remotes the game uses are
/// not the ones described.
fn blink_problems(root: &Path) -> Vec<Finding> {
    let mut v = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let r = rel(root, &p);
            if r.starts_with('.') || ignored(&format!("{r}/")) || ignored(&r) {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().and_then(|x| x.to_str()) != Some("blink") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let changed = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            for out in blink_outputs(&text) {
                let o = p.parent().unwrap_or(root).join(&out);
                let made = std::fs::metadata(&o).and_then(|m| m.modified()).ok();
                let why = match (made, changed) {
                    (None, _) => Some(format!("{out} does not exist")),
                    (Some(m), Some(c)) if m < c => {
                        Some(format!("{out} is older than the .blink file"))
                    }
                    _ => None,
                };
                if let Some(why) = why {
                    v.push(Finding {
                        check: "build".into(),
                        severity: Severity::Error,
                        file: Some(r.clone()),
                        line: None,
                        col: None,
                        code: "BlinkStale".into(),
                        message: format!(
                            "{why}: run `blink {}` in its folder after changing the remotes",
                            p.file_stem().and_then(|s| s.to_str()).unwrap_or("network")
                        ),
                    });
                }
            }
        }
    }
    v
}

fn has_any(root: &Path, names: &[&str]) -> bool {
    names.iter().any(|n| root.join(n).is_file())
}

/// Runs the code checks `which` (types, lint, format, build; others are ignored) on the project in
/// `root`, on `files` only when given (build always covers the whole project).
pub fn run(
    tools: &Tools,
    paths: &Paths,
    root: &Path,
    which: &[String],
    files: Option<&[PathBuf]>,
) -> Report {
    let started = Instant::now();
    let mut r = Report {
        root: root.to_path_buf(),
        ..Report::default()
    };
    let wants = |c: &str| which.iter().any(|w| w == c);
    let targets: Vec<String> = match files {
        Some(fs) => fs
            .iter()
            .filter(|f| is_luau(f))
            .map(|f| rel(root, f))
            .collect(),
        None => vec![".".into()],
    };
    let skip = |r: &mut Report, check: &str, why: String| {
        r.skipped.push(Skipped {
            check: check.into(),
            why,
        })
    };
    let no_targets = files.is_some() && targets.is_empty();
    // roblox-ts: its compiler checks the types and writes `out/`, which Rojo builds; the Luau tools have
    // nothing to say about generated code.
    let ts = crate::robloxts::is_project(root);
    let mut compiled = true;
    if ts && (wants("types") || wants("build")) {
        match crate::robloxts::compile(root) {
            Ok(found) => {
                compiled = found.is_empty();
                if wants("types") {
                    r.ran.push("types".into());
                }
                // One error anywhere leaves `out/` as it was: the game does not build.
                if let (Some(f), true) = (found.first(), wants("build")) {
                    r.ran.push("build".into());
                    r.findings.push(Finding {
                        check: "build".into(),
                        severity: Severity::Error,
                        file: None,
                        line: None,
                        col: None,
                        code: "rbxtsc".into(),
                        message: format!(
                            "the TypeScript does not compile ({} error(s)), first: {}",
                            found.len(),
                            f.line_text()
                        ),
                    });
                }
                if wants("types") {
                    r.findings.extend(found);
                }
            }
            Err(e) => {
                compiled = false;
                for c in ["types", "build"].into_iter().filter(|c| wants(c)) {
                    skip(&mut r, c, format!("{e:#}"));
                }
            }
        }
    }

    if wants("types") && !no_targets && !ts {
        match (&tools.luau_lsp, sourcemap(tools, paths, root)) {
            (None, _) => skip(
                &mut r,
                "types",
                format!("not installed — {}", install_hint("luau-lsp")),
            ),
            (_, Err(e)) => skip(&mut r, "types", format!("{e:#}")),
            (Some(lsp), Ok(sm)) => match ensure_defs(tools, true) {
                Err(e) => skip(&mut r, "types", format!("{e:#}")),
                Ok(defs) => {
                    let mut c = Command::new(lsp);
                    c.current_dir(root)
                        .arg("analyze")
                        .arg("--platform=roblox")
                        .arg(format!("--sourcemap={}", sm.display()))
                        .arg(format!("--definitions=@roblox={}", defs.display()));
                    for i in IGNORED {
                        c.arg(format!("--ignore=**/{i}**"));
                    }
                    c.args(&targets);
                    match run_tool(c) {
                        Ok((_, out, err)) => {
                            r.ran.push("types".into());
                            r.findings.extend(parse_luau_lsp(root, &out));
                            r.findings.extend(parse_luau_lsp(root, &err));
                        }
                        Err(e) => skip(&mut r, "types", format!("luau-lsp: {e:#}")),
                    }
                }
            },
        }
    }

    if wants("lint") && !no_targets && !ts {
        if !has_any(root, &["selene.toml", "selene.yml"]) {
            skip(
                &mut r,
                "lint",
                "no selene.toml in the project (`rovibe check setup` writes one)".into(),
            );
        } else if let Some(selene) = &tools.selene {
            let mut c = Command::new(selene);
            c.current_dir(root)
                .arg("--display-style=json2")
                .args(&targets);
            match run_tool(c) {
                Ok((_, out, err)) => {
                    let found = parse_selene(root, &out);
                    if found.is_empty() && err.contains("ERROR") {
                        skip(&mut r, "lint", format!("selene: {}", first_lines(&err, 2)));
                    } else {
                        r.ran.push("lint".into());
                        r.findings.extend(found);
                    }
                }
                Err(e) => skip(&mut r, "lint", format!("selene: {e:#}")),
            }
        } else {
            skip(
                &mut r,
                "lint",
                format!("not installed — {}", install_hint("selene")),
            );
        }
    }

    if wants("format") && !no_targets && !ts {
        if !has_any(root, &["stylua.toml", ".stylua.toml"]) {
            skip(&mut r, "format", "no stylua.toml in the project".into());
        } else if let Some(stylua) = &tools.stylua {
            let mut c = Command::new(stylua);
            c.current_dir(root)
                .args(["--check", "--output-format=json"])
                .args(&targets);
            match run_tool(c) {
                Ok((_, out, _)) => {
                    r.ran.push("format".into());
                    r.findings.extend(parse_stylua(root, &out));
                }
                Err(e) => skip(&mut r, "format", format!("stylua: {e:#}")),
            }
        } else {
            skip(
                &mut r,
                "format",
                format!("not installed — {}", install_hint("stylua")),
            );
        }
    }

    if wants("perf") && !no_targets && !ts {
        if let Some(lp) = &tools.luauperf {
            let mut c = Command::new(lp);
            c.current_dir(root).args(["--format", "json"]);
            if root.join("default.project.json").is_file() {
                c.args(["--project", "default.project.json"]);
            }
            c.args(&targets);
            match run_tool(c) {
                Ok((_, out, err)) => {
                    if out.trim_start().starts_with('[') {
                        r.ran.push("perf".into());
                        r.findings.extend(parse_luauperf(root, &out));
                    } else {
                        skip(
                            &mut r,
                            "perf",
                            format!("luauperf: {}", first_lines(&err, 2)),
                        );
                    }
                }
                Err(e) => skip(&mut r, "perf", format!("luauperf: {e:#}")),
            }
        } else {
            skip(
                &mut r,
                "perf",
                format!("not installed — {}", install_hint("luauperf")),
            );
        }
    }

    if wants("unit") {
        let tests = unit_tests(root);
        if tests.is_empty() {
            r.ran.push("unit".into());
        } else if let Some(lune) = &tools.lune {
            r.ran.push("unit".into());
            for t in &tests {
                let mut c = Command::new(lune);
                c.current_dir(root).arg("run").arg(t);
                let name = rel(root, t);
                match run_tool(c) {
                    Ok((true, _, _)) => {}
                    Ok((false, out, err)) => {
                        let (file, line) = lune_location(root, &err)
                            .map(|(f, l)| (f, Some(l)))
                            .unwrap_or((name.clone(), None));
                        let msg = if err.trim().is_empty() { &out } else { &err };
                        r.findings.push(Finding {
                            check: "unit".into(),
                            severity: Severity::Error,
                            file: Some(file),
                            line,
                            col: None,
                            code: "TestFailed".into(),
                            message: format!("{name}: {}", first_lines(msg, 3)),
                        });
                    }
                    Err(e) => skip(&mut r, "unit", format!("lune: {e:#}")),
                }
            }
        } else {
            skip(
                &mut r,
                "unit",
                format!("not installed — {}", install_hint("lune")),
            );
        }
    }

    if wants("build") && compiled {
        r.findings.extend(blink_problems(root));
        if let Some(rojo) = &tools.rojo {
            let out =
                std::env::temp_dir().join(format!("rovibe-check-{}.rbxl", std::process::id()));
            let mut c = Command::new(rojo);
            c.current_dir(root)
                .arg("build")
                .arg("default.project.json")
                .arg("--output")
                .arg(&out);
            match run_tool(c) {
                Ok((ok, _, err)) => {
                    r.ran.push("build".into());
                    if !ok {
                        r.findings.push(Finding {
                            check: "build".into(),
                            severity: Severity::Error,
                            file: Some("default.project.json".into()),
                            line: None,
                            col: None,
                            code: "RojoBuild".into(),
                            message: first_lines(&err, 4),
                        });
                    }
                }
                Err(e) => skip(&mut r, "build", format!("rojo: {e:#}")),
            }
            let _ = std::fs::remove_file(&out);
        } else {
            skip(
                &mut r,
                "build",
                format!("not installed — {}", install_hint("rojo")),
            );
        }
    }
    r.ms = started.elapsed().as_millis() as u64;
    r
}

/// Writes what the checks need in a project that has none: `selene.toml` for Roblox. Never overwrites.
/// Returns the files written.
pub fn setup_project(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut written = vec![];
    if !has_any(root, &["selene.toml", "selene.yml"]) {
        let f = root.join("selene.toml");
        std::fs::write(
            &f,
            "# Written by RoVibe (rovibe check setup).\nstd = \"roblox\"\n",
        )?;
        written.push(f);
    }
    Ok(written)
}

// ---------------------------------------------------------------------------------------------
// From Studio back to the files (play tests, `studio_errors`)

/// A script of the project as Studio sees it: its path from the data model (`ServerScriptService`,
/// `Server`, `Main`), the class of each step, and its file (relative to the project).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScriptItem {
    pub path: Vec<String>,
    pub classes: Vec<String>,
    pub file: String,
}

/// Every script of a `rojo sourcemap` that comes from a Luau file.
pub fn script_items(sourcemap: &Value) -> Vec<ScriptItem> {
    fn walk(
        n: &Value,
        path: &mut Vec<String>,
        classes: &mut Vec<String>,
        out: &mut Vec<ScriptItem>,
    ) {
        for c in n["children"].as_array().into_iter().flatten() {
            let (Some(name), Some(class)) = (c["name"].as_str(), c["className"].as_str()) else {
                continue;
            };
            path.push(name.to_string());
            classes.push(class.to_string());
            let file = c["filePaths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f.as_str())
                .find(|f| is_luau(Path::new(f)));
            if let (Some(f), true) = (file, class.ends_with("Script")) {
                if !ignored(f) {
                    out.push(ScriptItem {
                        path: path.clone(),
                        classes: classes.clone(),
                        file: f.replace('\\', "/"),
                    });
                }
            }
            walk(c, path, classes, out);
            path.pop();
            classes.pop();
        }
    }
    let mut out = vec![];
    walk(sourcemap, &mut vec![], &mut vec![], &mut out);
    out
}

/// Script full names (`ServerScriptService.Server.Main`) → files.
pub fn script_files(items: &[ScriptItem]) -> BTreeMap<String, String> {
    items
        .iter()
        .map(|i| (i.path.join("."), i.file.clone()))
        .collect()
}

/// The file and line an output line of Studio points at: `ServerScriptService.Server.Main:12: attempt
/// to index nil` or `Script 'ServerScriptService.Server.Main', Line 12`. Names may start with `game.`
/// or a player's `Players.Name.PlayerScripts` copy of a StarterPlayerScripts script.
pub fn locate(line: &str, files: &BTreeMap<String, String>) -> Option<(String, u32)> {
    let (name, rest) = if let Some(r) = line.strip_prefix("Script '") {
        let (name, after) = r.split_once("', Line ")?;
        (name, after)
    } else {
        let mut it = line.splitn(3, ':');
        let name = it.next()?;
        let n = it.next()?;
        if !n.chars().all(|c| c.is_ascii_digit()) || n.is_empty() {
            return None;
        }
        (name, n)
    };
    let n: u32 = rest
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    let name = name.trim().trim_start_matches("game.");
    if let Some(f) = files.get(name) {
        return Some((f.clone(), n));
    }
    // A player's copy: Players.<name>.PlayerScripts.X → StarterPlayer.StarterPlayerScripts.X (same for
    // PlayerGui → StarterGui, Character scripts → StarterCharacterScripts).
    let parts: Vec<&str> = name.split('.').collect();
    let tail = |from: usize| parts.get(from..).map(|p| p.join("."));
    let guesses = match parts.as_slice() {
        ["Players", _, "PlayerScripts", ..] => {
            vec![format!("StarterPlayer.StarterPlayerScripts.{}", tail(3)?)]
        }
        ["Players", _, "PlayerGui", ..] => vec![format!("StarterGui.{}", tail(3)?)],
        ["Workspace", _, ..] => vec![format!(
            "StarterPlayer.StarterCharacterScripts.{}",
            tail(2)?
        )],
        _ => vec![],
    };
    guesses
        .into_iter()
        .find_map(|g| files.get(&g).map(|f| (f.clone(), n)))
}

// ---------------------------------------------------------------------------------------------
// An agent's work: baseline, edits and proofs

/// A passing (or failing) `studio_test` or `studio_views`, recorded for the gate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Proof {
    pub at: i64,
    pub ok: bool,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// What RoVibe knows about one agent's work since it last finished cleanly.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkState {
    pub root: Option<PathBuf>,
    /// Problems each changed file had before the agent first touched it (relative path → findings).
    pub baseline: BTreeMap<String, Vec<Finding>>,
    /// Files changed since the agent last finished cleanly.
    pub dirty: Vec<String>,
    pub last_edit_at: i64,
    /// Stops refused in a row.
    pub refusals: u32,
    pub last_test: Option<Proof>,
    pub last_views: Option<Proof>,
}

fn state_file(paths: &Paths, agent_id: i64) -> PathBuf {
    paths
        .state_dir
        .join("checks")
        .join(format!("agent-{agent_id}.json"))
}

pub fn load_state(paths: &Paths, agent_id: i64) -> WorkState {
    std::fs::read_to_string(state_file(paths, agent_id))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_state(paths: &Paths, agent_id: i64, s: &WorkState) -> anyhow::Result<()> {
    let f = state_file(paths, agent_id);
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    crate::util::write_atomic(&f, serde_json::to_string_pretty(s)?.as_bytes())?;
    Ok(())
}

/// Records a play test (`studio_test`) of an agent.
pub fn record_test(paths: &Paths, agent_id: i64, proof: Proof) -> anyhow::Result<()> {
    let mut s = load_state(paths, agent_id);
    s.last_test = Some(proof);
    save_state(paths, agent_id, &s)
}

/// Records captured views (`studio_views`) of an agent.
pub fn record_views(paths: &Paths, agent_id: i64, proof: Proof) -> anyhow::Result<()> {
    let mut s = load_state(paths, agent_id);
    s.last_views = Some(proof);
    save_state(paths, agent_id, &s)
}

/// The checks an agent's work must pass: its mission's, else the config's default (`none`: nothing).
pub fn wanted(cfg: &Config, mission_checks: &[String]) -> Vec<String> {
    let l = if mission_checks.is_empty() {
        &cfg.checks.default
    } else {
        mission_checks
    };
    l.iter().filter(|c| c.as_str() != "none").cloned().collect()
}

/// What the gate found before a stop.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Verdict {
    pub wanted: Vec<String>,
    /// Problems the agent added (old ones are left out).
    pub new: Vec<Finding>,
    /// Proofs missing or failed (`playtest`, `views`), as sentences.
    pub missing: Vec<String>,
    pub report: Report,
}

impl Verdict {
    pub fn ok(&self) -> bool {
        self.missing.is_empty() && !self.new.iter().any(|f| f.severity == Severity::Error)
    }

    pub fn text(&self, max: usize) -> String {
        let mut out = String::new();
        let errors: Vec<Finding> = self
            .new
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .cloned()
            .collect();
        if !errors.is_empty() {
            out.push_str(&format!(
                "{} new error(s) in what you changed:",
                errors.len()
            ));
            out.push_str(&findings_text(&errors, max));
        }
        for m in &self.missing {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("- {m}"));
        }
        for s in &self.report.skipped {
            out.push_str(&format!("\n(not checked: {} — {})", s.check, s.why));
        }
        out
    }
}

/// Runs the gate on an agent's work: code checks on the files it changed (build on the whole project),
/// new problems against the baseline, and the proofs its checks ask for.
pub fn verdict(cfg: &Config, paths: &Paths, s: &WorkState, wanted: &[String]) -> Verdict {
    let mut v = Verdict {
        wanted: wanted.to_vec(),
        ..Verdict::default()
    };
    let code: Vec<String> = wanted
        .iter()
        .filter(|c| CODE_CHECKS.contains(&c.as_str()))
        .cloned()
        .collect();
    if let (Some(root), false) = (&s.root, code.is_empty()) {
        let files: Vec<PathBuf> = s
            .dirty
            .iter()
            .map(|f| root.join(f))
            .filter(|f| f.is_file())
            .collect();
        let tools = tools(cfg, paths);
        let r = run(&tools, paths, root, &code, Some(&files));
        let mut new = vec![];
        for f in &s.dirty {
            let before = s.baseline.get(f).cloned().unwrap_or_default();
            let after: Vec<Finding> = r
                .findings
                .iter()
                .filter(|x| x.file.as_deref() == Some(f.as_str()))
                .cloned()
                .collect();
            new.extend(new_findings(&before, &after));
        }
        new.extend(r.findings.iter().filter(|x| x.check == "build").cloned());
        v.new = new;
        v.report = r;
    }
    if wanted.iter().any(|c| c == "playtest") {
        match &s.last_test {
            Some(p) if p.at >= s.last_edit_at && p.ok => {}
            Some(p) if p.at >= s.last_edit_at => v.missing.push(format!(
                "The last play test failed ({}): fix it and run `studio_test` again.",
                p.summary
            )),
            _ => v.missing.push(
                "No play test since your last change: run `studio_test` (it must pass).".into(),
            ),
        }
    }
    if wanted.iter().any(|c| c == "views") {
        match &s.last_views {
            Some(p) if p.at >= s.last_edit_at => {}
            _ => v.missing.push(
                "No screenshots since your last change: run `studio_views` with action `capture` and look at them."
                    .into(),
            ),
        }
    }
    v
}

/// `VERIFICATION.md` of a mission: what was checked when the agent stopped.
pub fn verification_text(v: &Verdict, s: &WorkState, gave_up: bool, date: &str) -> String {
    let mut out = format!("# Verification\n\n{date} — ");
    out.push_str(if v.ok() {
        "everything asked passed.\n"
    } else if gave_up {
        "the agent stopped with checks still failing.\n"
    } else {
        "checks failing.\n"
    });
    out.push_str(&format!(
        "\nChecks asked: {}\n",
        if v.wanted.is_empty() {
            "none".to_string()
        } else {
            v.wanted.join(", ")
        }
    ));
    if !s.dirty.is_empty() {
        out.push_str("\n## Files changed\n\n");
        for f in &s.dirty {
            out.push_str(&format!("- {f}\n"));
        }
    }
    if !v.report.ran.is_empty() {
        out.push_str(&format!("\n## Code\n\n{}\n", v.report.text(40)));
    }
    if !v.new.is_empty() {
        out.push_str("\n## New problems\n");
        out.push_str(&findings_text(&v.new, 40));
        out.push('\n');
    }
    if let Some(p) = &s.last_test {
        out.push_str(&format!(
            "\n## Play test\n\n{} — {}{}\n",
            if p.ok { "passed" } else { "failed" },
            p.summary,
            p.file
                .as_ref()
                .map(|f| format!(" ({f})"))
                .unwrap_or_default()
        ));
    }
    if let Some(p) = &s.last_views {
        out.push_str(&format!(
            "\n## Screenshots\n\n{}{}\n",
            p.summary,
            p.file
                .as_ref()
                .map(|f| format!(" ({f})"))
                .unwrap_or_default()
        ));
    }
    if !v.missing.is_empty() {
        out.push_str("\n## Missing\n\n");
        for m in &v.missing {
            out.push_str(&format!("- {m}\n"));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Claude Code hooks (`rovibe check hook --agent N`)

/// The file a hook's Edit/Write/MultiEdit call changes.
/// The file an edit tool is about to change (any kind of file).
fn edited_file(input: &Value) -> Option<PathBuf> {
    let tool = input["tool_name"].as_str()?;
    if !matches!(tool, "Edit" | "Write" | "MultiEdit") {
        return None;
    }
    let p = PathBuf::from(input["tool_input"]["file_path"].as_str()?);
    Some(if p.is_absolute() {
        p
    } else {
        PathBuf::from(input["cwd"].as_str().unwrap_or(".")).join(p)
    })
}

fn hook_file(input: &Value) -> Option<PathBuf> {
    let tool = input["tool_name"].as_str()?;
    if !matches!(tool, "Edit" | "Write" | "MultiEdit") {
        return None;
    }
    let f = input["tool_input"]["file_path"].as_str()?;
    let p = PathBuf::from(f);
    let p = if p.is_absolute() {
        p
    } else {
        PathBuf::from(input["cwd"].as_str().unwrap_or(".")).join(p)
    };
    (is_luau(&p) || crate::robloxts::is_ts(&p)).then_some(p)
}

/// The project a changed file belongs to, when it is inside the agent's game code folder.
fn project_of(file: &Path, code: Option<&Path>) -> Option<PathBuf> {
    let code = code?;
    if !file.starts_with(code) {
        return None;
    }
    project_root(file, code.parent())
}

/// The game code folder and mission of an agent.
struct AgentWork {
    code: Option<PathBuf>,
    /// Employee and mission, when the agent works on one.
    mission: Option<(String, String)>,
    mission_dir: Option<PathBuf>,
    mission_checks: Vec<String>,
    label: String,
    game_id: Option<i64>,
}

fn agent_work(
    conn: &rusqlite::Connection,
    cfg: &Config,
    agent_id: i64,
) -> anyhow::Result<AgentWork> {
    let a = crate::agents::get(conn, agent_id)?;
    let g = match a.game_id {
        Some(id) => crate::games::get(conn, &id.to_string()).ok(),
        None => None,
    };
    let code = g
        .as_ref()
        .and_then(|g| crate::games::folders(cfg, g).get("code").cloned());
    let (mut mission_dir, mut mission_checks, mut mission) = (None, vec![], None);
    if let (Some(g), Some(emp), Some(m)) = (&g, &a.employee, &a.mission) {
        if let Some(env) = cfg.environment(&g.environment) {
            if let Ok(d) = crate::team::mission_dir(env, emp, m) {
                mission_dir = Some(d);
                mission = Some((emp.clone(), m.clone()));
            }
            if let Ok(m) = crate::team::mission(env, emp, m) {
                mission_checks = m.checks;
            }
        }
    }
    Ok(AgentWork {
        code,
        mission,
        mission_dir,
        mission_checks,
        label: a.label(),
        game_id: a.game_id,
    })
}

fn proofs(
    s: &WorkState,
    want: &[String],
    passed: bool,
    gave_up: bool,
    at: i64,
) -> crate::missionreport::Proofs {
    crate::missionreport::Proofs {
        at,
        passed,
        gave_up,
        checks: want.to_vec(),
        test: s.last_test.clone(),
        views: s.last_views.clone(),
    }
}

/// Handles one hook event. Returns the JSON to print for Claude Code (nothing: carry on).
pub fn on_hook(
    conn: &rusqlite::Connection,
    cfg: &Config,
    paths: &Paths,
    agent_id: i64,
    input: &Value,
    now: i64,
) -> anyhow::Result<Option<Value>> {
    if !cfg.checks.enabled {
        return Ok(None);
    }
    let event = input["hook_event_name"].as_str().unwrap_or_default();
    match event {
        "UserPromptSubmit" => {
            let mut s = load_state(paths, agent_id);
            if s.refusals > 0 {
                s.refusals = 0;
                save_state(paths, agent_id, &s)?;
            }
            Ok(None)
        }
        "PreToolUse" | "PostToolUse" => {
            if event == "PreToolUse" {
                // Keep the original of any file of the code folder, so the user can undo the mission.
                if let Some(f) = edited_file(input) {
                    let w = agent_work(conn, cfg, agent_id)?;
                    if let (Some((emp, m)), Some(code)) = (&w.mission, &w.code) {
                        if f.starts_with(code) {
                            let _ = crate::missionreport::remember_before(paths, emp, m, code, &f);
                        }
                    }
                }
            }
            let Some(file) = hook_file(input) else {
                return Ok(None);
            };
            let w = agent_work(conn, cfg, agent_id)?;
            let Some(root) = project_of(&file, w.code.as_deref()) else {
                return Ok(None);
            };
            let r = rel(&root, &file);
            if ignored(&r) || (!is_luau(&file) && !crate::robloxts::is_project(&root)) {
                return Ok(None);
            }
            let mut s = load_state(paths, agent_id);
            if s.root.as_deref() != Some(root.as_path()) {
                // Another project: start over.
                s = WorkState {
                    root: Some(root.clone()),
                    last_test: s.last_test,
                    last_views: s.last_views,
                    ..WorkState::default()
                };
            }
            let tools = tools(cfg, paths);
            let quick: Vec<String> = vec!["types".into(), "lint".into()];
            if event == "PreToolUse" {
                if let std::collections::btree_map::Entry::Vacant(e) = s.baseline.entry(r) {
                    let found = if file.is_file() {
                        run(
                            &tools,
                            paths,
                            &root,
                            &quick,
                            Some(std::slice::from_ref(&file)),
                        )
                        .findings
                    } else {
                        vec![]
                    };
                    e.insert(found);
                    save_state(paths, agent_id, &s)?;
                }
                return Ok(None);
            }
            // PostToolUse: the change is made.
            s.baseline.entry(r.clone()).or_default();
            if !s.dirty.contains(&r) {
                s.dirty.push(r.clone());
            }
            s.last_edit_at = now;
            save_state(paths, agent_id, &s)?;
            if !cfg.checks.after_edit || !file.is_file() {
                return Ok(None);
            }
            let rep = run(
                &tools,
                paths,
                &root,
                &quick,
                Some(std::slice::from_ref(&file)),
            );
            let mine: Vec<Finding> = rep
                .findings
                .iter()
                .filter(|f| f.file.as_deref() == Some(r.as_str()))
                .cloned()
                .collect();
            let new = new_findings(&s.baseline[&r], &mine);
            if new.is_empty() {
                return Ok(None);
            }
            let errors = new.iter().filter(|f| f.severity == Severity::Error).count();
            let text = format!(
                "RoVibe checked {r} after your change: {} new problem(s) you added (old ones are not listed).{}",
                new.len(),
                findings_text(&new, 12)
            );
            Ok(Some(if errors > 0 {
                json!({ "decision": "block", "reason": format!("{text}\nFix the errors before going on.") })
            } else {
                json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": text } })
            }))
        }
        "Stop" => {
            if !cfg.checks.gate {
                return Ok(None);
            }
            let mut s = load_state(paths, agent_id);
            if s.dirty.is_empty() {
                return Ok(None);
            }
            let _checking = crate::teamtalk::Checking::start(paths, agent_id);
            let w = agent_work(conn, cfg, agent_id)?;
            let want = wanted(cfg, &w.mission_checks);
            let v = verdict(cfg, paths, &s, &want);
            let date = crate::memory::today();
            if v.ok() {
                if let Some(d) = &w.mission_dir {
                    let _ = crate::util::write_atomic(
                        &d.join("VERIFICATION.md"),
                        verification_text(&v, &s, false, &date).as_bytes(),
                    );
                    let _ =
                        crate::missionreport::write_proofs(d, &proofs(&s, &want, true, false, now));
                }
                let _ = crate::journal::log(
                    conn,
                    &w.label,
                    w.game_id,
                    "checks.passed",
                    &json!({ "agent": agent_id, "checks": want, "files": s.dirty }),
                );
                s = WorkState {
                    root: s.root,
                    last_test: s.last_test,
                    last_views: s.last_views,
                    ..WorkState::default()
                };
                save_state(paths, agent_id, &s)?;
                return Ok(None);
            }
            if s.refusals >= cfg.checks.max_refusals {
                if let Some(d) = &w.mission_dir {
                    let _ = crate::util::write_atomic(
                        &d.join("VERIFICATION.md"),
                        verification_text(&v, &s, true, &date).as_bytes(),
                    );
                    let _ =
                        crate::missionreport::write_proofs(d, &proofs(&s, &want, false, true, now));
                }
                let _ = crate::journal::log(
                    conn,
                    &w.label,
                    w.game_id,
                    "checks.gave_up",
                    &json!({ "agent": agent_id, "checks": want, "problems": v.text(20) }),
                );
                s.refusals = 0;
                save_state(paths, agent_id, &s)?;
                return Ok(None);
            }
            s.refusals += 1;
            save_state(paths, agent_id, &s)?;
            // It goes on working: the status hook (which runs at the same time) must not leave it "done".
            let _ = crate::agents::update(
                conn,
                agent_id,
                &crate::agents::Change {
                    state: Some("working".into()),
                    last_message: Some(Some(format!(
                        "checks failing, fixing ({}/{})",
                        s.refusals, cfg.checks.max_refusals
                    ))),
                    ..crate::agents::Change::default()
                },
                now,
            );
            Ok(Some(json!({
                "decision": "block",
                "reason": format!(
                    "Not finished yet: RoVibe's checks for this work ({}) do not pass.\n{}\n\nFix this, then finish. \
                     Old problems that were there before you are not listed and do not block. If a check cannot pass \
                     for a reason outside your work, say why in your last answer (refusal {} of {}).",
                    want.join(", "),
                    v.text(15),
                    s.refusals,
                    cfg.checks.max_refusals
                )
            })))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_luau_lsp_lines() {
        let root = Path::new("/p");
        let out = "[INFO] Loading definitions file: @roblox - x\n\
/p/src/server/Main.server.luau [game/ServerScriptService/Server/Main](4,19): TypeError: Key 'totl' not found in table 'Rates'\n\
src/server/Main.server.luau(9,7): LocalUnused: Variable 'unused' is never used; prefix with '_' to silence\n\
/p/Packages/_Index/x/init.luau(1,1): TypeError: nope\n";
        let f = parse_luau_lsp(root, out);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].file.as_deref(), Some("src/server/Main.server.luau"));
        assert_eq!((f[0].line, f[0].col), (Some(4), Some(19)));
        assert_eq!(f[0].code, "TypeError");
        assert_eq!(f[0].severity, Severity::Error);
        assert_eq!(f[0].message, "Key 'totl' not found in table 'Rates'");
        assert_eq!(f[1].severity, Severity::Warning);
        assert_eq!(f[1].code, "LocalUnused");
    }

    #[test]
    fn parses_selene_and_stylua() {
        let root = Path::new("/p");
        let sel = r#"{"type":"Diagnostic","severity":"Error","code":"undefined_variable","message":"`gam` is not defined","primary_label":{"filename":"src/a.luau","span":{"start":0,"start_line":1,"start_column":21,"end":3,"end_line":1,"end_column":24},"message":""},"notes":[],"secondary_labels":[]}
{"type":"Summary","errors":1,"warnings":0,"parse_errors":0}"#;
        let f = parse_selene(root, sel);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].line, f[0].col), (Some(2), Some(22)));
        assert_eq!(f[0].severity, Severity::Error);
        let sty = r#"{"file":"src/b.luau","mismatches":[{"expected":"x","original":"y","original_start_line":3}]}"#;
        let f = parse_stylua(root, sty);
        assert_eq!(f[0].file.as_deref(), Some("src/b.luau"));
        assert_eq!(f[0].line, Some(4));
        assert_eq!(f[0].severity, Severity::Warning);
    }

    fn fd(msg: &str, line: u32) -> Finding {
        Finding {
            check: "types".into(),
            severity: Severity::Error,
            file: Some("a.luau".into()),
            line: Some(line),
            col: None,
            code: "TypeError".into(),
            message: msg.into(),
        }
    }

    #[test]
    fn only_new_problems_count() {
        let before = vec![fd("old", 3), fd("twice", 5)];
        // Lines moved: still old. One more "twice": new.
        let after = vec![
            fd("old", 9),
            fd("twice", 10),
            fd("twice", 11),
            fd("fresh", 2),
        ];
        let n = new_findings(&before, &after);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].message, "twice");
        assert_eq!(n[1].message, "fresh");
    }

    #[test]
    fn both_definition_syntaxes() {
        assert!(is_definitions("declare class Part extends BasePart\nend"));
        assert!(is_definitions(
            "declare extern type Part extends BasePart with\nend"
        ));
        assert!(!is_definitions("<html>404</html>"));
    }

    #[test]
    fn check_lists() {
        assert_eq!(
            parse_list(&["types,build".into(), "playtest".into(), "types".into()]).unwrap(),
            vec!["types", "build", "playtest"]
        );
        assert!(parse_list(&["typos".into()]).is_err());
        assert!(parse_list(&["none,types".into()]).is_err());
        let cfg = Config::default();
        assert_eq!(
            wanted(&cfg, &[]),
            vec!["types", "lint", "build", "perf", "unit"]
        );
        assert!(wanted(&cfg, &["none".into()]).is_empty());
    }

    #[test]
    fn proofs_after_the_last_change() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let cfg = Config::default();
        let mut s = WorkState {
            last_edit_at: 100,
            dirty: vec!["a.luau".into()],
            ..WorkState::default()
        };
        let want = vec!["playtest".to_string(), "views".to_string()];
        let v = verdict(&cfg, &paths, &s, &want);
        assert_eq!(v.missing.len(), 2);
        assert!(!v.ok());
        s.last_test = Some(Proof {
            at: 120,
            ok: false,
            summary: "1 error".into(),
            file: None,
        });
        s.last_views = Some(Proof {
            at: 90,
            ok: true,
            summary: "3 views".into(),
            file: None,
        });
        let v = verdict(&cfg, &paths, &s, &want);
        assert!(v.missing[0].contains("failed"));
        assert!(v.missing[1].contains("screenshots"));
        s.last_test.as_mut().unwrap().ok = true;
        s.last_views.as_mut().unwrap().at = 130;
        assert!(verdict(&cfg, &paths, &s, &want).ok());
        let t = verification_text(&verdict(&cfg, &paths, &s, &want), &s, false, "2026-12-16");
        assert!(t.contains("everything asked passed"));
        assert!(t.contains("## Play test"));
    }

    #[test]
    fn perf_findings_unit_tests_and_blink_outputs() {
        let root = Path::new("/p");
        let out = r#"[{"file":"src/server/Main.server.luau","line":4,"col":2,"severity":"warn","rule":"roblox::deprecated_wait","message":"wait() is deprecated, use task.wait()","fixable":true},{"file":"/p/Packages/_Index/x.luau","line":1,"col":1,"severity":"error","rule":"r","message":"m","fixable":false},{"file":"src/a.luau","line":9,"col":1,"severity":"allow","rule":"r","message":"m","fixable":false}]"#;
        let f = parse_luauperf(root, out);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].check, "perf");
        assert_eq!(f[0].severity, Severity::Warning);
        assert_eq!(f[0].code, "roblox::deprecated_wait");
        assert!(f[0].message.contains("--fix"));
        assert_eq!((f[0].line, f[0].col), (Some(4), Some(2)));

        let err = "[string \"tests/unit/Inventory.spec\"]:12: assertion failed!\n  at tests/unit/Inventory.spec.luau:12";
        assert_eq!(
            lune_location(
                root,
                "error at /p/tests/unit/Inventory.spec.luau:12: assertion failed!"
            ),
            Some(("tests/unit/Inventory.spec.luau".into(), 12))
        );
        assert!(lune_location(root, err).is_some());

        let b = "option ServerOutput = \"../server/Network.luau\"\noption ClientOutput = \"../client/Network.luau\"\noption Casing = Camel\nevent Hit {\n    From: Client,\n}";
        assert_eq!(
            blink_outputs(b),
            vec!["../server/Network.luau", "../client/Network.luau"]
        );

        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        std::fs::create_dir_all(r.join("network")).unwrap();
        std::fs::create_dir_all(r.join("tests/unit/inv")).unwrap();
        std::fs::write(r.join("tests/unit/inv/Bag.spec.luau"), "").unwrap();
        std::fs::write(r.join("tests/unit/helper.luau"), "").unwrap();
        assert_eq!(unit_tests(r), vec![r.join("tests/unit/inv/Bag.spec.luau")]);
        std::fs::write(
            r.join("network/remotes.blink"),
            "option ServerOutput = \"../src/Network.luau\"\n",
        )
        .unwrap();
        let p = blink_problems(r);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].file.as_deref(), Some("network/remotes.blink"));
        assert!(p[0].message.contains("blink remotes"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(r.join("src/Network.luau"), "").unwrap();
        assert!(blink_problems(r).is_empty());
    }

    #[test]
    fn luau_games_get_luau_lsp_as_their_language_server() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        let bin = dir.path().join("bin/luau-lsp");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut cfg = Config::default();
        cfg.checks.luau_lsp = bin.to_string_lossy().into_owned();
        cfg.studio.rojo = "/nowhere/rojo".into();
        let code = dir.path().join("code");
        std::fs::create_dir_all(&code).unwrap();
        let session = dir.path().join("session");
        // No Roblox types yet: nothing (the agent would see wrong errors on every Roblox call).
        assert!(lsp_plugin(&cfg, &paths, Some("luau"), &code, &session).is_none());
        let t = tools(&cfg, &paths);
        std::fs::create_dir_all(t.defs.parent().unwrap()).unwrap();
        std::fs::write(&t.defs, "declare extern type Instance with end\n").unwrap();
        let p = lsp_plugin(&cfg, &paths, None, &code, &session).unwrap();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(p.join(".lsp.json")).unwrap()).unwrap();
        let s = &v["luau"];
        assert_eq!(s["command"], json!(bin));
        assert_eq!(s["args"][0], "lsp");
        assert!(
            s["args"][1]
                .as_str()
                .unwrap()
                .starts_with("--definitions=@roblox=")
        );
        assert_eq!(s["extensionToLanguage"][".luau"], "luau");
        // Never `rojo sourcemap --watch` into the game's folder.
        assert_eq!(
            s["settings"]["luau-lsp"]["sourcemap"]["autogenerate"],
            false
        );
        assert!(p.join(".claude-plugin/plugin.json").is_file());
        assert!(!code.join("sourcemap.json").exists());
        // A roblox-ts game, or the setting off: no language server, and the old one is gone.
        assert!(lsp_plugin(&cfg, &paths, Some("roblox-ts"), &code, &session).is_none());
        assert!(!p.exists());
        cfg.checks.code_intelligence = false;
        assert!(lsp_plugin(&cfg, &paths, Some("luau"), &code, &session).is_none());
    }

    #[test]
    fn project_root_stops_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let code = dir.path().join("code");
        std::fs::create_dir_all(code.join("src/server")).unwrap();
        std::fs::write(code.join("default.project.json"), "{}").unwrap();
        let f = code.join("src/server/a.luau");
        assert_eq!(project_root(&f, Some(dir.path())), Some(code.clone()));
        std::fs::remove_file(code.join("default.project.json")).unwrap();
        assert_eq!(project_root(&f, Some(dir.path())), None);
        assert!(is_luau(&f));
        assert!(!is_luau(&code.join("x.json")));
        assert_eq!(project_of(&f, Some(&code)), None);
    }

    /// The whole loop with the real tools (skipped when luau-lsp or rojo is not installed).
    #[test]
    fn hooks_baseline_feedback_and_gate() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        let conn = crate::db::open_in_memory().unwrap();
        let mut cfg = Config::default();
        cfg.environments.push(crate::config::Environment::new(
            "main",
            &dir.path().to_string_lossy(),
        ));
        cfg.active_environment = Some("main".into());
        cfg.checks.default = vec!["types".into(), "build".into()];
        let t = tools(&cfg, &paths);
        if t.luau_lsp.is_none() || t.rojo.is_none() {
            eprintln!("luau-lsp or rojo not installed: skipped");
            return;
        }
        // Roblox types: a tiny stand-in is enough here (no network in tests).
        std::fs::create_dir_all(t.defs.parent().unwrap()).unwrap();
        std::fs::write(&t.defs, "declare class Instance\n    Name: string\nend\n").unwrap();
        let g = crate::games::add(
            &conn,
            &cfg,
            crate::games::NewGame {
                name: "Boat Race".into(),
                ..crate::games::NewGame::default()
            },
        )
        .unwrap();
        let code = crate::games::folders(&cfg, &g)["code"].clone();
        std::fs::create_dir_all(code.join("src/shared")).unwrap();
        std::fs::write(
            code.join("default.project.json"),
            r#"{"name":"t","tree":{"$className":"DataModel","ReplicatedStorage":{"Shared":{"$path":"src/shared"}}}}"#,
        )
        .unwrap();
        let file = code.join("src/shared/Rates.luau");
        // An old problem, there before the agent.
        std::fs::write(&file, "--!strict\nlocal x: number = \"old\"\nreturn {}\n").unwrap();
        let a = crate::agents::create(
            &conn,
            &crate::agents::NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                backend: "claude-bg".into(),
                ..crate::agents::NewAgent::default()
            },
            100,
        )
        .unwrap();
        let ev = |event: &str, now: i64| {
            let input = json!({
                "hook_event_name": event, "tool_name": "Edit",
                "tool_input": { "file_path": file.to_string_lossy() }, "cwd": code.to_string_lossy(),
            });
            on_hook(&conn, &cfg, &paths, a.id, &input, now).unwrap()
        };
        assert_eq!(ev("PreToolUse", 200), None);
        let st = load_state(&paths, a.id);
        assert_eq!(st.baseline["src/shared/Rates.luau"].len(), 2, "{st:?}");
        // The agent adds an error.
        std::fs::write(
            &file,
            "--!strict\nlocal x: number = \"old\"\nlocal y: string = 3\nreturn {}\n",
        )
        .unwrap();
        let out = ev("PostToolUse", 210).unwrap();
        assert_eq!(out["decision"], "block");
        let reason = out["reason"].as_str().unwrap();
        assert!(reason.contains(":3:"), "{reason}");
        assert!(!reason.contains(":2:"), "old problem listed: {reason}");
        // Stop is refused while it remains.
        let stop = json!({ "hook_event_name": "Stop" });
        let out = on_hook(&conn, &cfg, &paths, a.id, &stop, 220)
            .unwrap()
            .unwrap();
        assert_eq!(out["decision"], "block");
        assert_eq!(crate::agents::get(&conn, a.id).unwrap().state, "working");
        assert_eq!(load_state(&paths, a.id).refusals, 1);
        // Fixed (the old problem stays): the stop goes through and the work starts over clean.
        std::fs::write(&file, "--!strict\nlocal x: number = \"old\"\nreturn {}\n").unwrap();
        assert_eq!(ev("PostToolUse", 230), None);
        assert_eq!(
            on_hook(&conn, &cfg, &paths, a.id, &stop, 240).unwrap(),
            None
        );
        let st = load_state(&paths, a.id);
        assert!(st.dirty.is_empty() && st.refusals == 0);
        // Nothing changed since: a stop is not checked again.
        assert_eq!(
            on_hook(&conn, &cfg, &paths, a.id, &stop, 250).unwrap(),
            None
        );
        // A broken project blocks until the refusals run out.
        std::fs::write(
            &file,
            "--!strict\nlocal x: number = \"old\"\nreturn {}\nlocal z: string = 1\n",
        )
        .unwrap();
        assert!(ev("PostToolUse", 260).is_some());
        for _ in 0..cfg.checks.max_refusals {
            assert!(
                on_hook(&conn, &cfg, &paths, a.id, &stop, 270)
                    .unwrap()
                    .is_some()
            );
        }
        assert_eq!(
            on_hook(&conn, &cfg, &paths, a.id, &stop, 280).unwrap(),
            None
        );
        // A file outside the game's code folder is not the checks' business.
        let other = json!({ "hook_event_name": "PostToolUse", "tool_name": "Write",
            "tool_input": { "file_path": "/tmp/elsewhere.luau" } });
        assert_eq!(
            on_hook(&conn, &cfg, &paths, a.id, &other, 290).unwrap(),
            None
        );
    }

    /// A TypeScript game gets the same loop, with its compiler (a stand-in here) as the type check.
    #[cfg(unix)]
    #[test]
    fn typescript_edits_are_checked_and_gated() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        let conn = crate::db::open_in_memory().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(crate::config::Environment::new(
            "main",
            &dir.path().to_string_lossy(),
        ))
        .unwrap();
        cfg.studio.rojo = "/nowhere/rojo".into();
        let g = crate::games::add(
            &conn,
            &cfg,
            crate::games::NewGame {
                name: "Boat Race".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let (g, _) = crate::langsetup::choose(&conn, &cfg, &g, "roblox-ts").unwrap();
        let code = crate::games::folders(&cfg, &g)["code"].clone();
        let rbxtsc = code.join("node_modules/.bin/rbxtsc");
        std::fs::create_dir_all(rbxtsc.parent().unwrap()).unwrap();
        let compiler = |body: &str| {
            std::fs::write(&rbxtsc, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&rbxtsc, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let a = crate::agents::create(
            &conn,
            &crate::agents::NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                backend: "claude-bg".into(),
                ..Default::default()
            },
            100,
        )
        .unwrap();
        let file = code.join("src/shared/module.ts");
        let hook = |event: &str, now: i64| {
            let input = json!({ "hook_event_name": event, "tool_name": "Edit",
                "tool_input": { "file_path": file.to_string_lossy() } });
            on_hook(&conn, &cfg, &paths, a.id, &input, now).unwrap()
        };
        compiler("exit 0");
        assert_eq!(hook("PreToolUse", 200), None);
        compiler("echo 'src/shared/module.ts:3:5 - error TS2322: boom'; exit 1");
        let out = hook("PostToolUse", 210).unwrap();
        assert_eq!(out["decision"], "block");
        assert!(out["reason"].as_str().unwrap().contains("module.ts:3:5"));
        // An error the change causes in a file the agent did not touch still stops the build.
        compiler("echo 'src/server/main.server.ts:1:1 - error TS2305: gone'; exit 1");
        assert_eq!(hook("PostToolUse", 220), None);
        let out = hook("Stop", 230).unwrap();
        assert!(out["reason"].as_str().unwrap().contains("main.server.ts"));
        compiler("exit 0");
        assert_eq!(hook("Stop", 240), None);
        assert!(load_state(&paths, a.id).dirty.is_empty());
    }

    /// Before a mission's first edit of a file of the code folder, its original is kept for undo.
    #[test]
    fn mission_edits_keep_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(&dir.path().join("home"));
        let conn = crate::db::open_in_memory().unwrap();
        let mut cfg = Config::default();
        cfg.environments.push(crate::config::Environment::new(
            "main",
            &dir.path().to_string_lossy(),
        ));
        cfg.active_environment = Some("main".into());
        let env = cfg.environments[0].clone();
        let g = crate::games::add(
            &conn,
            &cfg,
            crate::games::NewGame {
                name: "Boat Race".into(),
                ..crate::games::NewGame::default()
            },
        )
        .unwrap();
        crate::team::hire(
            &env,
            &crate::team::Hire {
                name: "Lea".into(),
                cli: "claude".into(),
                expectation: "Code.".into(),
                ..Default::default()
            },
            "en",
            false,
        )
        .unwrap();
        let m = crate::team::create_mission(
            &env,
            "lea",
            &crate::team::NewMission {
                title: "Shop".into(),
                instruction: "Make the shop".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let a = crate::agents::create(
            &conn,
            &crate::agents::NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                backend: "claude-bg".into(),
                employee: Some("lea".into()),
                mission: Some(m.id.clone()),
                ..crate::agents::NewAgent::default()
            },
            100,
        )
        .unwrap();
        let code = crate::games::folders(&cfg, &g)["code"].clone();
        std::fs::create_dir_all(&code).unwrap();
        let file = code.join("default.project.json");
        std::fs::write(&file, "{}\n").unwrap();
        let input = json!({ "hook_event_name": "PreToolUse", "tool_name": "Write",
            "tool_input": { "file_path": file.to_string_lossy() } });
        on_hook(&conn, &cfg, &paths, a.id, &input, 200).unwrap();
        std::fs::write(&file, "{\"name\": \"x\"}\n").unwrap();
        let f = crate::missionreport::changed_files(&paths, "lea", &m.id);
        assert_eq!(f.len(), 1);
        assert_eq!(
            (f[0].rel.as_str(), f[0].status),
            ("default.project.json", "changed")
        );
        let r = crate::missionreport::report(&env, &paths, Some(&conn), "lea", &m.id).unwrap();
        assert_eq!(r.verdict, crate::missionreport::Verdict::Unchecked);
        crate::missionreport::send_back(&env, "lea", &m.id, "The button is too small", false)
            .unwrap();
        let m2 = crate::team::mission(&env, "lea", &m.id).unwrap();
        assert!(m2.instruction.contains("## Feedback"), "{}", m2.instruction);
        assert!(m2.instruction.contains("too small"));
        assert_eq!(m2.state, "open");
    }

    #[test]
    fn studio_lines_back_to_files() {
        let sm = json!({"name":"g","className":"DataModel","children":[
            {"name":"ServerScriptService","className":"ServerScriptService","children":[
                {"name":"Server","className":"Folder","filePaths":["src/server"],"children":[
                    {"name":"Main","className":"Script","filePaths":["src/server/Main.server.luau"]}]}]},
            {"name":"StarterPlayer","className":"StarterPlayer","children":[
                {"name":"StarterPlayerScripts","className":"StarterPlayerScripts","children":[
                    {"name":"Client","className":"LocalScript","filePaths":["src/client/init.client.luau"],"children":[
                        {"name":"Ui","className":"ModuleScript","filePaths":["src/client/Ui.luau"]}]}]}]},
            {"name":"ReplicatedStorage","className":"ReplicatedStorage","children":[
                {"name":"Packages","className":"Folder","children":[
                    {"name":"Promise","className":"ModuleScript","filePaths":["Packages/Promise.lua"]}]}]}]});
        let items = script_items(&sm);
        assert_eq!(items.len(), 3);
        assert_eq!(
            items[0].classes,
            vec!["ServerScriptService", "Folder", "Script"]
        );
        let files = script_files(&items);
        assert_eq!(
            locate(
                "ServerScriptService.Server.Main:12: attempt to index nil with 'Destroy'",
                &files
            ),
            Some(("src/server/Main.server.luau".into(), 12))
        );
        assert_eq!(
            locate("Script 'ServerScriptService.Server.Main', Line 7", &files),
            Some(("src/server/Main.server.luau".into(), 7))
        );
        assert_eq!(
            locate("Players.Builder.PlayerScripts.Client.Ui:3: boom", &files),
            Some(("src/client/Ui.luau".into(), 3))
        );
        assert_eq!(locate("Infinite yield possible on 'x'", &files), None);
        assert_eq!(locate("Workspace.Part:abc: x", &files), None);
    }
}
