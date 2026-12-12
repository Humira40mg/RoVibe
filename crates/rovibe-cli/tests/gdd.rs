//! `rovibe gdd …` against a fake `claude` (ROVIBE_CLAUDE), in a throw-away ROVIBE_HOME.

use std::process::Command;

/// Fake Claude Code in print mode: reads the prompt on stdin, answers like `claude -p --output-format
/// json` by what the prompt asks (draft, review or a part of the document).
const FAKE_CLAUDE: &str = r###"#!/bin/sh
prompt=$(cat)
printf '%s %s %s %s\n' "$1" "$2" "$3" "$4" >> "$FAKE_DIR/calls.log"
ask=$(printf '%s\n' "$prompt" | awk 'BEGIN{p=0} /^---$/{p=1; buf=""; next} p{buf=buf $0 "\n"} END{printf "%s", buf}')
case "$ask" in
  *"Draft answers"*)
    ids=$(printf '%s\n' "$ask" | sed -n 's/^\[\([a-z_0-9.]*\)\].*/\1/p')
    body=""
    for id in $ids; do body="$body\\\"$id\\\": \\\"Draft for $id\\\","; done
    body="${body%,}"
    printf '{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"{\"answers\": {%s}}"}\n' "$body"
    ;;
  *"Review"*)
    printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"{\"summary\":\"Loop and prices disagree.\",\"items\":[{\"question\":\"core.loop\",\"level\":\"incoherent\",\"comment\":\"Too slow for the prices\",\"suggestion\":\"Faster loop\"}],\"follow_ups\":[{\"question\":\"Can scrap be stolen?\",\"why\":\"PvP risk\",\"section\":\"economy\"}],\"glossary\":{\"Scrap\":\"the soft currency\"}}"}'
    ;;
  *"one-page summary"*)
    printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"## 0. Summary\n\nA boat game."}'
    ;;
  *"Write these chapters"*)
    first=$(printf '%s\n' "$ask" | grep -o '`## [0-9]*\. [^`]*`' | head -1 | tr -d '`')
    printf '{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"Here you go:\\n\\n%s\\n\\nDetails."}\n' "$first"
    ;;
  *)
    printf '%s\n' '{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s","result":"unexpected prompt"}'
    ;;
esac
"###;

struct Env {
    home: tempfile::TempDir,
    root: tempfile::TempDir,
    fake: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            root: tempfile::tempdir().unwrap(),
            fake: tempfile::tempdir().unwrap(),
        };
        let bin = e.fake.path().join("claude");
        std::fs::write(&bin, FAKE_CLAUDE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
        e.json(&["game", "add", "Boat Race"]);
        e
    }

    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
            .env("ROVIBE_HOME", self.home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_CLAUDE", self.fake.path().join("claude"))
            .env("FAKE_DIR", self.fake.path())
            .env("LANG", "en_US.UTF-8")
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into(),
            String::from_utf8_lossy(&out.stderr).into(),
        )
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let mut a = args.to_vec();
        a.push("--json");
        let (ok, out, err) = self.run(&a);
        assert!(ok, "{args:?} failed: {out}{err}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}: {out}"))
    }
}

#[test]
fn interview_to_document() {
    let e = Env::new();
    let qs = e.json(&["gdd", "questions"]);
    let sections: Vec<String> = qs
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(sections[0], "idea");

    let st = e.json(&["gdd", "status", "boat-race"]);
    let total = st["total"].as_u64().unwrap();
    assert_eq!(st["done"], 0);
    assert!(st["document"].is_null());

    // Unknown questions and sections are refused.
    assert!(!e.run(&["gdd", "answer", "boat-race", "nope", "x"]).0);
    assert!(!e.run(&["gdd", "draft", "boat-race", "nope"]).0);

    e.json(&[
        "gdd",
        "answer",
        "boat-race",
        "idea.dump",
        "Pirates scrap boats",
    ]);
    // The AI drafts the rest; drafts wait for confirmation.
    for s in sections.iter().skip(1) {
        let d = e.json(&["gdd", "draft", "boat-race", s]);
        assert!(
            !d.as_object().unwrap().is_empty(),
            "nothing drafted for {s}"
        );
    }
    let st = e.json(&["gdd", "status", "boat-race"]);
    assert_eq!(st["done"], 1);
    let (ok, _, err) = e.run(&["gdd", "write", "boat-race"]);
    assert!(!ok && err.contains("confirmed answer"), "{err}");

    // A review adds a follow-up question and the glossary.
    let r = e.json(&["gdd", "review", "boat-race", "all"]);
    assert_eq!(r["followups_added"][0], "economy.ai1");
    assert_eq!(r["review"]["items"][0]["level"], "incoherent");
    let st = e.json(&["gdd", "status", "boat-race"]);
    assert_eq!(st["total"].as_u64().unwrap(), total + 1);

    // Confirm everything (the user's own words).
    for id in st["missing"].as_array().unwrap() {
        let id = id.as_str().unwrap();
        e.json(&["gdd", "answer", "boat-race", id, &format!("Mine: {id}")]);
    }
    let st = e.json(&["gdd", "status", "boat-race"]);
    assert_eq!(st["done"], st["total"]);

    let w = e.json(&["gdd", "write", "boat-race"]);
    let path = std::path::PathBuf::from(w["path"].as_str().unwrap());
    assert!(path.ends_with("Boat Race/docs/GDD.md"), "{path:?}");
    assert!(w["previous"].is_null());
    let doc = std::fs::read_to_string(&path).unwrap();
    assert!(doc.starts_with("# Boat Race — Game design document"));
    assert!(doc.contains("## 0. Summary"));
    assert!(doc.contains("## 1. Vision"));
    assert!(doc.contains("## 5. Mechanics and systems"));
    assert!(!doc.contains("Here you go"));
    assert!(doc.contains("**Scrap**: the soft currency"));

    // The document is one of the game's context documents; the interview is not.
    let docs = e.json(&["game", "docs", "boat-race"]);
    let names: Vec<&str> = docs["docs"]
        .as_array()
        .or(docs.as_array())
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["GDD.md"]);

    // Writing again keeps the previous version.
    let w = e.json(&["gdd", "write", "boat-race"]);
    assert!(
        w["previous"]
            .as_str()
            .unwrap()
            .contains(".rovibe-gdd/history/GDD-")
    );

    // Each call ran Claude Code in print mode, with no tools or MCP servers.
    let log = std::fs::read_to_string(e.fake.path().join("calls.log")).unwrap();
    for line in log.lines() {
        assert!(
            line.starts_with("-p --output-format json --strict-mcp-config"),
            "{line}"
        );
    }
}

#[test]
fn a_document_already_there_is_not_replaced() {
    let e = Env::new();
    let docs = e.root.path().join("Boat Race/docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("GDD.md"), "mine").unwrap();
    for s in e.json(&["gdd", "status", "boat-race"])["missing"]
        .as_array()
        .unwrap()
    {
        let id = s.as_str().unwrap();
        e.json(&["gdd", "answer", "boat-race", id, "yes"]);
    }
    let w = e.json(&["gdd", "write", "boat-race"]);
    assert!(w["path"].as_str().unwrap().ends_with("GDD (2).md"));
    assert_eq!(
        std::fs::read_to_string(docs.join("GDD.md")).unwrap(),
        "mine"
    );
}
