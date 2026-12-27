//! Play tests, Studio's errors and saved camera views, through the Studio MCP server (checks.rs keeps
//! the proofs). Each tool is one call for the agent instead of a dozen Studio calls:
//!
//! - `studio_errors`: errors and warnings of the Output, deduplicated, each with its file and line in
//!   the code folder (`rojo sourcemap` turns `ServerScriptService.Server.Main:12` back into a file).
//! - `studio_test`: puts the code folder's scripts into the open place, starts a play test, runs a
//!   scenario (or waits), collects server and client errors, takes a screenshot, stops, and writes a
//!   report in the game's captures folder.
//! - `studio_views`: camera views saved per game (`captures/views.json`), captured together before and
//!   after a change.
//!
//! Values come back from Luau between markers (`<<RV>>…<</RV>>`, JSON inside), whatever the Studio MCP
//! server wraps around a script's return value.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, bail};
use rovibe_core::checks;
use rovibe_core::games::{self, Game};
use rovibe_core::locks::{self, Resource};
use rovibe_core::procs::ProcId;
use rovibe_core::robloxts;
use rovibe_core::util::{now, stamp};
use rovibe_core::{Ctx, journal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::studio_client::StudioMcp;

const MARK_A: &str = "<<RV>>";
const MARK_B: &str = "<</RV>>";
/// Largest code sent to Studio in one call when putting the scripts into the place.
const SYNC_BATCH: usize = 150_000;
/// How long a play test may take to start.
const PLAY_START: Duration = Duration::from_secs(45);

pub(crate) fn lock_ctx(ctx: &Mutex<Ctx>) -> anyhow::Result<std::sync::MutexGuard<'_, Ctx>> {
    ctx.lock()
        .map_err(|_| anyhow::anyhow!("internal lock poisoned"))
}

/// A Luau long string holding `s` (`[==[…]==]` with a level `s` does not close).
pub fn long_string(s: &str) -> String {
    let mut eq = 1;
    loop {
        let close = format!("]{}]", "=".repeat(eq));
        if !s.contains(&close) {
            return format!("[{}[\n{s}{close}", "=".repeat(eq));
        }
        eq += 1;
    }
}

/// Wraps a Luau body that `return`s a value: the value comes back as JSON between markers, an error as
/// `{"__error": "..."}`.
pub fn wrap(body: &str) -> String {
    format!(
        "local __HS = game:GetService(\"HttpService\")\nlocal __ok, __v = pcall(function()\n{body}\nend)\n\
         if not __ok then return \"{MARK_A}\" .. __HS:JSONEncode({{ __error = tostring(__v) }}) .. \"{MARK_B}\" end\n\
         return \"{MARK_A}\" .. __HS:JSONEncode(__v) .. \"{MARK_B}\""
    )
}

