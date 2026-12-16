//! Play tests, Studio errors and saved views through the real MCP server, against the fake Studio MCP
//! server (src/bin/fake-studio-mcp.rs).

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rovibe_core::config::Environment;
use rovibe_core::{Ctx, Paths, checks, games};
use rovibe_mcp::RovibeServer;

async fn call(
    c: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tool: &'static str,
    args: serde_json::Value,
) -> (bool, String, usize) {
    let mut p = CallToolRequestParams::new(tool);
    if let serde_json::Value::Object(m) = args {
        p = p.with_arguments(m);
    }
    let r = c.call_tool(p).await.unwrap();
    let text = r
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<String>();
    let images = r.content.iter().filter(|c| c.as_image().is_some()).count();
    (r.is_error != Some(true), text, images)
}

#[tokio::test(flavor = "current_thread")]
async fn play_test_errors_and_views() -> anyhow::Result<()> {
    // SAFETY: single-threaded test binary; nothing else reads the environment yet.
    unsafe {
        std::env::set_var("ROVIBE_NO_TIMERS", "1");
    }
    let dir = tempfile::tempdir()?;
    let fake = dir.path().join("fake");
    std::fs::create_dir_all(&fake)?;
    let opened = fake.join("opened");
    let paths = Paths::under(&dir.path().join("home"));
    let mut ctx = Ctx::open_with(paths.clone())?;
    ctx.config.add_environment(Environment::new(
        "roblox",
        dir.path().join("games").to_str().unwrap(),
    ))?;
    ctx.config.studio.studio_mcp = Some(env!("CARGO_BIN_EXE_fake-studio-mcp").into());
    ctx.config.studio.launcher = vec![
        "sh".into(),
        "-c".into(),
        format!("printf '%s\\n' \"${{2:-$1}}\" > '{}'", opened.display()),
        "sh".into(),
    ];
    ctx.config.studio.process_match = "no-such-studio-process-for-tests".into();
    ctx.config.studio.open_timeout_s = 20;
    ctx.config.sync.inject_code = false;
    let g = games::add(
        &ctx.db,
        &ctx.config,
        games::NewGame {
            name: "Boat Game".into(),
            ..Default::default()
        },
    )?;
    let world = games::world_file(&ctx.config, &g).unwrap();
    std::fs::create_dir_all(world.parent().unwrap())?;
    std::fs::write(&world, b"world v1")?;
    let folders = games::folders(&ctx.config, &g);
    let code = folders["code"].clone();
    let captures = folders["captures"].clone();
    std::fs::create_dir_all(code.join("src/server"))?;
    std::fs::create_dir_all(code.join("tests"))?;
    std::fs::write(
        code.join("default.project.json"),
        r#"{"name":"b","tree":{"$className":"DataModel","ServerScriptService":{"Server":{"$path":"src/server"}}}}"#,
    )?;
    std::fs::write(code.join("src/server/Shop.server.luau"), "print('shop')\n")?;
    std::fs::write(
        code.join("tests/buy.scenario.luau"),
        "return { ok = true }\n",
    )?;
    let has_rojo = checks::tools(&ctx.config, &paths).rojo.is_some();
    let agent = rovibe_core::agents::create(
        &ctx.db,
        &rovibe_core::agents::NewAgent {
            name: "tester".into(),
            game_id: Some(g.id),
            backend: "claude-bg".into(),
            ..Default::default()
        },
        1,
    )?;
    let agent_id = agent.id;
    // SAFETY: as above.
    unsafe { std::env::set_var("ROVIBE_AGENT_ID", agent_id.to_string()) };
    // SAFETY: as above.
    unsafe { std::env::set_var("FAKE_STUDIO_DIR", &fake) };

    let (srv_io, cli_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let s = RovibeServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;

    // Without the lock: refused.
    let (ok, t, _) = call(&client, "studio_test", serde_json::json!({})).await;
    assert!(!ok && t.contains("studio lock"), "{t}");
    let (ok, t, _) = call(
        &client,
        "lock_acquire",
        serde_json::json!({ "resource": "studio", "game": "boat-game" }),
    )
    .await;
    assert!(ok, "{t}");
    let (ok, t, _) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(ok, "{t}");

    // A clean play test with the scenario file: passes, screenshot, report, proof recorded.
    let (ok, t, images) = call(
        &client,
        "studio_test",
        serde_json::json!({ "scenario": "buy" }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.starts_with("passed"), "{t}");
    assert!(t.contains("scenario tests/buy.scenario.luau passed"), "{t}");
    assert_eq!(images, 1);
    assert!(
        !fake.join("playing").exists(),
        "the play test was not stopped"
    );
    let log = std::fs::read_to_string(fake.join("luau.log"))?;
    assert!(log.contains("return { ok = true }"));
    if has_rojo {
        assert!(t.contains("1 updated"), "{t}");
        assert!(log.contains("print('shop')"));
    }
    let tests: Vec<_> = std::fs::read_dir(captures.join("tests"))?
        .flatten()
        .collect();
    assert_eq!(tests.len(), 1);
    assert!(tests[0].path().join("report.json").is_file());
    assert!(tests[0].path().join("screen-1.png").is_file());
    let st = checks::load_state(&paths, agent_id);
    assert!(st.last_test.as_ref().is_some_and(|p| p.ok), "{st:?}");

    // Server errors and a failing scenario: the test fails, with file:line when the map knows it.
    std::fs::write(
        fake.join("logs_Server.json"),
        r#"[{"m":"ServerScriptService.Server.Shop:1: attempt to index nil with 'Coins'","t":"MessageError","ts":5},
            {"m":"ServerScriptService.Server.Shop:1: attempt to index nil with 'Coins'","t":"MessageError","ts":6}]"#,
    )?;
    std::fs::write(
        fake.join("scenario.json"),
        r#"{"ok": false, "message": "coins did not go down"}"#,
    )?;
    let (ok, t, _) = call(
        &client,
        "studio_test",
        serde_json::json!({ "code": "return false", "capture": false, "sync_code": false }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.starts_with("FAILED — 1 error(s)"), "{t}");
    assert!(t.contains("coins did not go down"), "{t}");
    assert!(t.contains("×2"), "{t}");
    if has_rojo {
        assert!(t.contains("src/server/Shop.server.luau:1"), "{t}");
    }
    assert!(!checks::load_state(&paths, agent_id).last_test.unwrap().ok);

    // Outside a play test, studio_errors reads the edit Output; a second call shows only what is new.
    std::fs::write(
        fake.join("logs_Edit.json"),
        r#"[{"m":"Something broke","t":"MessageWarning","ts":1}]"#,
    )?;
    let (ok, t, _) = call(&client, "studio_errors", serde_json::json!({})).await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["playing"], false);
    assert_eq!(v["warnings"], 1);
    let (_, t, _) = call(&client, "studio_errors", serde_json::json!({})).await;
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["warnings"], 0, "{t}");
    let (_, t, _) = call(&client, "studio_errors", serde_json::json!({ "all": true })).await;
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["warnings"], 1, "{t}");

    // Views: capture needs a saved one; save the current camera, capture, then again (previous listed).
    let (ok, t, _) = call(
        &client,
        "studio_views",
        serde_json::json!({ "action": "capture" }),
    )
    .await;
    assert!(!ok && t.contains("no saved view"), "{t}");
    let (ok, t, _) = call(
        &client,
        "studio_views",
        serde_json::json!({ "action": "save", "name": "Spawn" }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.contains("\"position\": [\n        1.0"), "{t}");
    let (ok, t, images) = call(
        &client,
        "studio_views",
        serde_json::json!({ "action": "capture" }),
    )
    .await;
    assert!(ok, "{t}");
    assert_eq!(images, 1);
    assert!(captures.join("views.json").is_file());
    assert!(checks::load_state(&paths, agent_id).last_views.is_some());
    // A second capture in the same second would reuse the folder: wait for a new stamp.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (_, t, _) = call(
        &client,
        "studio_views",
        serde_json::json!({ "action": "capture" }),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert!(v["shots"][0]["before"].is_string(), "{t}");
    let (ok, _, _) = call(
        &client,
        "studio_views",
        serde_json::json!({ "action": "remove", "name": "Spawn" }),
    )
    .await;
    assert!(ok);

    // Performance: numbers and a saved measure; the second run compares with the first.
    let (ok, t, _) = call(
        &client,
        "studio_perf",
        serde_json::json!({ "seconds": 5, "sync_code": false }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.contains("Server memory: Script 12.5 MB"), "{t}");
    assert!(captures.join("perf").join("last.json").is_file());
    // Pretend the place had fewer instances last time.
    let last = captures.join("perf").join("last.json");
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&last)?)?;
    v["server_instances"] = 5000.into();
    std::fs::write(&last, v.to_string())?;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (ok, t, _) = call(
        &client,
        "studio_perf",
        serde_json::json!({ "seconds": 5, "sync_code": false }),
    )
    .await;
    assert!(ok && t.contains("server instances: 12000 (was 5000"), "{t}");
    assert!(
        !fake.join("playing").exists(),
        "the play test was not stopped"
    );

    // Interface: the small button and the text that doesn't fit, with a screenshot.
    let (ok, t, images) = call(
        &client,
        "studio_ui_check",
        serde_json::json!({ "wait": 0, "sync_code": false }),
    )
    .await;
    assert!(ok, "{t}");
    assert_eq!(images, 1);
    assert!(t.contains("Shop.Frame.Buy"), "{t}");
    assert!(t.contains("Hud.Title"), "{t}");
    assert!(captures.join("ui").is_dir());
    Ok(())
}
