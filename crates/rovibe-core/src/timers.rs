//! Transient systemd user timers (plan §3.2, decision 2): no RoVibe daemon. When a lock is taken or
//! renewed, a one-shot timer is armed for its deadline; it runs `rovibe lock reap`, which frees the
//! lock and closes Studio or frees VRAM. Reaping also happens on every RoVibe call and in the window,
//! so a missing systemd only delays the effects, it never leaves a lock stuck.

use std::path::Path;
use std::process::{Command, Stdio};

/// Timers are off when `ROVIBE_NO_TIMERS` is set (tests) or `systemd-run` is not available.
pub fn enabled() -> bool {
    std::env::var_os("ROVIBE_NO_TIMERS").is_none() && which("systemd-run")
}

fn which(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

/// Arms `<rovibe> <args…>` to run `delay_s` seconds from now. Returns the unit name.
pub fn schedule(name: &str, delay_s: i64, rovibe: &Path, args: &[&str]) -> anyhow::Result<String> {
    let unit = sanitize(name);
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--quiet", "--collect"])
        .arg(format!("--unit={unit}"))
        .arg(format!("--on-active={}s", delay_s.max(1)))
        .arg("--timer-property=AccuracySec=1s");
    if let Some(home) = std::env::var_os("ROVIBE_HOME") {
        cmd.arg(format!("--setenv=ROVIBE_HOME={}", home.to_string_lossy()));
    }
    for var in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Ok(v) = std::env::var(var) {
            cmd.arg(format!("--setenv={var}={v}"));
        }
    }
    cmd.arg("--").arg(rovibe).args(args);
    let out = cmd.stdin(Stdio::null()).output()?;
    anyhow::ensure!(
        out.status.success(),
        "systemd-run failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(unit)
}

/// Stops a timer armed by `schedule` (no error if it already fired or never existed).
pub fn cancel(unit: &str) {
    let _ = Command::new("systemctl")
        .args(["--user", "stop", "--quiet"])
        .arg(format!("{unit}.timer"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// systemd unit names: letters, digits and `:-_.\` only.
fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn unit_names_are_safe() {
        assert_eq!(
            super::sanitize("rovibe-lock studio/42"),
            "rovibe-lock-studio-42"
        );
    }
}