/// The marked value in a Studio answer (the text may be JSON-escaped by the server).
pub fn marked(texts: &[String]) -> Option<Value> {
    let find = |t: &str| -> Option<Value> {
        let a = t.find(MARK_A)? + MARK_A.len();
        let b = a + t[a..].find(MARK_B)?;
        serde_json::from_str(&t[a..b]).ok()
    };
    for t in texts {
        if let Some(v) = find(t) {
            return Some(v);
        }
        // Escaped once more ("\"<<RV>>{\\\"a\\\":1}<</RV>>\"" or inside a JSON object).
        if let Ok(s) = serde_json::from_str::<String>(t.trim()) {
            if let Some(v) = find(&s) {
                return Some(v);
            }
        }
        if let Ok(v) = serde_json::from_str::<Value>(t.trim()) {
            let mut found = None;
            walk_strings(&v, &mut |s| {
                if found.is_none() {
                    found = find(s);
                }
            });
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

fn walk_strings(v: &Value, f: &mut dyn FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|x| walk_strings(x, f)),
        Value::Object(o) => o.values().for_each(|x| walk_strings(x, f)),
        _ => {}
    }
}

/// Runs wrapped Luau and returns its value (a Luau error is an `Err`).
pub(crate) async fn eval(
    m: &StudioMcp,
    studio_id: &str,
    datamodel: &str,
    body: &str,
    timeout: Duration,
) -> anyhow::Result<Value> {
    let texts = m
        .execute_luau(studio_id, datamodel, &wrap(body), timeout)
        .await?;
    let v = marked(&texts).with_context(|| {
        format!(
            "unexpected answer from Studio: {}",
            texts.join(" ").chars().take(300).collect::<String>()
        )
    })?;
    if let Some(e) = v.get("__error").and_then(|e| e.as_str()) {
        bail!("Luau error in {datamodel}: {e}");
    }
    Ok(v)
}

// ---------------------------------------------------------------------------------------------
// The caller's place

pub(crate) struct Session {
    pub game: Game,
    pub kind: String,
    pub studio_id: String,
    pub root: Option<PathBuf>,
    pub captures: PathBuf,
    pub mcp: PathBuf,
}

/// The place this agent opened (`studio_switch`), while it holds the studio lock.
pub(crate) fn own_session(ctx: &Mutex<Ctx>) -> anyhow::Result<Session> {
    let c = lock_ctx(ctx)?;
    let me = ProcId::current();
    if locks::held(&c.db, Resource::Studio, me)?.is_none() {
        bail!(
            "take the studio lock (lock_acquire studio) and open your game (studio_switch) first"
        );
    }
    let s = locks::open_session(&c.db, Some(me))?
        .context("open your game in Studio with studio_switch first")?;
    let gid = s.game_id.context("the open place belongs to no game")?;
    let game = games::get(&c.db, &gid.to_string())?;
    let folders = games::folders(&c.config, &game);
    let code = folders.get("code").cloned();
    let root = code
        .as_deref()
        .and_then(|d| checks::project_root(d, d.parent()));
    let captures = folders
        .get("captures")
        .cloned()
        .context("this game has no captures folder")?;
    Ok(Session {
        game,
        kind: s.kind,
        studio_id: s.studio_id,
        root,
        captures,
        mcp: c.config.studio.studio_mcp_command(),
    })
}

/// The project's scripts and their files, from a fresh `rojo sourcemap`.
pub(crate) fn project_scripts(
    ctx: &Mutex<Ctx>,
    root: &Path,
) -> anyhow::Result<Vec<checks::ScriptItem>> {
    let (cfg, paths) = {
        let c = lock_ctx(ctx)?;
        (c.config.clone(), c.paths.clone())
    };
    let tools = checks::tools(&cfg, &paths);
    let sm = checks::sourcemap(&tools, &paths, root)?;
    let v: Value = serde_json::from_str(&std::fs::read_to_string(sm)?)?;
    Ok(checks::script_items(&v))
}

// ---------------------------------------------------------------------------------------------
// Output → errors

const LOGS_LUA: &str = r#"local out = {}
local hist = game:GetService("LogService"):GetLogHistory()
for i = math.max(1, #hist - 500), #hist do
	local m = hist[i]
	local t = m.messageType.Name
	local msg = m.message
	if t == "MessageError" or t == "MessageWarning" or string.sub(msg, 1, 8) == "Script '" then
		table.insert(out, { m = string.sub(msg, 1, 2000), t = t, ts = m.timestamp })
	end
end
return out"#;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct LogEntry {
    m: String,
    t: String,
    #[serde(default)]
    ts: f64,
}

/// One problem of the Output, as many times as it happened.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StudioProblem {
    /// `server`, `client` or `edit`.
    pub context: String,
    /// `error` or `warning`.
    pub kind: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub count: u32,
}

/// Turns Output lines into problems: duplicates counted once, stack lines (`Script '…', Line n`) give
/// the file of the error above them when its own text did not.
fn problems(
    entries: &[(String, LogEntry)],
    files: &BTreeMap<String, String>,
) -> Vec<StudioProblem> {
    let mut out: Vec<StudioProblem> = vec![];
    let mut last: Option<usize> = None;
    for (context, e) in entries {
        if e.m.starts_with("Script '") {
            if let (Some(i), Some((f, l))) = (last, checks::locate(&e.m, files)) {
                if out[i].file.is_none() {
                    out[i].file = Some(f);
                    out[i].line = Some(l);
                }
            }
            continue;
        }
        let kind = if e.t == "MessageError" {
            "error"
        } else {
            "warning"
        };
        let (file, line) = match checks::locate(&e.m, files) {
            Some((f, l)) => (Some(f), Some(l)),
            None => (None, None),
        };
        if let Some(i) = out
            .iter()
            .position(|p| p.context == *context && p.kind == kind && p.message == e.m)
        {
            out[i].count += 1;
            last = Some(i);
            continue;
        }
        out.push(StudioProblem {
            context: context.clone(),
            kind: kind.into(),
            message: e.m.clone(),
            file,
            line,
            count: 1,
        });
        last = Some(out.len() - 1);
    }
    out
}

