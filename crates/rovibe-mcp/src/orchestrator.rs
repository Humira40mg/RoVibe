//! `rovibe mcp --orchestrator`: the tools of the orchestrator you talk to from Discord
//! (rovibe_core::orchestrator, docs/DISCORD.md). It runs the agents; it never touches files or Studio.
//!
//! It cannot publish: the owner does, with `/publish` and a button, or in the window.
//!
//! Only the orchestrator's own session gets this server: agents cannot start other agents.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use rovibe_core::agents::{self, Agent, StartOptions};
use rovibe_core::util::now;
use rovibe_core::{Ctx, bot, games, orchestrator};
use serde::Deserialize;
use serde_json::json;

pub const INSTRUCTIONS: &str = "RoVibe orchestrator tools: see the user's games and agents, start agents, \
give them tasks, read what they did, stop them. Agents are the employees of the user's team, and sessions \
without an employee; each works on one game at a time.";

#[derive(Clone)]
pub struct OrchestratorServer {
    ctx: Arc<Mutex<Ctx>>,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OverviewArgs {
    /// Only this game (slug, id or name).
    pub game: Option<String>,
    /// Include archived agents.
    pub archived: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AgentArgs {
    /// The agent: an employee's name, or a session's name (e.g. `my-game-2`) or number.
    pub agent: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadArgs {
    /// The agent: an employee's name, or a session's name or number.
    pub agent: String,
    /// Lines of its screen to include (default 60, max 400; 0 = none).
    pub screen_lines: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StartArgs {
    /// The game (slug, id or name).
    pub game: String,
    /// The complete task: goal, constraints, what done means. The agent does not see your
    /// conversation with the owner.
    pub task: String,
    /// The employee who does it (their name): it becomes a mission of theirs, with their model, memory
    /// and playbook. Leave it out only when the game has no team.
    pub employee: Option<String>,
    /// Short name for the agent (default: <game>-<n>).
    pub name: Option<String>,
    /// Claude model (alias such as `sonnet` or `opus`, or a full name); default from RoVibe's settings.
    pub model: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendArgs {
    /// The agent: an employee's name, or a session's name or number.
    pub agent: String,
    /// Its next task, or the answer to its question. Self-contained.
    pub message: String,
}

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

fn rovibe_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"))
}

/// The session of the agent named so (an employee's newest one).
fn session(ctx: &Ctx, name: &str) -> Result<Agent, String> {
    let w = bot::find(ctx, name).map_err(err)?;
    w.session()
        .cloned()
        .ok_or_else(|| format!("{} is on a break: no session yet", w.name()))
}

fn row(a: &Agent, queued: usize) -> serde_json::Value {
    json!({
        "agent": a.name,
        "id": a.id,
        "employee": a.employee,
        "game": a.game,
        "state": a.state,
        "task": a.task.as_deref().map(|t| t.chars().take(300).collect::<String>()),
        "waiting_for": a.waiting_for,
        "last_message": a.last_message,
        "updated_minutes_ago": a.updated_at.map(|t| (now() - t).max(0) / 60),
        "archived": a.is_archived(),
        "messages_waiting": queued,
    })
}

#[tool_router]
impl OrchestratorServer {
    pub fn new(ctx: Ctx) -> Self {
        OrchestratorServer {
            ctx: Arc::new(Mutex::new(ctx)),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "The user's games, the team of each (employees: name, specialty, what they are doing) and \
        every session: its state (working, waiting, done, blocked, failed, stopped), task, what it waits \
        for, the summary of its last answer, and messages waiting for it. Start here."
    )]
    fn agents_overview(&self, Parameters(a): Parameters<OverviewArgs>) -> Result<String, String> {
        let ctx = self.ctx.lock().map_err(|_| "internal lock poisoned")?;
        let _ = agents::sync_all(&ctx.db);
        let gid = match &a.game {
            Some(g) => Some(games::get(&ctx.db, g).map_err(err)?.id),
            None => None,
        };
        let queued = orchestrator::queued(&ctx.db).map_err(err)?;
        let list = agents::list(&ctx.db, a.archived.unwrap_or(false), gid).map_err(err)?;
        let games: Vec<_> = games::list_active(&ctx.db, None)
            .map_err(err)?
            .into_iter()
            .filter(|g| gid.is_none_or(|id| id == g.id))
            .map(|g| {
                let team: Vec<_> = bot::everyone(&ctx, Some(&g))
                    .map(|p| p.0)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|w| {
                        let (_, e) = w.employee()?;
                        let open = w.session().filter(|a| a.is_active());
                        Some(json!({
                            "name": e.profile.name,
                            "specialty": e.profile.specialty,
                            "state": open.map_or("on a break", |a| a.state.as_str()),
                            "on_game": open.and_then(|a| a.game.clone()),
                        }))
                    })
                    .collect();
                let ags: Vec<_> = list
                    .iter()
                    .filter(|x| x.game_id == Some(g.id))
                    .map(|x| row(x, queued.iter().filter(|q| q.1 == x.id).count()))
                    .collect();
                json!({ "game": g.slug, "name": g.name, "team": team, "agents": ags })
            })
            .collect();
        crate::to_text(&games)
    }

    #[tool(
        description = "What an agent did: its full last answer and the end of its session screen (what it \
        is doing right now, or the question it waits on)."
    )]
    fn agent_read(&self, Parameters(a): Parameters<ReadArgs>) -> Result<String, String> {
        let ctx = self.ctx.lock().map_err(|_| "internal lock poisoned")?;
        let ag = session(&ctx, &a.agent)?;
        let lines = a.screen_lines.unwrap_or(60);
        let screen = if lines == 0 {
            None
        } else {
            Some(
                agents::screen(&ag, lines)
                    .unwrap_or_else(|e| format!("(screen unavailable: {e:#})")),
            )
        };
        let out = json!({
            "agent": row(&ag, 0),
            "last_answer": agents::last_answer(&ctx.paths, ag.id),
            "screen": screen,
        });
        crate::to_text(&out)
    }

    #[tool(
        description = "Start work on a game: a mission for an employee of its team (preferred), or a session \
        without an employee. It runs in the background in the game's code folder; you hear back when it \
        finishes or needs something. An employee works in one session at a time: this is refused while \
        they are busy."
    )]
    fn agent_start(&self, Parameters(a): Parameters<StartArgs>) -> Result<String, String> {
        let ctx = self.ctx.lock().map_err(|_| "internal lock poisoned")?;
        if a.task.trim().is_empty() {
            return Err("the task is empty".into());
        }
        let g = games::get(&ctx.db, &a.game).map_err(err)?;
        let employee = match a.employee.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(name) => {
                let w = bot::find(&ctx, name).map_err(err)?;
                let (env, e) = w
                    .employee()
                    .ok_or_else(|| format!("{name} is not an employee"))?;
                if env != g.environment {
                    return Err(format!("{name} does not work on {}", g.slug));
                }
                Some(e.profile.slug.clone())
            }
        };
        let ag = agents::start(
            &ctx.db,
            &ctx.config,
            &ctx.paths,
            &g,
            &StartOptions {
                task: a.task,
                name: a.name,
                model: a.model,
                employee,
                permission_mode: ctx.config.discord.agent_permission_mode.clone(),
                ..StartOptions::default()
            },
            &rovibe_exe(),
        )
        .map_err(err)?;
        Ok(format!(
            "« {} » started on {} (agent #{}); it is working",
            ag.name, g.slug, ag.id
        ))
    }

    #[tool(
        description = "Give an agent its next task, or answer its question. Delivered at once when it is idle, \
        done or waiting (a pending permission prompt or question is replaced by this message); while it \
        is working, the message waits and is delivered when its current turn ends. A stopped or archived \
        agent is resumed with its conversation; an employee who has none starts one."
    )]
    fn agent_send(&self, Parameters(a): Parameters<SendArgs>) -> Result<String, String> {
        use orchestrator::Said;
        let ctx = self.ctx.lock().map_err(|_| "internal lock poisoned")?;
        let w = bot::find(&ctx, &a.agent).map_err(err)?;
        let (_, said) =
            orchestrator::talk(&ctx, &w, None, &a.message, &rovibe_exe()).map_err(err)?;
        Ok(match said {
            Said::Now => format!("« {} » got it and is working on it", w.name()),
            Said::Queued => format!(
                "« {} » is working: the message will be delivered as soon as their current turn ends",
                w.name()
            ),
            Said::Started => format!("« {} » started a conversation with it", w.name()),
        })
    }

    #[tool(
        description = "Stop an agent's session (its conversation is kept; agent_send resumes it). Messages \
        waiting for it are dropped."
    )]
    fn agent_stop(&self, Parameters(a): Parameters<AgentArgs>) -> Result<String, String> {
        let ctx = self.ctx.lock().map_err(|_| "internal lock poisoned")?;
        let ag = session(&ctx, &a.agent)?;
        let ag = agents::stop(&ctx.db, &ag).map_err(err)?;
        let _ = ctx
            .db
            .execute("DELETE FROM agent_outbox WHERE agent_id = ?1", [ag.id]);
        Ok(format!("« {} » stopped", ag.name))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for OrchestratorServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                orchestrator::SERVER,
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Serves on stdin/stdout until the client disconnects.
pub fn serve_stdio(ctx: Ctx) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let service = OrchestratorServer::new(ctx)
            .serve(rmcp::transport::stdio())
            .await?;
        service.waiting().await?;
        Ok(())
    })
}
