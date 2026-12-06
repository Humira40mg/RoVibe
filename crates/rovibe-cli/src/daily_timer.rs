//! Daily systemd user timers (`OnCalendar=daily`, `Persistent=true`: a run missed while the computer was
//! off happens at the next start). Used by `rovibe stats timer` and `rovibe backup timer`.

use std::path::PathBuf;

use rovibe_core::util::display_path;
use rovibe_core::{Ctx, journal};
use serde_json::json;

use crate::print_json;

pub struct Daily {
    /// Unit name without suffix, e.g. `rovibe-stats`.
    pub unit: &'static str,
    /// What it does, for the unit description.
    pub what: &'static str,
    /// `rovibe` arguments it runs.
    pub args: &'static str,
    /// Journal event of an install.
    pub journal: &'static str,
    /// Command that installs it, for `status`.
    pub hint: &'static str,
}

fn unit_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| rovibe_core::util::home_dir().join(".config"))
        .join("systemd/user")
}

fn systemctl(args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

impl Daily {
    fn timer(&self) -> String {
        format!("{}.timer", self.unit)
    }

    fn units(&self) -> (String, String) {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"));
        let home = std::env::var("ROVIBE_HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .map(|h| format!("Environment=ROVIBE_HOME={h}\n"))
            .unwrap_or_default();
        (
            format!(
                "[Unit]\nDescription=RoVibe: {}\n\n[Service]\nType=oneshot\n{home}ExecStart={} {}\n",
                self.what,
                exe.display(),
                self.args
            ),
            format!(
                "[Unit]\nDescription=RoVibe: {} (daily)\n\n[Timer]\nOnCalendar=daily\nRandomizedDelaySec=30min\n\
                 Persistent=true\n\n[Install]\nWantedBy=timers.target\n",
                self.what
            ),
        )
    }

    pub fn install(&self, ctx: &Ctx, print: bool, json: bool) -> anyhow::Result<()> {
        let (service, timer) = self.units();
        if print {
            println!(
                "==> {u}.service <==\n{service}\n==> {u}.timer <==\n{timer}",
                u = self.unit
            );
            return Ok(());
        }
        anyhow::ensure!(
            std::env::var_os("ROVIBE_NO_TIMERS").is_none(),
            "ROVIBE_NO_TIMERS is set: not installing a timer (use --print)"
        );
        let dir = unit_dir();
        std::fs::create_dir_all(&dir)?;
        rovibe_core::util::write_atomic(
            &dir.join(format!("{}.service", self.unit)),
            service.as_bytes(),
        )?;
        rovibe_core::util::write_atomic(&dir.join(self.timer()), timer.as_bytes())?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", &self.timer()])?;
        journal::log(&ctx.db, "user", None, self.journal, &json!({ "dir": dir }))?;
        if json {
            return print_json(&json!({ "installed": dir }));
        }
        println!("{} enabled (daily) in {}", self.timer(), display_path(&dir));
        Ok(())
    }

    pub fn remove(&self, json: bool) -> anyhow::Result<()> {
        let dir = unit_dir();
        let _ = systemctl(&["disable", "--now", &self.timer()]);
        let a = std::fs::remove_file(dir.join(self.timer())).is_ok();
        let b = std::fs::remove_file(dir.join(format!("{}.service", self.unit))).is_ok();
        let _ = systemctl(&["daemon-reload"]);
        if json {
            return print_json(&json!({ "removed": a || b }));
        }
        println!(
            "{}",
            if a || b {
                "removed"
            } else {
                "no timer installed"
            }
        );
        Ok(())
    }

    pub fn status(&self, json: bool) -> anyhow::Result<()> {
        let installed = unit_dir().join(self.timer()).exists();
        let (active, next) = if installed {
            (
                systemctl(&["is-active", &self.timer()])?,
                systemctl(&[
                    "show",
                    &self.timer(),
                    "--property=NextElapseUSecRealtime",
                    "--value",
                ])?,
            )
        } else {
            (String::new(), String::new())
        };
        if json {
            return print_json(&json!({ "installed": installed, "active": active, "next": next }));
        }
        if installed {
            println!("{}: {active}, next run {next}", self.timer());
        } else {
            println!("not installed ({})", self.hint);
        }
        Ok(())
    }
}
