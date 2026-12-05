//! Linux process helpers: identity (pid + start time), liveness, search by command line, termination.
//!
//! A pid alone is not an identity (pids are reused), so every owner RoVibe records is a pair
//! `(pid, starttime)` where `starttime` is field 22 of `/proc/<pid>/stat` (clock ticks since boot).

use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ProcId {
    pub pid: u32,
    pub starttime: u64,
}

impl ProcId {
    /// Identity of a running process, or `None` if it does not exist.
    pub fn of(pid: u32) -> Option<ProcId> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        Some(ProcId {
            pid,
            starttime: parse_starttime(&stat)?,
        })
    }

    pub fn current() -> ProcId {
        ProcId::of(std::process::id()).expect("/proc/self/stat is readable")
    }

    /// The parent of this process (the shell or agent that ran a `rovibe` command).
    pub fn parent() -> Option<ProcId> {
        ProcId::of(std::os::unix::process::parent_id())
    }

    /// True while the very same process (same pid *and* start time) is running and not a zombie.
    pub fn is_alive(&self) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", self.pid)) else {
            return false;
        };
        parse_starttime(&stat) == Some(self.starttime) && parse_state(&stat) != Some('Z')
    }
}

/// `/proc/<pid>/stat`: "pid (comm) state ppid …"; comm may contain spaces and parentheses,
/// so fields are counted after the *last* ')'.
fn after_comm(stat: &str) -> Option<Vec<&str>> {
    let close = stat.rfind(')')?;
    Some(stat[close + 1..].split_whitespace().collect())
}

fn parse_state(stat: &str) -> Option<char> {
    after_comm(stat)?.first()?.chars().next()
}

fn parse_starttime(stat: &str) -> Option<u64> {
    // Field 3 (state) is index 0 after comm, so field 22 (starttime) is index 19.
    after_comm(stat)?.get(19)?.parse().ok()
}

fn parse_ppid(stat: &str) -> Option<u32> {
    after_comm(stat)?.get(1)?.parse().ok()
}

fn parse_comm(stat: &str) -> Option<String> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    Some(stat[open + 1..close].to_string())
}

/// `(pid, comm)` of `pid`'s ancestors, nearest first (stops at pid 1).
pub fn ancestors(pid: u32) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut cur = pid;
    while cur > 1 && out.len() < 64 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{cur}/stat")) else {
            break;
        };
        let Some(ppid) = parse_ppid(&stat) else { break };
        if ppid <= 1 {
            break;
        }
        let comm = std::fs::read_to_string(format!("/proc/{ppid}/stat"))
            .ok()
            .and_then(|s| parse_comm(&s))
            .unwrap_or_default();
        out.push((ppid, comm));
        cur = ppid;
    }
    out
}

/// Who owns a lock taken by a `rovibe` command: the nearest `claude` ancestor when run by an agent
/// (its shell exits after each command, the session does not), otherwise the parent shell.
pub fn command_owner() -> Option<ProcId> {
    let anc = ancestors(std::process::id());
    anc.iter()
        .find(|(_, c)| c == "claude")
        .and_then(|(p, _)| ProcId::of(*p))
        .or_else(ProcId::parent)
}

/// True when some ancestor is a `claude` process (the command was run by an agent).
pub fn run_by_agent() -> bool {
    ancestors(std::process::id())
        .iter()
        .any(|(_, c)| c == "claude")
}

/// Every pid whose command line contains `needle` (case-insensitive), excluding this process.
pub fn find_by_cmdline(needle: &str) -> Vec<u32> {
    let needle = needle.to_lowercase();
    let me = std::process::id();
    let mut out = Vec::new();
    for (pid, cmd) in all_cmdlines() {
        if pid != me && cmd.to_lowercase().contains(&needle) {
            out.push(pid);
        }
    }
    out.sort_unstable();
    out
}

fn all_cmdlines() -> Vec<(u32, String)> {
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let raw =
                std::fs::read(Path::new("/proc").join(pid.to_string()).join("cmdline")).ok()?;
            let cmd = String::from_utf8_lossy(&raw).replace('\0', " ");
            Some((pid, cmd.trim().to_string()))
        })
        .collect()
}

/// `root` and all its descendants, parents first.
pub fn tree(root: u32) -> Vec<u32> {
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return vec![root];
    };
    let pairs: Vec<(u32, u32)> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            Some((pid, parse_ppid(&stat)?))
        })
        .collect();
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        out.extend(pairs.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
        i += 1;
    }
    out
}

fn signal(pid: u32, sig: i32) -> bool {
    // SAFETY: kill(2) has no memory-safety preconditions.
    unsafe { libc::kill(pid as libc::pid_t, sig) == 0 }
}

/// SIGTERM to every pid, wait up to `grace`, then SIGKILL the survivors. Returns the pids killed with SIGKILL.
pub fn terminate(pids: &[u32], grace: Duration) -> Vec<u32> {
    let ids: Vec<ProcId> = pids.iter().filter_map(|p| ProcId::of(*p)).collect();
    for id in &ids {
        signal(id.pid, libc::SIGTERM);
    }
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && ids.iter().any(|i| i.is_alive()) {
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut killed = Vec::new();
    for id in ids.iter().filter(|i| i.is_alive()) {
        if signal(id.pid, libc::SIGKILL) {
            killed.push(id.pid);
        }
    }
    killed
}

/// True when stdin is a terminal (used to make sure `lock break` is typed by a person).
pub fn stdin_is_tty() -> bool {
    // SAFETY: isatty(3) only inspects the descriptor.
    unsafe { libc::isatty(0) == 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_parsing_handles_spaces_in_comm() {
        let stat = "1234 (my (weird) proc) S 1 1234 1234 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 10";
        assert_eq!(parse_state(stat), Some('S'));
        assert_eq!(parse_ppid(stat), Some(1));
        assert_eq!(parse_starttime(stat), Some(987654));
        assert_eq!(parse_comm(stat).as_deref(), Some("my (weird) proc"));
    }

    #[test]
    fn self_is_alive_and_fake_starttime_is_not() {
        let me = ProcId::current();
        assert!(me.is_alive());
        assert!(
            !ProcId {
                starttime: me.starttime + 1,
                ..me
            }
            .is_alive()
        );
        assert!(ProcId::parent().is_some());
        assert_eq!(
            ancestors(me.pid).first().map(|a| a.0),
            Some(std::os::unix::process::parent_id())
        );
    }

    #[test]
    fn terminate_kills_a_child_and_tree_finds_it() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let me = std::process::id();
        assert!(tree(me).contains(&child.id()));
        let killed = terminate(&[child.id()], Duration::from_secs(2));
        assert!(killed.is_empty(), "sleep exits on SIGTERM");
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