fn problems_text(ps: &[StudioProblem], max: usize) -> String {
    let mut out = String::new();
    let mut sorted: Vec<&StudioProblem> = ps.iter().collect();
    sorted.sort_by_key(|p| (p.kind != "error", p.context.clone()));
    for p in sorted.iter().take(max) {
        let at = match (&p.file, p.line) {
            (Some(f), Some(l)) => format!(" ({f}:{l})"),
            _ => String::new(),
        };
        let times = if p.count > 1 {
            format!(" ×{}", p.count)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "\n- [{} {}]{at}{times} {}",
            p.context,
            p.kind,
            p.message.lines().next().unwrap_or_default()
        ));
    }
    if sorted.len() > max {
        out.push_str(&format!("\n- … and {} more", sorted.len() - max));
    }
    out
}

async fn logs_of(m: &StudioMcp, studio_id: &str, datamodel: &str) -> anyhow::Result<Vec<LogEntry>> {
    let v = eval(m, studio_id, datamodel, LOGS_LUA, Duration::from_secs(30)).await?;
    // An empty Luau table encodes as [] (or {}).
    if v.as_object().is_some_and(|o| o.is_empty()) {
        return Ok(vec![]);
    }
    Ok(serde_json::from_value(v)?)
}

/// The server's recent errors and warnings, each with a key (time, text) to tell new lines from old.
pub(crate) async fn server_log(
    m: &StudioMcp,
    studio_id: &str,
) -> anyhow::Result<Vec<(String, String, LogEntry)>> {
    Ok(logs_of(m, studio_id, "Server")
        .await?
        .into_iter()
        .map(|e| (format!("{}", e.ts), e.m.clone(), e))
        .collect())
}

/// Server Output lines as problems (file:line when the script is the code folder's).
pub(crate) fn server_problems(
    entries: &[LogEntry],
    files: &BTreeMap<String, String>,
) -> Vec<StudioProblem> {
    let e: Vec<(String, LogEntry)> = entries
        .iter()
        .map(|e| ("server".to_string(), e.clone()))
        .collect();
    problems(&e, files)
}

/// Last Output time already reported per place and data model (`studio_errors` without `all`).
static SEEN: Mutex<Option<HashMap<String, f64>>> = Mutex::new(None);

pub async fn studio_errors(ctx: &Mutex<Ctx>, all: bool) -> anyhow::Result<Value> {
    let s = own_session(ctx)?;
    let files = match &s.root {
        Some(r) => checks::script_files(&project_scripts(ctx, r).unwrap_or_default()),
        None => BTreeMap::new(),
    };
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
    let mut entries = vec![];
    let mut playing = false;
    for (dm, name) in [("Server", "server"), ("Client", "client")] {
        if let Ok(l) = logs_of(&m, &s.studio_id, dm).await {
            playing = true;
            entries.extend(l.into_iter().map(|e| (name.to_string(), e)));
        }
    }
    if !playing {
        entries.extend(
            logs_of(&m, &s.studio_id, "Edit")
                .await?
                .into_iter()
                .map(|e| ("edit".to_string(), e)),
        );
    }
    m.close().await;
    {
        let mut seen = SEEN.lock().map_err(|_| anyhow::anyhow!("lock poisoned"))?;
        let seen = seen.get_or_insert_with(HashMap::new);
        let key = |c: &str| format!("{}/{c}", s.studio_id);
        let before: HashMap<String, f64> = seen.clone();
        if !all {
            entries.retain(|(c, e)| e.ts > before.get(&key(c)).copied().unwrap_or(f64::MIN));
        }
        for (c, e) in &entries {
            let k = key(c);
            let v = seen.entry(k).or_insert(f64::MIN);
            if e.ts > *v {
                *v = e.ts;
            }
        }
    }
    let ps = problems(&entries, &files);
    let errors = ps.iter().filter(|p| p.kind == "error").count();
    Ok(json!({
        "game": s.game.slug,
        "playing": playing,
        "errors": errors,
        "warnings": ps.len() - errors,
        "summary": if ps.is_empty() {
            "no errors or warnings".to_string()
        } else {
            format!("{errors} error(s), {} warning(s){}", ps.len() - errors, problems_text(&ps, 25))
        },
        "problems": ps,
    }))
}

// ---------------------------------------------------------------------------------------------
// The code folder's scripts into the open place

