//! `rovibe cloud info` and `rovibe cloud api`: the page in one answer, any operation of Roblox's own list, and
//! what is refused, against a fake Roblox.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const SPEC: &str = r#"{"openapi":"3.0.0","paths":{
  "/cloud/v2/universes/{universeId}/places/{placeId}":{"patch":{
    "operationId":"Cloud_UpdatePlace","summary":"Update Place","tags":["Places"],
    "security":[{"roblox-api-key":["universe.place:write"]}],
    "x-roblox-scopes":[{"name":"universe.place:write"}],
    "parameters":[
      {"name":"universeId","in":"path","required":true,"schema":{"type":"string"}},
      {"name":"placeId","in":"path","required":true,"schema":{"type":"string"}},
      {"name":"updateMask","in":"query","schema":{"type":"string"}}],
    "requestBody":{"content":{"application/json":{"schema":{"type":"object","properties":{
      "description":{"type":"string"}}}}}}}},
  "/universes/v1/{universeId}/places/{placeId}/versions":{"post":{
    "operationId":"Places_CreatePlaceVersionApiKey","summary":"Publish a Place","tags":["Places"],
    "security":[{"roblox-api-key":["universe-places:write"]}],
    "x-roblox-scopes":[{"name":"universe-places:write"}],
    "parameters":[
      {"name":"universeId","in":"path","required":true,"schema":{"type":"string"}},
      {"name":"placeId","in":"path","required":true,"schema":{"type":"string"}}]}}
}}"#;

type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn fake() -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen: Seen = Default::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let log = log.clone();
            // The page's parts are read at the same time.
            std::thread::spawn(move || {
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap();
                        }
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let first = first.trim_end().trim_end_matches(" HTTP/1.1").to_string();
                let (code, answer) = match first.as_str() {
                    "GET /spec.json" => (200, SPEC),
                    "GET /cloud/v2/universes/555" => (
                        200,
                        r#"{"displayName":"Boats","description":"Sail.","desktopEnabled":true,
                            "discordSocialLink":{"title":"d","uri":"https://x"}}"#,
                    ),
                    "GET /game-passes/v1/universes/555/game-passes/creator" => (
                        200,
                        r#"{"gamePasses":[{"gamePassId":9,"name":"VIP","isForSale":false,
                            "priceInformation":{"defaultPriceInRobux":100}}]}"#,
                    ),
                    f if f.starts_with("PATCH /cloud/v2/universes/555/places/777") => {
                        (200, r#"{"description":"New"}"#)
                    }
                    _ => (404, r#"{"message":"not found"}"#),
                };
                log.lock()
                    .unwrap()
                    .push((first, String::from_utf8_lossy(&body).to_string()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            });
        }
    });
    (base, seen)
}

#[test]
fn the_page_and_any_operation() {
    let (base, seen) = fake();
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("Boat Race")).unwrap();
    let run = |args: &[&str], agent: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &base)
            .env("ROVIBE_OPENAPI_URL", format!("{base}/spec.json"))
            .env("ROVIBE_KEY_AGENT_CLOUD", "cloud-key-0123456789")
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID");
        for v in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            c.env_remove(v);
        }
        if let Some(a) = agent {
            c.env("ROVIBE_AGENT_LABEL", a);
        }
        let o = c.args(args).output().unwrap();
        (
            o.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    };
    let r = root.path().to_str().unwrap();
    assert!(run(&["env", "add", "main", r], None).0);
    assert!(run(&["game", "import", r], None).0);
    let (ok, out) = run(
        &[
            "game",
            "edit",
            "boat-race",
            "--place",
            "777",
            "--universe",
            "555",
        ],
        None,
    );
    assert!(ok, "{out}");

    let (ok, out) = run(&["cloud", "info", "--game", "boat-race", "--json"], None);
    assert!(ok, "{out}");
    let page: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(page["game"]["displayName"], "Boats");
    assert_eq!(page["game"]["links"]["discord"], "https://x");
    assert_eq!(page["passes"][0]["price"], 100);
    // One part the key may not read does not hide the others.
    assert!(page["not_read"]["events"].is_string());
    assert!(page["to_improve"].to_string().contains("1 of the passes"));

    let (ok, out) = run(&["cloud", "api", "find", "update", "place"], None);
    assert!(ok && out.contains("Cloud_UpdatePlace"), "{out}");

    let call = |op: &str, yes: bool, agent: Option<&str>| {
        let mut a = vec!["cloud", "api", "call", op, "--game", "boat-race"];
        if op == "Cloud_UpdatePlace" {
            a.extend([
                "--param",
                "updateMask=description",
                "--body",
                r#"{"description":"New"}"#,
            ]);
        }
        if yes {
            a.push("--yes");
        }
        run(&a, agent)
    };
    let writes = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(f, _)| !f.starts_with("GET "))
            .cloned()
            .collect::<Vec<_>>()
    };
    // Not without --yes, not by an agent outside its tool, never a publication.
    let (ok, out) = call("Cloud_UpdatePlace", false, None);
    assert!(!ok && out.contains("--yes"), "{out}");
    let (ok, out) = call("Cloud_UpdatePlace", true, Some("nova"));
    assert!(!ok && out.contains("cloud_api_change"), "{out}");
    let (ok, out) = call("Places_CreatePlaceVersionApiKey", true, None);
    assert!(!ok, "{out}");
    assert!(writes().is_empty(), "{:?}", writes());

    let (ok, out) = call("Cloud_UpdatePlace", true, None);
    assert!(ok, "{out}");
    assert_eq!(
        writes(),
        [(
            "PATCH /cloud/v2/universes/555/places/777?updateMask=description".to_string(),
            r#"{"description":"New"}"#.to_string()
        )]
    );
    let (_, journal) = run(&["journal", "--json"], None);
    assert!(journal.contains("cloud.api"), "{journal}");
}
