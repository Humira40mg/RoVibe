//! Two studio holders at once (`[locks] studio_holders = 2`): each works in its own Studio place,
//! never in the other's. Against the fake Studio MCP server; the other holder is a real process
//! (a `sleep`) whose lock and Studio session are written straight into the database.

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rovibe_core::config::Environment;
use rovibe_core::procs::ProcId;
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
async fn two_holders_each_work_in_their_own_studio() -> anyhow::Result<()> {
    // SAFETY: single-threaded test binary section; no other thread reads the environment yet.
    unsafe { std::env::set_var("ROVIBE_NO_TIMERS", "1") };
    let dir = tempfile::tempdir()?;
    let fake = dir.path().join("fake");
    std::fs::create_dir_all(&fake)?;
    let opened = fake.join("opened");
    let home = dir.path().join("home");

    let mut ctx = Ctx::open_with(Paths::under(&home))?;
    ctx.config.add_environment(Environment::new(
        "roblox",
        dir.path().join("games").to_str().unwrap(),
    ))?;
    ctx.config.studio.studio_mcp = Some(env!("CARGO_BIN_EXE_fake-studio-mcp").into());
    // Each launch opens one more Studio window: a line more in `opened`.
    ctx.config.studio.launcher = vec![
        "sh".into(),
        "-c".into(),
        format!("printf '%s\\n' \"${{2:-$1}}\" >> '{}'", opened.display()),
        "sh".into(),
    ];
    ctx.config.studio.process_match = "no-such-studio-process-for-tests".into();
    ctx.config.studio.open_timeout_s = 20;
    ctx.config.locks.studio_holders = 2;
    ctx.save_config()?;
    let mut world_of = Vec::new();
    for name in ["Boat Game", "Space Game"] {
        let g = games::add(
            &ctx.db,
            &ctx.config,
            games::NewGame {
                name: name.into(),
                ..Default::default()
            },
        )?;
        let w = games::world_file(&ctx.config, &g).unwrap();
        std::fs::create_dir_all(w.parent().unwrap())?;
        std::fs::write(&w, name.as_bytes())?;
        world_of.push((g, w));
    }
    let (boat, boat_world) = world_of[0].clone();

    // The other holder: its lock, and Boat Game's world open in its Studio (studio-0).
    let mut other = std::process::Command::new("sleep").arg("600").spawn()?;
    let o = ProcId::of(other.id()).unwrap();
    let now = rovibe_core::util::now();
    ctx.db.execute(
        "INSERT INTO lock (resource, holder_label, owner_pid, owner_starttime, acquired_at, expires_at, max_until)
         VALUES ('studio', 'agent:other', ?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![o.pid, o.starttime as i64, now, now + 900, now + 3600],
    )?;
    std::fs::write(&opened, format!("{}\n", boat_world.display()))?;
    ctx.db.execute(
        "INSERT INTO studio_session (game_id, kind, file_path, studio_id, opened_at, holder, owner_pid, owner_starttime)
         VALUES (?1, 'world', ?2, 'studio-0', ?3, 'agent:other', ?4, ?5)",
        rusqlite::params![boat.id, boat_world.to_str(), now, o.pid, o.starttime as i64],
    )?;
    // SAFETY: as above.
    unsafe { std::env::set_var("FAKE_STUDIO_DIR", &fake) };

    let (srv_io, cli_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let s = RovibeServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;

    // A second place is free: taken at once.
    let (ok, t) = call(
        &client,
        "lock_acquire",
        serde_json::json!({ "resource": "studio" }),
    )
    .await;
    assert!(ok && t.contains("\"outcome\": \"acquired\""), "{t}");

    // The other holder's world is never opened a second time, nor taken over.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game" }),
    )
    .await;
    assert!(
        !ok && t.contains("agent:other") && t.contains("scratch"),
        "{t}"
    );

    // Another game: opened in a new Studio window; the other's place is not saved or closed.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "space-game" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(
        (v["studio_id"].as_str(), v["reused"].as_bool()),
        (Some("studio-1"), Some(false))
    );
    assert!(!fake.join("saves").exists(), "a place was saved");

    // A scratch copy of Boat Game: only the caller's own place is saved first.
    let (ok, t) = call(
        &client,
        "studio_switch",
        serde_json::json!({ "game": "boat-game", "target": "scratch" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["studio_id"], "studio-2", "{t}");
    assert_eq!(std::fs::read_to_string(fake.join("saves"))?.trim(), "1");
    assert_eq!(std::fs::read_to_string(&opened)?.lines().count(), 3);

    // Status: two holders of two places; the caller's own Studio place.
    let (_, t) = call(&client, "lock_status", serde_json::json!({})).await;
    let v: serde_json::Value = serde_json::from_str(&t)?;
    assert_eq!(v["holders_allowed"]["studio"], 2, "{t}");
    assert_eq!(v["locks"].as_array().unwrap().len(), 2, "{t}");
    assert_eq!(v["studio_open"]["studio_id"], "studio-2", "{t}");

    // Releasing saves only the caller's place; the other's session stays open.
    let (ok, t) = call(
        &client,
        "lock_release",
        serde_json::json!({ "resource": "studio" }),
    )
    .await;
    assert!(ok, "{t}");
    let v: serde_json::Value = serde_json::from_str(&t)?;
    let saves = v["session_end"]["saves"].as_array().unwrap();
    assert_eq!(saves.len(), 1, "{t}");
    assert_eq!(saves[0]["studio_id"], "studio-2");
    {
        let db = rusqlite::Connection::open(Paths::under(&home).db_file())?;
        let open: Vec<String> = db
            .prepare("SELECT studio_id FROM studio_session WHERE closed_at IS NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(open, ["studio-0"]);
    }
    client.cancel().await?;
    other.kill()?;
    let _ = other.wait();
    Ok(())
}
