//! The memory tools through the real MCP server: write, search across games, read with backlinks, related.

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rovibe_core::config::Environment;
use rovibe_core::{Ctx, Paths, games};
use rovibe_mcp::RovibeServer;

fn text_of(r: &rmcp::model::CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

async fn call(
    c: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tool: &'static str,
    args: serde_json::Value,
) -> (bool, String) {
    let mut p = CallToolRequestParams::new(tool);
    if let serde_json::Value::Object(m) = args {
        p = p.with_arguments(m);
    }
    let r = c.call_tool(p).await.unwrap();
    (r.is_error != Some(true), text_of(&r))
}

#[tokio::test(flavor = "current_thread")]
async fn write_search_read_related() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut ctx = Ctx::open_with(Paths::under(&dir.path().join("home")))?;
    let root = dir.path().join("games");
    ctx.config
        .add_environment(Environment::new("roblox", root.to_str().unwrap()))?;
    for name in ["Boat Race", "Sky Islands"] {
        games::add(
            &ctx.db,
            &ctx.config,
            games::NewGame {
                name: name.into(),
                ..Default::default()
            },
        )?;
    }
    let (srv_io, cli_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let s = RovibeServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;

    let (ok, t) = call(
        &client,
        "memory_write",
        serde_json::json!({ "note": "Daily Rewards", "game": "boat-race", "kind": "system",
            "body": "Streak of 7 days, stored in DataStore `Rewards`. Uses [[RewardService]].",
            "tags": ["economy"], "files": ["src/server/RewardService.luau"] }),
    )
    .await;
    assert!(ok, "{t}");
    let w: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(w["path"], "boat-race/Daily Rewards");
    assert_eq!(w["created"], true);
    assert!(root.join("_memory/boat-race/Daily Rewards.md").is_file());

    let (ok, t) = call(
        &client,
        "memory_write",
        serde_json::json!({ "note": "RewardService", "game": "boat-race", "kind": "module",
            "body": "Grants the daily reward." }),
    )
    .await;
    assert!(ok, "{t}");
    // A shared lesson, and a bad kind.
    let (ok, t) = call(
        &client,
        "memory_write",
        serde_json::json!({ "note": "DataStore retries", "game": "_shared", "kind": "lesson",
            "body": "Wrap UpdateAsync in a retry with backoff." }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.contains("_shared/DataStore retries"), "{t}");
    let (ok, t) = call(
        &client,
        "memory_write",
        serde_json::json!({ "note": "X", "game": "boat-race", "kind": "recipe", "body": "x" }),
    )
    .await;
    assert!(!ok && t.contains("is not one of"), "{t}");

    // Search from the other game finds it: reuse across games.
    let (ok, t) = call(
        &client,
        "memory_search",
        serde_json::json!({ "query": "daily streak" }),
    )
    .await;
    assert!(ok, "{t}");
    let hits: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(hits[0]["path"], "boat-race/Daily Rewards", "{t}");
    let (_, t) = call(
        &client,
        "memory_search",
        serde_json::json!({ "query": "daily", "game": "sky-islands" }),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&t)?,
        serde_json::json!([])
    );

    let (ok, t) = call(
        &client,
        "memory_read",
        serde_json::json!({ "note": "RewardService" }),
    )
    .await;
    assert!(ok, "{t}");
    let n: serde_json::Value = serde_json::from_str(&t)?;
    assert!(
        n["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["path"] == "boat-race/Daily Rewards"),
        "{t}"
    );
    assert!(n["by"].as_str().unwrap().starts_with("agent:"), "{t}");

    let (ok, t) = call(
        &client,
        "memory_related",
        serde_json::json!({ "note": "boat-race/Daily Rewards", "depth": 1 }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.contains("boat-race/RewardService"), "{t}");

    let (ok, t) = call(
        &client,
        "memory_read",
        serde_json::json!({ "note": "Nope" }),
    )
    .await;
    assert!(!ok && t.contains("no note"), "{t}");
    Ok(())
}