const SYNC_LUA: &str = r#"local items = __HS:JSONDecode(__ITEMS)
local updated, created, skipped = 0, 0, {}
for _, it in ipairs(items) do
	local parent = game
	local ok = true
	for i, name in ipairs(it.p) do
		local cls = it.c[i]
		local child
		if i == 1 then
			local found, svc = pcall(function() return game:GetService(name) end)
			child = (found and svc) or game:FindFirstChild(name)
		else
			child = parent:FindFirstChild(name)
		end
		if not child then
			if cls == "Folder" or cls == "Script" or cls == "LocalScript" or cls == "ModuleScript" then
				child = Instance.new(cls)
				child.Name = name
				child.Parent = parent
				created += 1
			else
				ok = false
				break
			end
		end
		parent = child
	end
	if ok and parent:IsA("LuaSourceContainer") then
		if parent.Source ~= it.s then
			parent.Source = it.s
			updated += 1
		end
	else
		table.insert(skipped, table.concat(it.p, "."))
	end
end
return { updated = updated, created = created, skipped = skipped }"#;

#[derive(Debug, Default, Serialize)]
pub struct Synced {
    pub updated: u64,
    pub created: u64,
    pub skipped: Vec<String>,
}

/// Puts each script's file into the open place (changed ones only; nothing is deleted).
pub(crate) async fn sync_code(
    m: &StudioMcp,
    studio_id: &str,
    root: &Path,
    items: &[checks::ScriptItem],
) -> anyhow::Result<Synced> {
    let mut batches: Vec<Vec<Value>> = vec![vec![]];
    let mut size = 0;
    for it in items {
        let Ok(src) = std::fs::read_to_string(root.join(&it.file)) else {
            continue;
        };
        if size + src.len() > SYNC_BATCH && !batches.last().is_some_and(|b| b.is_empty()) {
            batches.push(vec![]);
            size = 0;
        }
        size += src.len();
        if let Some(b) = batches.last_mut() {
            b.push(json!({ "p": it.path, "c": it.classes, "s": src }));
        }
    }
    let mut total = Synced::default();
    for b in batches.into_iter().filter(|b| !b.is_empty()) {
        let payload = serde_json::to_string(&b)?;
        let body = format!("local __ITEMS = {}\n{}", long_string(&payload), SYNC_LUA);
        let v = eval(m, studio_id, "Edit", &body, Duration::from_secs(60)).await?;
        total.updated += v["updated"].as_u64().unwrap_or(0);
        total.created += v["created"].as_u64().unwrap_or(0);
        total.skipped.extend(
            v["skipped"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_string)),
        );
    }
    Ok(total)
}

// ---------------------------------------------------------------------------------------------
// Play tests

#[derive(Debug, Default, Clone)]
pub struct TestArgs {
    /// A scenario file (relative to the code folder, or a name in its `tests/` folder).
    pub scenario: Option<String>,
    /// Inline scenario code (runs on the server).
    pub code: Option<String>,
    pub seconds: Option<u64>,
    pub capture: Option<bool>,
    pub sync_code: Option<bool>,
}

/// The scenario's Luau: a file or inline code. A scenario runs on the server during the play test and
/// may `return { ok = false, message = "…" }` (or `false`, or a message); an error fails it.
pub(crate) fn scenario_code(s: &Session, a: &TestArgs) -> anyhow::Result<Option<(String, String)>> {
    if let Some(c) = &a.code {
        return Ok(Some(("inline".into(), c.clone())));
    }
    let Some(name) = &a.scenario else {
        return Ok(None);
    };
    let root = s
        .root
        .as_ref()
        .context("this game has no Rojo project: give the scenario as code")?;
    let candidates = [
        root.join(name),
        root.join("tests").join(name),
        root.join("tests").join(format!("{name}.scenario.luau")),
        root.join("tests").join(format!("{name}.luau")),
    ];
    let f = candidates.iter().find(|f| f.is_file()).with_context(|| {
        format!(
            "no scenario « {name} » (looked in {})",
            root.join("tests").display()
        )
    })?;
    Ok(Some((
        f.strip_prefix(root)
            .unwrap_or(f)
            .to_string_lossy()
            .into_owned(),
        std::fs::read_to_string(f)?,
    )))
}

const SCENARIO_WRAP: &str = r#"local function __scenario()
__CODE
end
local res = __scenario()
if type(res) == "table" then
	return { ok = res.ok ~= false, message = tostring(res.message or "") }
elseif res == false then
	return { ok = false, message = "the scenario returned false" }
elseif res ~= nil then
	return { ok = true, message = tostring(res) }
end
return { ok = true, message = "" }"#;

