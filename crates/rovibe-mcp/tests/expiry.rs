//! Expiry effects against a fake Studio MCP server (own test binary: it sets process-wide variables).

use rovibe_core::{Ctx, Paths};

/// Expiry closes Studio only after everything open in it was saved.
#[tokio::test(flavor = "current_thread")]
async fn expiry_never_closes_unsaved_studio() -> anyhow::Result<()> {
    use rovibe_core::locks::{Holder, Resource};
    use rovibe_core::procs::ProcId;
    use rovibe_mcp::ops;
    use std::sync::Mutex;
    use std::time::Duration;

    // SAFETY: this test binary has a single test; nothing else reads the environment.
    unsafe { std::env::set_var("ROVIBE_NO_TIMERS", "1") };
    let dir = tempfile::tempdir()?;
    let fake = dir.path().join("fake");
    std::fs::create_dir_all(&fake)?;
    std::fs::write(fake.join("opened"), "/games/x/worlds/world.rbxl\n")?;
    let marker = format!("rovibe-fake-studio-{}", std::process::id());
    let mut ctx = Ctx::open_with(Paths::under(&dir.path().join("home")))?;
    ctx.config.studio.studio_mcp = Some(env!("CARGO_BIN_EXE_fake-studio-mcp").into());
    ctx.config.studio.process_match = marker.clone();
    ctx.config.locks.studio_grace_s = 2;
    let ctx = Mutex::new(ctx);
    // SAFETY: this test binary has a single test; nothing else reads the environment.
    unsafe { std::env::set_var("FAKE_STUDIO_DIR", &fake) };

    // A stand-in "Studio" process whose command line carries the marker.
    let mut studio = std::process::Command::new("sh")
        .args(["-c", "sleep 60; true", &marker])
        .spawn()?;
    let holder = Holder {
        label: "agent:t".into(),
        agent_id: None,
        owner: ProcId::current(),
    };
    let take = |h: Holder| ops::AcquireArgs {
        resource: Resource::Studio,
        holder: h,
        game: None,
        ttl_s: Some(1),
        wait: Duration::ZERO,
    };

    // 0. Studio runs but reports no open place (transient state): nothing was saved, so it stays open.
    std::fs::write(fake.join("opened"), "")?;
    ops::acquire(&ctx, take(holder.clone())).await?;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(ops::reap(&ctx).await?.len(), 1);
    assert!(
        studio.try_wait()?.is_none(),
        "Studio must not be closed when nothing was saved"
    );
    std::fs::write(fake.join("opened"), "/games/x/worlds/world.rbxl\n")?;

    // 1. The save needs the user: the lock is freed but Studio stays open.
    std::fs::write(fake.join("needs_user"), "")?;
    ops::acquire(&ctx, take(holder.clone())).await?;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let reaped = ops::reap(&ctx).await?;
    assert_eq!(reaped.len(), 1);
    assert!(
        studio.try_wait()?.is_none(),
        "Studio must not be closed with unsaved work"
    );

    // 2. Saves succeed: Studio is closed.
    std::fs::remove_file(fake.join("needs_user"))?;
    ops::acquire(&ctx, take(holder)).await?;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    ops::reap(&ctx).await?;
    let status = tokio::task::spawn_blocking(move || studio.wait()).await??;
    assert!(!status.success(), "Studio closed by SIGTERM");
    assert_eq!(std::fs::read_to_string(fake.join("saves"))?.trim(), "1");
    Ok(())
}
