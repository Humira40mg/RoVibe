//! A whole presentation video through the real MCP server: a take filmed from a real X11 screen with the
//! sound of one program only, then cut on a music. "Studio" is `fake-studio-view.py`.
//!
//! Needs a screen, a sound server, ffmpeg and Python's tkinter, so it only runs when asked:
//!
//! ```bash
//! pulseaudio --start && pactl load-module module-null-sink
//! xvfb-run -s "-screen 0 1920x1080x24" cargo test -p rovibe-mcp --test filming -- --ignored
//! ```

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rovibe_core::config::Environment;
use rovibe_core::{Ctx, Paths, games, video};
use rovibe_mcp::RovibeServer;

struct Kill(std::process::Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "needs a screen, a sound server, ffmpeg and tkinter"]
async fn films_and_cuts() -> anyhow::Result<()> {
    // SAFETY: single-threaded test binary; nothing else reads the environment yet.
    unsafe { std::env::set_var("ROVIBE_NO_TIMERS", "1") };
    let dir = tempfile::tempdir()?;
    let fake = dir.path().join("fake");
    std::fs::create_dir_all(&fake)?;
    let mut ctx = Ctx::open_with(Paths::under(&dir.path().join("home")))?;
    ctx.config.add_environment(Environment::new(
        "roblox",
        dir.path().join("games").to_str().unwrap(),
    ))?;
    ctx.config.studio.studio_mcp = Some(env!("CARGO_BIN_EXE_fake-studio-mcp").into());
    ctx.config.studio.launcher = vec![
        "sh".into(),
        "-c".into(),
        format!(
            "printf '%s\\n' \"${{2:-$1}}\" > '{}'",
            fake.join("opened").display()
        ),
        "sh".into(),
    ];
    ctx.config.studio.process_match = "no-such-studio-process-for-tests".into();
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
    std::fs::write(&world, b"world")?;
    let root = video::root(&ctx.config, &g)?;
    // SAFETY: as above.
    unsafe { std::env::set_var("FAKE_STUDIO_DIR", &fake) };
    let view = Kill(
        std::process::Command::new(std::env::var("PYTHON").unwrap_or("python3".into()))
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fake-studio-view.py"
            ))
            .arg(&fake)
            .spawn()?,
    );
    // Something else plays music on the computer meanwhile: it must not be heard.
    let song = dir.path().join("song.wav");
    video::run_ffmpeg(
        &[
            "-f", "lavfi", "-i",
            "aevalsrc='0.8*exp(-18*mod(t,0.5))*sin(2*PI*60*t)+0.2*gt(t,8)*exp(-40*mod(t,0.25))*(random(0)-0.5)+0.1*sin(2*PI*220*t)*gt(t,8)':s=48000:d=40",
            song.to_str().unwrap(),
        ]
        .map(String::from),
    )?;
    let other = Kill(
        std::process::Command::new("paplay")
            .args(["--client-name=Firefox", song.to_str().unwrap()])
            .spawn()?,
    );
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;

    let (srv_io, cli_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let s = RovibeServer::new(ctx).serve(srv_io).await?;
        s.waiting().await?;
        anyhow::Ok(())
    });
    let client = ().serve(cli_io).await?;
    let call = async |tool: &'static str, args: serde_json::Value| -> (String, usize) {
        let mut p = CallToolRequestParams::new(tool);
        if let serde_json::Value::Object(m) = args {
            p = p.with_arguments(m);
        }
        let r = client.call_tool(p).await.unwrap();
        let text: String = r
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect();
        assert_ne!(r.is_error, Some(true), "{tool}: {text}");
        println!("--- {tool}\n{text}");
        (
            text,
            r.content.iter().filter(|c| c.as_image().is_some()).count(),
        )
    };
    call(
        "lock_acquire",
        serde_json::json!({ "resource": "studio", "game": "boat-game" }),
    )
    .await;
    call("studio_switch", serde_json::json!({ "game": "boat-game" })).await;
    call(
        "video_project",
        serde_json::json!({ "game": "boat-game", "title": "Boat trailer" }),
    )
    .await;
    let (t, images) = call(
        "video_shoot",
        serde_json::json!({ "name": "race", "seconds": 5, "warmup": 0, "sync_code": false,
            "camera": { "kind": "orbit", "target": "Workspace.Boat" } }),
    )
    .await;
    assert_eq!(images, 1);
    assert!(t.contains("1300×732"), "{t}");
    drop((view, other));
    let take: video::Take = serde_json::from_str(&std::fs::read_to_string(
        root.join("boat-trailer/takes/01-race.json"),
    )?)?;
    assert!((take.seconds - 5.0).abs() < 0.1 && take.sound);
    let file = root.join("boat-trailer").join(&take.file);
    // The picture turns white every second: the beep is heard at the same moment, and nothing else.
    let mut hits = take.hits.clone();
    hits.sort_by(f64::total_cmp);
    assert_eq!(hits.len(), 4, "only the beeps are heard: {hits:?}");
    for (i, h) in hits.iter().enumerate() {
        let white = (0..60)
            .map(|k| i as f64 + 0.6 + k as f64 / 60.0)
            .find(|t| video::frame(&file, *t, 64).is_ok_and(|f| f.get_pixel(3, 3)[0] > 220))
            .expect("a white image");
        println!("beep {h:.3} white {white:.3}");
        assert!(
            (h - white).abs() < 0.09,
            "beep at {h:.3}, picture at {white:.3}"
        );
        // The take starts when the action does.
        assert!((white - (i as f64 + 1.0)).abs() < 0.06, "{white}");
    }
    call(
        "video_music",
        serde_json::json!({ "game": "boat-game", "file": song, "user_said": "celle-là" }),
    )
    .await;
    let (t, images) = call(
        "video_montage",
        serde_json::json!({ "game": "boat-game", "shots": [
            { "take": "race", "beats": 4 },
            { "take": "race", "beats": 2, "from": 0.2, "effect": "punch" },
            { "take": "race", "beats": 2, "hit": 3.0, "on": 1, "text": "Race your friends" },
        ] }),
    )
    .await;
    assert_eq!(images, 1);
    assert!(
        t.contains("v1") && t.contains("Cuts (s): 0.00 2.00 3.00"),
        "{t}"
    );
    if let Ok(keep) = std::env::var("ROVIBE_KEEP_VIDEO") {
        std::process::Command::new("cp")
            .arg("-r")
            .arg(&root)
            .arg(keep)
            .status()?;
    }
    Ok(())
}
