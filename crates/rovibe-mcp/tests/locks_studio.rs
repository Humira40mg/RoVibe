//! Locks and studio_switch through the real MCP server, against a fake Studio MCP server and a fake
//! launcher (a shell line that records which file "Studio" opened).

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
async fn lock_then_switch_world_scratch_and_release() -> anyhow::Result<()> {
    // SAFETY: single-threaded test binary section; no other thread reads the environment yet.
    unsafe { std::env::set_var("ROVIBE_NO_TIMERS", "1") };
    let dir = tempfile::tempdir()?;
    let fake = dir.path().join("fake");
    std::fs::create_dir_all(&fake)?;
    let opened = fake.join("opened");

    let mut ctx = Ctx::open_with(Paths::under(&dir.path().join("home")))?;
    ctx.config.add_environment(Environment::new(
        "roblox",
        dir.path().join("games").to_str().unwrap(),
    ))?;
    ctx.config.studio.studio_mcp = Some(env!("CARGO_BIN_EXE_fake-studio-mcp").into());
    ctx.config.studio.launcher = vec![
        "sh".into(),
        "-c".into(),
        // A file comes after --open-file ($2), a cloud link alone ($1).
        format!("printf '%s\\n' \"${{2:-$1}}\" > '{}'", opened.display()),
        "sh".into(),
    ];
    ctx.config.studio.process_match = "no-such-studio-process-for-tests".into();
    ctx.config.studio.open_timeout_s = 20;
    let g = games::add(
        &ctx.db,
        &ctx.config,
        games::NewGame {
            name: "Boat Game".into(),
            universe_id: Some(555),
            place_id: Some(777),
            ..Default::default()
        },
    )?;
    let world = games::world_file(&ctx.config, &g).unwrap();
    std::fs::create_dir_all(world.parent().unwrap())?;
    std::fs::write(&world, b"world v1")?;
    // A second game whose world has the same file name (Studio under TuxBlox reports only that name).
    let g2 = games::add(
        &ctx.db,
        &ctx.config,
        games::NewGame {
            name: "Space Game".into(),
            ..Default::default()
        },
    )?;
    let world2 = games::world_file(&ctx.config, &g2).unwrap();
    assert_eq!(world2.file_name(), world.file_name());
    std::fs::create_dir_all(world2.parent().unwrap())?;
    std::fs::write(&world2, b"space world")?;
    // SAFETY: as above.
    unsafe { std::env::set_var("FAKE_STUDIO_DIR", &fake) };

    let (srv_io, cli_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let s = RovibeServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;

    let tools = client.list_all_tools().await?;
    // Only the human publishes (plan §8): no tool takes a version type or a "published" flag.
    for t in &tools {
        let schema = serde_json::to_string(&t.input_schema)?.to_lowercase();
        for bad in ["\"published\"", "versiontype", "version_type", "\"live\""] {
            assert!(!schema.contains(bad), "{} takes {bad}: {schema}", t.name);
        }
        assert!(
            !t.name.contains("publish") || t.name == "publish_saved",
            "{}",
            t.name
        );
    }
    let mut names: Vec<String> = tools.into_iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "agent_status",
            "assets_describe",
            "assets_get",
            "assets_link_to_game",
            "assets_mark_uploaded",
            "assets_override",
            "assets_register",
            "assets_search",
            "assets_styles",
            "assets_use",
            "blender_check",
            "blender_export",
            "blender_import",
            "blender_render",
            "blender_reset",
            "blender_run",
            "blender_scene",
            "blender_show",
            "blender_view_asset",
            "carnet_add",
            "carnet_edit",
            "carnet_remove",
            "carnet_vote",
            "cloud_api_change",
            "cloud_api_find",
            "cloud_api_read",
            "cloud_check",
            "cloud_event_delete",
            "cloud_event_save",
            "cloud_events_list",
            "cloud_home_thumbnails",
            "cloud_home_thumbnails_set",
            "cloud_icon_set",
            "cloud_luau_run",
            "cloud_overview",
            "cloud_thumbnail_add",
            "cloud_thumbnails_list",
            "cloud_thumbnails_set",
            "code_check",
            "feedback_list",
            "feedback_reply",
            "feedback_triage",
            "game_list",
            "game_map",
            "game_show",
            "live_errors",
            "live_summary",
            "lock_acquire",
            "lock_release",
            "lock_renew",
            "lock_status",
            "memory_read",
            "memory_recall",
            "memory_related",
            "memory_search",
            "memory_write",
            "place_lint",
            "publish_saved",
            "roblox_api",
            "studio_angles",
            "studio_errors",
            "studio_film",
            "studio_fuzz_remotes",
            "studio_multiplayer_test",
            "studio_perf",
            "studio_switch",
            "studio_test",
            "studio_ui_check",
            "studio_views",
            "studio_world_diff",
            "team_list",
            "team_message",
            "video_montage",
            "video_music",
            "video_project",
            "video_shoot",
        ]
    );

    // No lock, no switch.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(!ok && t.contains("take the studio lock"), "{t}");

    let (ok, t) = call(
        &client,
        "lock_acquire",
        serde_json::json!({ "resource": "studio", "game": "boat-game", "ttl_minutes": 10 }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.contains("\"outcome\":\"acquired\""), "{t}");
    let (_, t) = call(
        &client,
        "lock_acquire",
        serde_json::json!({ "resource": "studio" }),
    )
    .await;
    assert!(t.contains("already_held"), "{t}");

    // World: launched through the fake launcher, found by file.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["reused"], false);
    assert_eq!(v["studio_id"], "studio-0");
    assert_eq!(
        std::fs::read_to_string(&opened)?.trim(),
        world.to_str().unwrap()
    );

    // Same target again: reused, nothing relaunched.
    let (_, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game", "target": "world" }),
    )
    .await;
    assert!(t.contains("\"reused\":true"), "{t}");

    // Another game's world, same file name: never taken for the open one. Saved, closed, launched.
    for (slug, w) in [("space-game", &world2), ("boat-game", &world)] {
        let (ok, t) = call(
            &client,
            "studio_switch",
            serde_json::json!({ "game": slug }),
        )
        .await;
        assert!(ok, "{t}");
        let v: serde_json::Value = serde_json::from_str(&t)?;
        assert_eq!(v["reused"], false, "{slug}: {t}");
        assert_eq!(
            std::fs::read_to_string(&opened)?.trim(),
            w.to_str().unwrap()
        );
    }

    // Scratch: the open world is saved first, then a copy is opened.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game", "target": "scratch" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    let scratch = v["file"].as_str().unwrap().to_string();
    assert!(scratch.contains("/worlds/scratch/boat-game-"), "{scratch}");
    assert_eq!(std::fs::read(&scratch)?, b"world v1");
    assert_eq!(std::fs::read_to_string(fake.join("saves"))?.trim(), "3");

    // A save that needs the user stops the switch and closes nothing.
    std::fs::write(fake.join("needs_user"), "")?;
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(
        !ok && t.contains("NeedsUserAction") && t.contains("Nothing was closed"),
        "{t}"
    );
    std::fs::remove_file(fake.join("needs_user"))?;
    let (ok, _) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(ok);

    // The cloud place: opened for Open Cloud calls and tests, never saved by RoVibe when it leaves it.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game", "target": "cloud" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["kind"], "cloud", "{t}");
    assert!(
        v["warning"].as_str().unwrap().contains("never saves it"),
        "{t}"
    );
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(
        !fake.join("cloud_saves").exists(),
        "RoVibe saved the cloud place"
    );
    {
        let db = rusqlite::Connection::open(Paths::under(&dir.path().join("home")).db_file())?;
        let (outcome, changed): (String, i64) = db.query_row(
            "SELECT outcome, changed FROM studio_session WHERE kind = 'cloud' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(outcome, "switched");
        // Opened outside an agent whose Studio calls RoVibe sees: it may have changed the place.
        assert_eq!(changed, 1);
        let saved: i64 = db.query_row(
            "SELECT count(*) FROM journal WHERE action = 'cloud.saved'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(saved, 0);
    }

    let (_, t) = call(
        &client,
        "lock_renew",
        serde_json::json!({ "resource": "studio", "ttl_minutes": 5 }),
    )
    .await;
    assert!(t.contains("expires_at"), "{t}");
    let (_, t) = call(&client, "lock_status", serde_json::json!({})).await;
    assert!(t.contains("\"resource\":\"studio\""), "{t}");

    // Release ends the world session: saved, backed up, size checked.
    let (ok, t) = call(
        &client,
        "lock_release",
        serde_json::json!({ "resource": "studio" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["session_end"]["size"], "ok");
    let backup = v["session_end"]["backup"]["path"].as_str().unwrap();
    assert!(backup.contains("/worlds/backups/boat-game-"), "{backup}");
    assert_eq!(std::fs::read(backup)?, b"world v1");

    let (ok, t) = call(
        &client,
        "lock_release",
        serde_json::json!({ "resource": "studio" }),
    )
    .await;
    assert!(!ok && t.contains("not held"), "{t}");
    client.cancel().await?;
    Ok(())
}
