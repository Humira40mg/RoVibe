//! Talks to the RoVibe MCP server through a real MCP client over an in-memory pipe.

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

#[tokio::test(flavor = "current_thread")]
async fn lists_tools_and_games() -> anyhow::Result<()> {
    // game_show asks Roblox who owns the game: never the real one here.
    unsafe { std::env::set_var("ROVIBE_ROBLOX_API", "http://127.0.0.1:9") };
    let dir = tempfile::tempdir()?;
    let mut ctx = Ctx::open_with(Paths::under(dir.path()))?;
    ctx.config.add_environment(Environment::new(
        "roblox",
        dir.path().join("games").to_str().unwrap(),
    ))?;
    games::add(
        &ctx.db,
        &ctx.config,
        games::NewGame {
            name: "Boat Game".into(),
            universe_id: Some(12),
            ..Default::default()
        },
    )?;

    let (srv_io, cli_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let s = RovibeServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;

    let info = client.peer_info().expect("server info");
    assert_eq!(
        info.server_info.as_ref().map(|i| i.name.as_str()),
        Some("rovibe")
    );
    assert!(
        info.instructions
            .as_deref()
            .unwrap_or("")
            .contains("never publish")
    );

    let names: Vec<String> = client
        .list_all_tools()
        .await?
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(names.iter().any(|n| n == "game_list") && names.iter().any(|n| n == "game_show"));

    let r = client
        .call_tool(CallToolRequestParams::new("game_list"))
        .await?;
    let v: serde_json::Value = serde_json::from_str(&text_of(&r))?;
    assert_eq!(v[0]["slug"], "boat-game");
    assert_eq!(v[0]["universe_id"], 12);

    let args = serde_json::json!({ "game": "boat-game" })
        .as_object()
        .unwrap()
        .clone();
    let r = client
        .call_tool(CallToolRequestParams::new("game_show").with_arguments(args))
        .await?;
    let v: serde_json::Value = serde_json::from_str(&text_of(&r))?;
    assert!(
        v["folders"]["worlds"]
            .as_str()
            .unwrap()
            .ends_with("games/Boat Game/worlds")
    );

    let args = serde_json::json!({ "game": "nope" })
        .as_object()
        .unwrap()
        .clone();
    let r = client
        .call_tool(CallToolRequestParams::new("game_show").with_arguments(args))
        .await?;
    assert_eq!(r.is_error, Some(true));
    assert!(text_of(&r).contains("no game"));

    client.cancel().await?;
    Ok(())
}
