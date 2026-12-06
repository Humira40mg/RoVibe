//! `rovibe backup`: database, config and game memory (libraries on request), restore with a safety archive,
//! pruning of automatic archives.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn rovibe(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rovibe"))
        .env("ROVIBE_HOME", home)
        .env("ROVIBE_NO_TIMERS", "1")
        .args(args)
        .output()
        .unwrap()
}

fn json(home: &Path, args: &[&str]) -> Value {
    let mut a = args.to_vec();
    a.push("--json");
    let o = rovibe(home, &a);
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap()
}

#[test]
fn backup_and_restore_everything_rovibe_owns() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let root = tempfile::tempdir().unwrap();
    let r = root.path();
    json(h, &["env", "add", "main", r.to_str().unwrap()]);
    json(h, &["game", "add", "Boat Race"]);
    let note = r.join("_memory/boat-race/systems/boats.md");
    std::fs::create_dir_all(note.parent().unwrap()).unwrap();
    std::fs::write(&note, "# Boats\nSpeed 12.\n").unwrap();
    let lib = r.join("_library/sfx/splash.wav");
    std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
    std::fs::write(&lib, b"RIFF").unwrap();

    // Default: no libraries, into the backup folder.
    let b = json(h, &["backup", "now"]);
    assert_eq!(b["config"], true);
    assert_eq!(b["vaults"].as_array().unwrap().len(), 1);
    assert!(b["libraries"].as_array().unwrap().is_empty());
    let auto = b["archive"].as_str().unwrap().to_string();
    assert!(auto.contains("/data/backups/rovibe-"), "{auto}");
    let l = json(h, &["backup", "list"]);
    assert_eq!(l["archives"].as_array().unwrap().len(), 1);

    let full = h.join("full.tar.zst");
    let b = json(
        h,
        &[
            "backup",
            "now",
            "--libraries",
            "--out",
            full.to_str().unwrap(),
        ],
    );
    assert_eq!(b["libraries"].as_array().unwrap().len(), 1);

    // Things change: a note is lost, the library file too, the config gets another environment.
    std::fs::remove_file(&note).unwrap();
    std::fs::remove_file(&lib).unwrap();
    let other = tempfile::tempdir().unwrap();
    json(h, &["env", "add", "other", other.path().to_str().unwrap()]);

    let o = rovibe(h, &["backup", "restore", full.to_str().unwrap()]);
    assert!(!o.status.success(), "restore needs --yes");
    let rr = json(h, &["backup", "restore", full.to_str().unwrap(), "--yes"]);
    assert_eq!(
        std::fs::read_to_string(&note).unwrap(),
        "# Boats\nSpeed 12.\n"
    );
    assert!(lib.exists());
    assert!(rr["restore"]["previous_config"].as_str().is_some());
    let envs = json(h, &["env", "list"]);
    let names: Vec<&str> = envs
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert_eq!(names, vec!["main"], "config.toml restored");
    // The state before the restore is kept, and is never pruned.
    let before = rr["before_restore"].as_str().unwrap();
    assert!(before.contains("rovibe-before-restore-") && Path::new(before).exists());
    let g = json(h, &["game", "list"]);
    assert_eq!(g.as_array().unwrap().len(), 1);

    let t = rovibe(h, &["backup", "timer", "install", "--print"]);
    let out = String::from_utf8_lossy(&t.stdout);
    assert!(
        out.contains("OnCalendar=daily") && out.contains("backup now"),
        "{out}"
    );
}
