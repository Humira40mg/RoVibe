//! Play tests, Studio errors and saved views through the real MCP server, against the fake Studio MCP
//! server (src/bin/fake-studio-mcp.rs).

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rovibe_core::config::Environment;
use rovibe_core::{Ctx, Paths, asks, checks, games};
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

/// The user: answers the next question an agent asks.
fn answer_next(paths: &Paths, allow: bool) -> std::thread::JoinHandle<asks::Ask> {
    let paths = paths.clone();
    std::thread::spawn(move || {
        loop {
            if let Some(a) = asks::open(&paths).into_iter().next() {
                asks::answer(&paths, &a.id, allow, asks::By::Window).unwrap();
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    })
}

/// The jobs waiting for the plugin, or taken by it.
fn jobs_left(paths: &Paths) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(paths.state_dir.join("bridge/jobs"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// A stand-in for the Studio plugin: polls the bridge and answers its jobs.
fn fake_plugin(port: u16) {
    use std::io::{Read, Write};
    let http = |req: String| -> Option<serde_json::Value> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        s.write_all(req.as_bytes()).ok()?;
        let mut out = String::new();
        s.read_to_string(&mut out).ok()?;
        serde_json::from_str(out.split("\r\n\r\n").nth(1)?).ok()
    };
    loop {
        let Some(r) = http(format!(
            "GET /poll?v=1&placeId=0&place=Boat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        )) else {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        };
        let job = &r["job"];
        if job.is_null() {
            continue;
        }
        let answer = match job["kind"].as_str() {
            Some("snapshot") => serde_json::json!({ "ok": true, "count": 12 }),
            Some("diff") => serde_json::json!({ "ok": true, "count": 13, "added_count": 1,
                "removed_count": 0, "changed_count": 1, "added": ["Workspace.Lamp (Part)"],
                "removed": [], "changed": [{ "path": "Workspace.Door", "what": ["position"] }] }),
            Some("multiplayer") => {
                assert!(
                    job["args"]["source"]
                        .as_str()
                        .unwrap()
                        .contains("ok = true")
                );
                serde_json::json!({ "ok": true, "value": serde_json::json!({
                    "ok": true, "message": "spawns apart", "players": 3,
                    "errors": ["ServerScriptService.Server.Shop:1: attempt to index nil"],
                    "trails": [
                        { "name": "Player1", "points": [[0, 0, 0], [1, 10, 5], [2, 20, 5]], "events": [] },
                        { "name": "Player2", "points": [[0, 5, 0], [1, 5, -10]], "events": [[1, "died"]] }
                    ] }).to_string() })
            }
            _ => serde_json::json!({ "ok": false, "error": "unknown" }),
        };
        let body = answer.to_string();
        http(format!(
            "POST /result/{} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{body}",
            job["id"].as_str().unwrap(),
            body.len()
        ));
    }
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
    // RoVibe's Studio plugin talks to a bridge on a free port (started below, with a fake plugin).
    ctx.config.studio.bridge_port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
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

    {
        let (cfg, p) = (ctx.config.clone(), paths.clone());
        std::thread::spawn(move || {
            rovibe_core::studiobridge::serve(&cfg, &p, std::path::Path::new("rovibe"))
        });
        let port = ctx.config.studio.bridge_port;
        std::thread::spawn(move || fake_plugin(port));
    }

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
    assert!(t.contains("\"position\":[1.0"), "{t}");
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
    // The previous picture comes back beside the new one.
    assert!(v["shots"][0]["compare"].is_string(), "{t}");
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (ok, t, images) = call(
        &client,
        "studio_views",
        serde_json::json!({ "action": "capture", "labels": true, "compare": false }),
    )
    .await;
    assert!(ok && images == 1, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["shots"][0]["labels"], 1, "{t}");
    assert!(v["shots"][0]["compare"].is_null(), "{t}");

    // A film: numbered frames on one sheet, the frames kept.
    let (ok, t, images) = call(
        &client,
        "studio_film",
        serde_json::json!({ "frames": 3, "every_ms": 100, "code": "print('boom')", "sync_code": false }),
    )
    .await;
    assert!(ok, "{t}");
    assert_eq!(images, 1);
    assert!(t.contains("3 frames over"), "{t}");
    assert!(
        !fake.join("playing").exists(),
        "the film stops its play test"
    );
    let film = std::fs::read_dir(captures.join("film"))?
        .flatten()
        .next()
        .unwrap()
        .path();
    assert!(film.join("01.png").is_file() && film.join("sheet.jpg").is_file());
    let log = std::fs::read_to_string(fake.join("luau.log"))?;
    assert!(
        log.contains("task.spawn(function()\nprint('boom')\nend)"),
        "{log}"
    );

    // Every side of the selection, with names, and the camera put back.
    let (ok, t, images) = call(
        &client,
        "studio_angles",
        serde_json::json!({ "angles": ["front", "3/4"] }),
    )
    .await;
    assert!(ok, "{t}");
    assert_eq!(images, 1);
    assert!(
        t.starts_with("Workspace.Boat — 4.0 × 6.0 × 12.0 studs"),
        "{t}"
    );
    assert!(t.contains("Angles: front, three-quarter"), "{t}");
    let log = std::fs::read_to_string(fake.join("luau.log"))?;
    assert!(
        log.contains("workspace.CurrentCamera.CFrame = CFrame.new(0.0000, 10.0000"),
        "camera restored"
    );
    let (ok, t, _) = call(
        &client,
        "studio_angles",
        serde_json::json!({ "angles": ["below"] }),
    )
    .await;
    assert!(!ok && t.contains("unknown angle"), "{t}");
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

    // Remote fuzzing: Buy breaks (a new server error, a call that never answers), Ping holds.
    std::fs::write(fake.join("logs_Server.json"), "[]")?;
    std::fs::write(
        fake.join("fuzz_errors.json"),
        r#"[{"m":"ServerScriptService.Server.Shop:1: attempt to compare number and nil","t":"MessageError","ts":50}]"#,
    )?;
    let (ok, t, _) = call(
        &client,
        "studio_fuzz_remotes",
        serde_json::json!({ "sync_code": false }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(
        t.starts_with("2 remote(s) tried with bad input: 1 let it through badly."),
        "{t}"
    );
    assert!(
        t.contains("ReplicatedStorage.Remotes.Buy (RemoteFunction)"),
        "{t}"
    );
    assert!(t.contains("attempt to compare number and nil"), "{t}");
    assert!(t.contains("1 call(s) never answered"), "{t}");
    assert!(t.contains("Held: ReplicatedStorage.Remotes.Ping."), "{t}");
    assert!(!fake.join("playing").exists());

    // Through the plugin: world differences and a multiplayer test.
    let (ok, t, _) = call(
        &client,
        "studio_world_diff",
        serde_json::json!({ "action": "snapshot" }),
    )
    .await;
    assert!(ok && t.contains("12 instances"), "{t}");
    let (ok, t, _) = call(
        &client,
        "studio_world_diff",
        serde_json::json!({ "action": "diff" }),
    )
    .await;
    assert!(ok, "{t}");
    assert!(t.contains("1 added, 0 removed, 1 changed"), "{t}");
    assert!(t.contains("~ Workspace.Door (position)"), "{t}");
    // The user is asked before several players start, and refuses: nothing reaches Studio.
    let multi = serde_json::json!({ "players": 3, "scenario": "buy", "sync_code": false,
        "why": "Two boats must not share a spawn" });
    let before = checks::load_state(&paths, agent_id).last_test;
    let user = answer_next(&paths, false);
    let (ok, t, _) = call(&client, "studio_multiplayer_test", multi.clone()).await;
    assert!(!ok && t.contains("the user refused it"), "{t}");
    let ask = user.join().unwrap();
    assert_eq!((ask.players, ask.game.as_str()), (3, "Boat Game"));
    assert_eq!(ask.why, "Two boats must not share a spawn");
    assert_eq!(ask.who, "tester");
    assert!(jobs_left(&paths).is_empty(), "no test was left for Studio");
    assert_eq!(checks::load_state(&paths, agent_id).last_test, before);

    // The agent stops waiting: the question goes away.
    {
        let mut p = CallToolRequestParams::new("studio_multiplayer_test");
        if let serde_json::Value::Object(m) = multi.clone() {
            p = p.with_arguments(m);
        }
        let h = client
            .send_cancellable_request(
                rmcp::model::ClientRequest::CallToolRequest(rmcp::model::CallToolRequest::new(p)),
                rmcp::service::PeerRequestOptions::no_options(),
            )
            .await?;
        while asks::open(&paths).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        h.cancel(None).await?;
        let mut left = 50;
        while !asks::open(&paths).is_empty() && left > 0 {
            left -= 1;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(asks::open(&paths).is_empty(), "the question stayed");
    }

    // The user allows it: it starts right away.
    let user = answer_next(&paths, true);
    let (ok, t, images) = call(&client, "studio_multiplayer_test", multi).await;
    let ask = user.join().unwrap();
    assert_eq!(asks::state(&paths, &ask), asks::State::Started);
    assert!(ok, "{t}");
    assert_eq!(images, 1, "the players' paths");
    assert!(t.contains("multiplayer-paths.png"), "{t}");
    assert!(
        t.starts_with(
            "FAILED — 3 players asked, 3 joined, scenario tests/buy.scenario.luau: spawns apart"
        ),
        "{t}"
    );
    if has_rojo {
        assert!(t.contains("src/server/Shop.server.luau:1"), "{t}");
    }
    let st = checks::load_state(&paths, agent_id);
    assert!(
        st.last_test
            .as_ref()
            .is_some_and(|p| !p.ok && p.summary.contains("3 players")),
        "{st:?}"
    );
    Ok(())
}
