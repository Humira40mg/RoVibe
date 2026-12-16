//! The orchestrator's MCP tools (Discord bot) through a real MCP client.

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rovibe_core::agents::{self, NewAgent};
use rovibe_core::config::Environment;
use rovibe_core::{Ctx, Paths, games, orchestrator};
use rovibe_mcp::orchestrator::OrchestratorServer;

fn text_of(r: &rmcp::model::CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

fn args(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    v.as_object().unwrap().clone()
}

#[tokio::test(flavor = "current_thread")]
async fn overview_queue_and_stop() -> anyhow::Result<()> {
    // No real Claude Code here: its agent list is "unavailable", recorded states are used.
    unsafe {
        std::env::set_var("ROVIBE_CLAUDE", "/bin/false");
    }
    let dir = tempfile::tempdir()?;
    let db_path = Paths::under(dir.path());
    let mut ctx = Ctx::open_with(db_path.clone())?;
    ctx.config.add_environment(Environment::new(
        "roblox",
        dir.path().join("games").to_str().unwrap(),
    ))?;
    let g = games::add(
        &ctx.db,
        &ctx.config,
        games::NewGame {
            name: "Boat Game".into(),
            ..Default::default()
        },
    )?;
    let a = agents::create(
        &ctx.db,
        &NewAgent {
            name: "boat-game-1".into(),
            game_id: Some(g.id),
            task: Some("Build the dock".into()),
            cwd: None,
            backend: "claude-bg".into(),
            model: None,
            session_id: Some("s-1".into()),
            employee: None,
            mission: None,
        },
        1,
    )?;

    let (srv_io, cli_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let s = OrchestratorServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;
    let names: Vec<String> = client
        .list_all_tools()
        .await?
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    for t in [
        "agents_overview",
        "agent_read",
        "agent_start",
        "agent_send",
        "agent_stop",
    ] {
        assert!(names.iter().any(|n| n == t), "{t} missing in {names:?}");
    }
    // No Studio, lock, asset or publish tool here.
    assert!(
        !names
            .iter()
            .any(|n| n.contains("publish") || n.contains("lock") || n.contains("studio"))
    );

    let r = client
        .call_tool(CallToolRequestParams::new("agents_overview"))
        .await?;
    let v: serde_json::Value = serde_json::from_str(&text_of(&r))?;
    assert_eq!(v[0]["game"], "boat-game");
    assert_eq!(v[0]["agents"][0]["agent"], "boat-game-1");
    assert_eq!(v[0]["agents"][0]["state"], "working");

    // Working background session: the message waits.
    let r = client
        .call_tool(
            CallToolRequestParams::new("agent_send").with_arguments(args(
                serde_json::json!({ "agent": "boat-game-1", "message": "Then paint it blue" }),
            )),
        )
        .await?;
    assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
    assert!(text_of(&r).contains("delivered as soon as"));
    let conn = rovibe_core::db::open(&db_path.db_file())?;
    let q = orchestrator::queued(&conn)?;
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].1, a.id);

    let r = client
        .call_tool(CallToolRequestParams::new("agents_overview"))
        .await?;
    let v: serde_json::Value = serde_json::from_str(&text_of(&r))?;
    assert_eq!(v[0]["agents"][0]["messages_waiting"], 1);

    // An empty task is refused.
    let r = client
        .call_tool(
            CallToolRequestParams::new("agent_start").with_arguments(args(
                serde_json::json!({ "game": "boat-game", "task": "  " }),
            )),
        )
        .await?;
    assert_eq!(r.is_error, Some(true));

    let r = client
        .call_tool(
            CallToolRequestParams::new("agent_stop")
                .with_arguments(args(serde_json::json!({ "agent": "boat-game-1" }))),
        )
        .await?;
    assert_ne!(r.is_error, Some(true), "{}", text_of(&r));
    assert!(orchestrator::queued(&conn)?.is_empty());
    assert_eq!(agents::get(&conn, a.id)?.state, "stopped");

    client.cancel().await?;
    Ok(())
}