/// What a play test found.
#[derive(Debug, Serialize)]
pub struct TestReport {
    pub game: String,
    pub ok: bool,
    pub summary: String,
    pub synced: Option<Synced>,
    pub scenario: Option<String>,
    pub scenario_ok: Option<bool>,
    pub scenario_message: Option<String>,
    pub problems: Vec<StudioProblem>,
    pub folder: PathBuf,
    pub screenshots: Vec<PathBuf>,
    pub seconds: u64,
}

pub(crate) fn image_ext(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// Starts a play test (stopping one left running) and waits until the game's server runs and its scripts
/// had two seconds to start.
pub(crate) async fn start_play(m: &StudioMcp, studio_id: &str) -> anyhow::Result<()> {
    if m.play(studio_id, true).await.is_err() {
        let _ = m.play(studio_id, false).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        m.play(studio_id, true).await?;
    }
    let started = std::time::Instant::now();
    loop {
        let ready = eval(
            m,
            studio_id,
            "Server",
            "return game:GetService(\"RunService\"):IsRunning()",
            Duration::from_secs(10),
        )
        .await;
        if matches!(ready, Ok(Value::Bool(true))) {
            break;
        }
        if started.elapsed() > PLAY_START {
            bail!(
                "the play test did not start within {} s",
                PLAY_START.as_secs()
            );
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    // Let the game's scripts start.
    tokio::time::sleep(Duration::from_secs(2)).await;
    Ok(())
}

pub async fn studio_test(
    ctx: &Mutex<Ctx>,
    a: TestArgs,
) -> anyhow::Result<(TestReport, Vec<(Vec<u8>, String)>)> {
    let s = own_session(ctx)?;
    let scenario = scenario_code(&s, &a)?;
    let seconds = a.seconds.unwrap_or(10).clamp(1, 120);
    let call_timeout = Duration::from_secs(seconds + 90);
    if let Some(r) = s.root.clone().filter(|r| robloxts::is_project(r)) {
        // What Studio gets is `out/`: a test on an older build would prove nothing.
        let errors = tokio::task::spawn_blocking(move || robloxts::compile(&r)).await??;
        if !errors.is_empty() {
            bail!(
                "no play test: the TypeScript does not compile ({} error(s)):{}",
                errors.len(),
                checks::findings_text(&errors, 15)
            );
        }
    }
    let items = match &s.root {
        Some(r) => project_scripts(ctx, r).unwrap_or_default(),
        None => vec![],
    };
    let files = checks::script_files(&items);
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;

    // The code folder's scripts into the place (never into the cloud place).
    let synced = if a.sync_code.unwrap_or(true) && s.kind != "cloud" && !items.is_empty() {
        match &s.root {
            Some(r) => Some(sync_code(&m, &s.studio_id, r, &items).await?),
            None => None,
        }
    } else {
        None
    };

    let started = std::time::Instant::now();
    let run = async {
        start_play(&m, &s.studio_id).await?;
        let outcome = match &scenario {
            Some((_, code)) => {
                let body = SCENARIO_WRAP.replace("__CODE", code);
                Some(
                    match eval(&m, &s.studio_id, "Server", &body, call_timeout).await {
                        Ok(v) => (
                            v["ok"].as_bool().unwrap_or(false),
                            v["message"].as_str().unwrap_or_default().to_string(),
                        ),
                        Err(e) => (false, format!("{e:#}")),
                    },
                )
            }
            None => {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                None
            }
        };
        let mut entries = vec![];
        for (dm, name) in [("Server", "server"), ("Client", "client")] {
            if let Ok(l) = logs_of(&m, &s.studio_id, dm).await {
                entries.extend(l.into_iter().map(|e| (name.to_string(), e)));
            }
        }
        let shots = if a.capture.unwrap_or(true) {
            m.capture(&s.studio_id, "rovibe-test")
                .await
                .map(|(i, _)| i)
                .unwrap_or_default()
        } else {
            vec![]
        };
        Ok::<_, anyhow::Error>((outcome, entries, shots))
    }
    .await;
    // Always stop the play test.
    let stopped = m.play(&s.studio_id, false).await;
    m.close().await;
    let (outcome, entries, shots) = run?;
    if let Err(e) = stopped {
        eprintln!("rovibe: stopping the play test: {e:#}");
    }

    let problems = problems(&entries, &files);
    let errors = problems.iter().filter(|p| p.kind == "error").count();
    let scenario_ok = outcome.as_ref().map(|o| o.0);
    let ok = errors == 0 && scenario_ok != Some(false);
    let folder = s
        .captures
        .join("tests")
        .join(format!("{}-{}", stamp(now()), s.game.slug));
    std::fs::create_dir_all(&folder)?;
    let mut screenshots = vec![];
    for (i, (bytes, mime)) in shots.iter().enumerate() {
        let f = folder.join(format!("screen-{}.{}", i + 1, image_ext(mime)));
        std::fs::write(&f, bytes)?;
        screenshots.push(f);
    }
    let mut summary = format!(
        "{} — {errors} error(s), {} warning(s){}",
        if ok { "passed" } else { "FAILED" },
        problems.len() - errors,
        match (&scenario, &outcome) {
            (Some((name, _)), Some((true, msg))) => format!(
                ", scenario {name} passed{}",
                if msg.is_empty() {
                    String::new()
                } else {
                    format!(": {msg}")
                }
            ),
            (Some((name, _)), Some((false, msg))) => format!(", scenario {name} FAILED: {msg}"),
            _ => format!(", {seconds} s of play"),
        }
    );
    if !problems.is_empty() {
        summary.push_str(&problems_text(&problems, 20));
    }
    let report = TestReport {
        game: s.game.slug.clone(),
        ok,
        summary,
        synced,
        scenario: scenario.as_ref().map(|s| s.0.clone()),
        scenario_ok,
        scenario_message: outcome.map(|o| o.1),
        problems,
        folder: folder.clone(),
        screenshots,
        seconds: started.elapsed().as_secs(),
    };
    std::fs::write(
        folder.join("report.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    // The proof the checks look for, and the journal.
    {
        let c = lock_ctx(ctx)?;
        if let Some(agent) = std::env::var("ROVIBE_AGENT_ID")
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
        {
            checks::record_test(
                &c.paths,
                agent,
                checks::Proof {
                    at: now(),
                    ok,
                    summary: report
                        .summary
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                    file: Some(folder.join("report.json").to_string_lossy().into_owned()),
                },
            )?;
        }
        let _ = journal::log(
            &c.db,
            &crate::agent_label(),
            Some(s.game.id),
            "studio.test",
            &json!({ "ok": ok, "errors": errors, "scenario": report.scenario, "folder": folder }),
        );
    }
    Ok((report, shots))
}

// ---------------------------------------------------------------------------------------------
// Saved views

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct View {
    pub name: String,
    pub position: [f64; 3],
    pub look_at: [f64; 3],
}

fn views_file(s: &Session) -> PathBuf {
    s.captures.join("views.json")
}

pub fn read_views(f: &Path) -> Vec<View> {
    std::fs::read_to_string(f)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_views(f: &Path, v: &[View]) -> anyhow::Result<()> {
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    rovibe_core::util::write_atomic(f, serde_json::to_string_pretty(v)?.as_bytes())?;
    Ok(())
}

/// The newest folder of captured views, if any.
fn last_capture(s: &Session) -> Option<PathBuf> {
    let mut l: Vec<PathBuf> = std::fs::read_dir(s.captures.join("views"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    l.sort();
    l.pop()
}

#[derive(Debug, Default, Clone)]
pub struct ViewArgs {
    pub action: String,
    pub name: Option<String>,
    pub names: Vec<String>,
    pub position: Option<[f64; 3]>,
    pub look_at: Option<[f64; 3]>,
    /// Write the names of what the camera sees on the pictures.
    pub labels: bool,
    /// Put the previous capture of each view beside the new one (default true).
    pub compare: bool,
}

fn num(v: f64) -> String {
    format!("{v:.3}")
}

pub async fn studio_views(
    ctx: &Mutex<Ctx>,
    a: ViewArgs,
) -> anyhow::Result<(Value, Vec<(Vec<u8>, String)>)> {
    let s = own_session(ctx)?;
    let f = views_file(&s);
    let mut views = read_views(&f);
    match a.action.as_str() {
        "list" => Ok((
            json!({ "views": views, "file": f, "last_capture": last_capture(&s) }),
            vec![],
        )),
        "remove" => {
            let name = a.name.context("give the view's name")?;
            let before = views.len();
            views.retain(|v| v.name != name);
            anyhow::ensure!(views.len() < before, "no view « {name} »");
            write_views(&f, &views)?;
            Ok((json!({ "removed": name, "views": views }), vec![]))
        }
        "save" => {
            let name = a.name.context("give the view a name")?.trim().to_string();
            anyhow::ensure!(
                !name.is_empty() && !name.contains(['/', '\\']),
                "« {name} » cannot be a view name"
            );
            let (position, look_at) = match (a.position, a.look_at) {
                (Some(p), Some(l)) => (p, l),
                (None, None) => {
                    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
                    let v = eval(
                        &m,
                        &s.studio_id,
                        "Edit",
                        "local c = workspace.CurrentCamera.CFrame\nlocal p = c.Position\nlocal l = p + c.LookVector * 20\n\
                         return { p = { p.X, p.Y, p.Z }, l = { l.X, l.Y, l.Z } }",
                        Duration::from_secs(30),
                    )
                    .await;
                    m.close().await;
                    let v = v?;
                    let three = |k: &str| -> anyhow::Result<[f64; 3]> {
                        let a: Vec<f64> = serde_json::from_value(v[k].clone())?;
                        anyhow::ensure!(a.len() == 3, "unexpected camera answer");
                        Ok([a[0], a[1], a[2]])
                    };
                    (three("p")?, three("l")?)
                }
                _ => bail!("give both position and look_at, or neither (the current camera)"),
            };
            views.retain(|v| v.name != name);
            views.push(View {
                name: name.clone(),
                position,
                look_at,
            });
            write_views(&f, &views)?;
            Ok((json!({ "saved": name, "views": views }), vec![]))
        }
        "capture" => {
            anyhow::ensure!(
                !views.is_empty(),
                "no saved view for this game: place the camera and save views first (action save)"
            );
            let chosen: Vec<View> = if a.names.is_empty() {
                views.clone()
            } else {
                a.names
                    .iter()
                    .map(|n| {
                        views
                            .iter()
                            .find(|v| &v.name == n)
                            .cloned()
                            .with_context(|| format!("no view « {n} »"))
                    })
                    .collect::<anyhow::Result<_>>()?
            };
            let previous = last_capture(&s);
            let folder = s.captures.join("views").join(stamp(now()));
            std::fs::create_dir_all(&folder)?;
            let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
            let mut images = vec![];
            let mut shots = vec![];
            let mut failed = vec![];
            for v in chosen.iter().take(8) {
                let set = format!(
                    "{}\nlocal cam = workspace.CurrentCamera\ncam.CFrame = CFrame.lookAt(Vector3.new({}, {}, {}), Vector3.new({}, {}, {}))\n\
                     return {}",
                    if a.labels {
                        crate::visuals::LABELS_FN
                    } else {
                        ""
                    },
                    num(v.position[0]),
                    num(v.position[1]),
                    num(v.position[2]),
                    num(v.look_at[0]),
                    num(v.look_at[1]),
                    num(v.look_at[2]),
                    if a.labels {
                        "__labels(workspace, cam, 16)"
                    } else {
                        "{}"
                    }
                );
                let labels =
                    match eval(&m, &s.studio_id, "Edit", &set, Duration::from_secs(30)).await {
                        Ok(v) => crate::visuals::parse_labels(&v),
                        Err(e) => {
                            failed.push(format!("{}: {e:#}", v.name));
                            continue;
                        }
                    };
                tokio::time::sleep(Duration::from_millis(400)).await;
                match m.capture(&s.studio_id, &format!("view-{}", v.name)).await {
                    Ok((imgs, _)) if !imgs.is_empty() => {
                        let (bytes, mime) = imgs[0].clone();
                        let slug = rovibe_core::util::slugify(&v.name);
                        let file = folder.join(format!("{slug}.{}", image_ext(&mime)));
                        std::fs::write(&file, &bytes)?;
                        let before = crate::visuals::previous_file(previous.as_ref(), &slug);
                        // What goes back: the picture with its names, beside the previous one.
                        let mut sent = (bytes.clone(), mime.clone());
                        let mut compare = None;
                        if a.labels || (a.compare && before.is_some()) {
                            if let Ok(img) = rovibe_core::sheet::decode(&bytes) {
                                let mut img =
                                    rovibe_core::sheet::fit_width(&img, crate::visuals::VIEW_W);
                                if a.labels {
                                    rovibe_core::sheet::annotate(&mut img, &labels);
                                }
                                let old = before
                                    .as_ref()
                                    .filter(|_| a.compare)
                                    .and_then(|b| std::fs::read(b).ok())
                                    .and_then(|b| rovibe_core::sheet::decode(&b).ok());
                                let out = match old {
                                    Some(old) => {
                                        let when = previous
                                            .as_deref()
                                            .map(crate::visuals::folder_when)
                                            .unwrap_or_default();
                                        let out =
                                            crate::visuals::before_after(old, img, &v.name, &when)?;
                                        let f = folder.join(format!("compare-{slug}.jpg"));
                                        std::fs::write(&f, &out)?;
                                        compare = Some(f);
                                        out
                                    }
                                    None => rovibe_core::sheet::jpeg(&img, 80)?,
                                };
                                sent = (out, "image/jpeg".to_string());
                            }
                        }
                        shots.push(json!({ "view": v.name, "file": file, "before": before, "compare": compare, "labels": labels.len() }));
                        images.push(sent);
                    }
                    Ok(_) => failed.push(format!("{}: Studio returned no image", v.name)),
                    Err(e) => failed.push(format!("{}: {e:#}", v.name)),
                }
            }
            m.close().await;
            let c = lock_ctx(ctx)?;
            if let (Some(agent), false) = (
                std::env::var("ROVIBE_AGENT_ID")
                    .ok()
                    .and_then(|s| s.parse::<i64>().ok()),
                shots.is_empty(),
            ) {
                checks::record_views(
                    &c.paths,
                    agent,
                    checks::Proof {
                        at: now(),
                        ok: failed.is_empty(),
                        summary: format!("{} view(s) captured", shots.len()),
                        file: Some(folder.to_string_lossy().into_owned()),
                    },
                )?;
            }
            Ok((
                json!({ "folder": folder, "shots": shots, "failed": failed, "previous": previous }),
                images,
            ))
        }
        other => bail!("unknown action « {other} » (list, save, remove, capture)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_survive_wrapping() {
        let plain = vec!["Return value: <<RV>>{\"a\":1}<</RV>>".to_string()];
        assert_eq!(marked(&plain), Some(json!({"a": 1})));
        let escaped = vec![serde_json::to_string("<<RV>>[1,2]<</RV>>").unwrap()];
        assert_eq!(marked(&escaped), Some(json!([1, 2])));
        let nested = vec![json!({"result": "<<RV>>true<</RV>>"}).to_string()];
        assert_eq!(marked(&nested), Some(json!(true)));
        assert_eq!(marked(&["nothing".to_string()]), None);
        assert_eq!(long_string("a]=]b"), "[==[\na]=]b]==]");
        assert!(wrap("return 1").contains("pcall(function()\nreturn 1\nend)"));
    }

    #[test]
    fn output_lines_become_problems() {
        let files: BTreeMap<String, String> = [(
            "ServerScriptService.Server.Shop".to_string(),
            "src/server/Shop.server.luau".to_string(),
        )]
        .into();
        let e = |m: &str, t: &str| LogEntry {
            m: m.into(),
            t: t.into(),
            ts: 1.0,
        };
        let entries = vec![
            (
                "server".to_string(),
                e(
                    "ServerScriptService.Server.Shop:12: attempt to index nil with 'Coins'",
                    "MessageError",
                ),
            ),
            (
                "server".to_string(),
                e(
                    "Script 'ServerScriptService.Server.Shop', Line 12",
                    "MessageInfo",
                ),
            ),
            (
                "server".to_string(),
                e(
                    "ServerScriptService.Server.Shop:12: attempt to index nil with 'Coins'",
                    "MessageError",
                ),
            ),
            (
                "client".to_string(),
                e(
                    "Infinite yield possible on 'ReplicatedStorage:WaitForChild(\"Remotes\")'",
                    "MessageWarning",
                ),
            ),
            (
                "server".to_string(),
                e(
                    "Requested module experienced an error while loading",
                    "MessageError",
                ),
            ),
            (
                "server".to_string(),
                e(
                    "Script 'ServerScriptService.Server.Shop', Line 3",
                    "MessageInfo",
                ),
            ),
        ];
        let ps = problems(&entries, &files);
        assert_eq!(ps.len(), 3);
        assert_eq!(ps[0].count, 2);
        assert_eq!(ps[0].file.as_deref(), Some("src/server/Shop.server.luau"));
        assert_eq!(ps[0].line, Some(12));
        assert_eq!(ps[1].kind, "warning");
        assert_eq!(ps[1].file, None);
        // The stack line gives the file of the error above it.
        assert_eq!(ps[2].line, Some(3));
        let t = problems_text(&ps, 10);
        assert!(t.contains("[server error] (src/server/Shop.server.luau:12) ×2"));
    }

    #[test]
    fn views_file_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("captures/views.json");
        assert!(read_views(&f).is_empty());
        let v = vec![View {
            name: "spawn".into(),
            position: [0.0, 10.0, 20.0],
            look_at: [0.0, 0.0, 0.0],
        }];
        write_views(&f, &v).unwrap();
        assert_eq!(read_views(&f), v);
    }
}
