//! Who a game's assets are uploaded for: the owner of its place on Roblox, often a group.
//!
//! Roblox gives an upload to the account that sends it unless the request names a group. In a group's game,
//! animations and sounds of that account may then not play, and the group's other members cannot use what was
//! uploaded. So RoVibe tells every agent whose game it is (briefing, `ROBLOX_GROUP_ID` / `ROBLOX_USER_ID` of
//! the session), and refuses an upload made in another name before it leaves ([`upload_denial`]).

use std::time::Duration;

use anyhow::Context;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::cloud::Owner;
use crate::games::Game;

/// How long the owner read from Roblox is trusted: a game can be given to a group later.
const MAX_AGE_S: i64 = 86_400;
/// Each of the (at most two) questions to Roblox. A hook has 5 seconds in all: past them, Claude Code lets
/// the call through.
const TIMEOUT: Duration = Duration::from_millis(1800);

impl Owner {
    pub fn id(self) -> i64 {
        match self {
            Owner::User(id) | Owner::Group(id) => id,
        }
    }

    /// `creationContext.creator` of an upload in this name.
    pub fn creator(self) -> Value {
        match self {
            Owner::User(id) => json!({ "userId": id.to_string() }),
            Owner::Group(id) => json!({ "groupId": id.to_string() }),
        }
    }

    /// `the group 42`, `the user 7`.
    pub fn label(self) -> String {
        match self {
            Owner::User(id) => format!("the user {id}"),
            Owner::Group(id) => format!("the group {id}"),
        }
    }

    fn luau_kind(self) -> &'static str {
        match self {
            Owner::User(_) => "User",
            Owner::Group(_) => "Group",
        }
    }
}

/// The owner of the game's place, asked to Roblox when RoVibe does not know it or read it more than a day
/// ago. When Roblox does not answer, the one it knew. `None`: the game is not linked to Roblox.
pub fn of(conn: &Connection, g: &Game, at: i64) -> anyhow::Result<Option<Owner>> {
    if g.place_id.is_none() && g.universe_id.is_none() {
        return Ok(None);
    }
    let read_at: Option<i64> =
        conn.query_row("SELECT owner_at FROM game WHERE id = ?1", [g.id], |r| {
            r.get(0)
        })?;
    if g.owner.is_some() && read_at.is_some_and(|t| at - t < MAX_AGE_S) {
        return Ok(g.owner);
    }
    let asked = || -> anyhow::Result<Owner> {
        let universe = match (g.universe_id, g.place_id) {
            (Some(u), _) => u,
            (None, Some(p)) => crate::places::universe_of_within(p, TIMEOUT)?
                .with_context(|| format!("Roblox does not know place {p}"))?,
            (None, None) => unreachable!("checked above"),
        };
        crate::cloud::owner_in(&crate::places::universe_info_within(universe, TIMEOUT)?)
    };
    match asked() {
        Ok(o) => {
            conn.execute(
                "UPDATE game SET owner_type = ?2, owner_id = ?3, owner_at = ?4 WHERE id = ?1",
                params![g.id, o.luau_kind().to_ascii_lowercase(), o.id(), at],
            )?;
            Ok(Some(o))
        }
        Err(_) if g.owner.is_some() => Ok(g.owner),
        Err(e) => Err(e),
    }
}

/// The game with its owner up to date, for a session about to start. Never fails: offline, the owner stays
/// what it was, and the hook asks again before an upload.
pub fn refreshed(conn: &Connection, g: &Game, at: i64) -> Game {
    let mut g = g.clone();
    if let Ok(o) = of(conn, &g, at) {
        g.owner = o;
    }
    g
}

/// The variables upload scripts read (the bundled `upload.mjs` and the usual ones). The other kind of owner
/// is emptied, so one left in the user's shell cannot be taken instead.
pub fn env(o: Owner) -> [(&'static str, String); 2] {
    let id = o.id().to_string();
    match o {
        Owner::Group(_) => [("ROBLOX_GROUP_ID", id), ("ROBLOX_USER_ID", String::new())],
        Owner::User(_) => [("ROBLOX_USER_ID", id), ("ROBLOX_GROUP_ID", String::new())],
    }
}

/// What the brief of an agent says about uploads.
pub fn brief(o: Option<Owner>) -> String {
    match o {
        Some(o) => format!(
            "This game belongs on Roblox to {who}: upload every asset (image, model, mesh, sound, animation, \
             video) in its name, never in the name of the account you work from{why}. Open Cloud: \
             creationContext.creator = {creator}. Luau (AssetService): CreatorId = {id}, CreatorType = \
             Enum.AssetCreatorType.{kind}. Any other tool or script that uploads: give it this owner, and if \
             it cannot take one, do not use it.",
            who = o.label(),
            why = if o.group().is_some() {
                " (its animations and sounds may not play in the group's game)"
            } else {
                ""
            },
            creator = o.creator(),
            id = o.id(),
            kind = o.luau_kind(),
        ),
        None => "Upload every asset in the name of the owner of the game's place (its group when a group owns \
                 it), never in the name of the account you work from: game_show gives the owner."
            .into(),
    }
}

/// A way to upload that a Studio tool call uses.
enum Upload<'a> {
    /// Open Cloud's Create Asset: the creators the request names.
    OpenCloud(Vec<Named>),
    /// Luau that creates assets.
    Luau(&'a str),
    /// `upload_image`: it takes no owner.
    Image,
}

#[derive(Debug, PartialEq)]
struct Named {
    group: bool,
    id: String,
}

/// The creators named anywhere in a request, also inside JSON given as text.
fn creators(v: &Value, out: &mut Vec<Named>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "creator" {
                    for (field, group) in [("groupId", true), ("userId", false)] {
                        let id = match &x[field] {
                            Value::String(s) => s.trim().to_string(),
                            Value::Number(n) => n.to_string(),
                            _ => continue,
                        };
                        if !id.is_empty() {
                            out.push(Named { group, id });
                        }
                    }
                }
                creators(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| creators(x, out)),
        Value::String(s) if s.contains("creator") => {
            if let Ok(x) = serde_json::from_str::<Value>(s) {
                creators(&x, out);
            }
        }
        _ => {}
    }
}

/// Whether the request names `o`, and nobody else, as the creator.
fn names_only(found: &[Named], o: Owner) -> bool {
    let want = Named {
        group: o.group().is_some(),
        id: o.id().to_string(),
    };
    !found.is_empty() && found.iter().all(|n| *n == want)
}

/// `POST /assets/v1/assets`, with or without the host, a query or the chunked variant.
fn creates_asset(method: &str, endpoint: &str) -> bool {
    let path = endpoint
        .trim()
        .trim_start_matches("https://apis.roblox.com")
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_matches('/')
        .to_ascii_lowercase();
    method.trim().eq_ignore_ascii_case("POST")
        && (path == "assets/v1/assets" || path == "assets/v1/assets:multipartupload")
}

/// Luau that makes a new asset (a new version of an existing one keeps its owner).
fn luau_creates(code: &str) -> bool {
    code.contains("CreateAssetAsync")
        || (code.contains("CreatePlatformContentAsync") && !code.contains("UpdateTarget"))
}

/// Whether Luau that creates assets does it in the name of `o`: Roblox's default is the account signed in
/// to Studio, so the owner must be written.
fn luau_names(code: &str, o: Owner) -> bool {
    let id = o.id().to_string();
    let group = code.contains("AssetCreatorType.Group");
    code.contains("CreatorId")
        && code
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|w| w == id)
        && group == o.group().is_some()
}

/// Why Luau must not run: it would create assets in another name than `o`.
pub fn luau_denial(code: &str, o: Owner) -> Option<String> {
    (luau_creates(code) && !luau_names(code, o)).then(|| {
        format!(
            "Refused: this script creates an asset without giving it to the game's owner, {who} (without \
             CreatorId, Roblox gives it to the account signed in). Write both options, with the number itself: \
             {{ CreatorId = {id}, CreatorType = Enum.AssetCreatorType.{kind} }}, then retry.",
            who = o.label(),
            id = o.id(),
            kind = o.luau_kind(),
        )
    })
}

fn upload_of<'a>(tool: &str, input: &'a Value) -> Option<Upload<'a>> {
    match tool.rsplit("__").next().unwrap_or(tool) {
        "open_cloud_invoke" => creates_asset(
            input["method"].as_str().unwrap_or("GET"),
            input["endpoint"].as_str().unwrap_or_default(),
        )
        .then(|| {
            let mut found = vec![];
            creators(input, &mut found);
            Upload::OpenCloud(found)
        }),
        "execute_luau" | "run_code" => ["code", "command", "script"]
            .iter()
            .find_map(|k| input[*k].as_str())
            .filter(|c| luau_creates(c))
            .map(Upload::Luau),
        "upload_image" => Some(Upload::Image),
        _ => None,
    }
}

/// Why a Studio tool call (`PreToolUse`) must be refused: it would upload an asset in another name than the
/// owner of the agent's game. Calls that upload nothing cost nothing: Roblox is only asked for an upload.
pub fn upload_denial(
    conn: &Connection,
    input: &Value,
    agent_id: Option<i64>,
    at: i64,
) -> anyhow::Result<Option<String>> {
    if input["hook_event_name"] != "PreToolUse" {
        return Ok(None);
    }
    let tool = input["tool_name"].as_str().unwrap_or_default();
    if !crate::locks::is_studio_tool(tool) || tool.starts_with("mcp__rovibe__") {
        return Ok(None);
    }
    let Some(upload) = upload_of(tool, &input["tool_input"]) else {
        return Ok(None);
    };
    let Some(game) = crate::agents::hook_agent(conn, input, agent_id)?.and_then(|a| a.game_id)
    else {
        return Ok(None);
    };
    let g = crate::games::get(conn, &game.to_string())?;
    let o = match of(conn, &g, at) {
        Ok(Some(o)) => o,
        // Not on Roblox yet: nobody owns it.
        Ok(None) => return Ok(None),
        Err(e) => {
            return Ok(Some(format!(
                "Refused for now: RoVibe could not ask Roblox who owns « {} » ({e:#}), and an asset uploaded in \
                 the wrong name is hard to undo. Retry in a minute; if it goes on, tell the user.",
                g.name
            )));
        }
    };
    Ok(match upload {
        Upload::OpenCloud(found) if names_only(&found, o) => None,
        Upload::OpenCloud(_) => Some(format!(
            "Refused: this upload is not in the name of the game's owner. « {} » belongs to {}, and so must its \
             assets. Put \"creationContext\": {{ \"creator\": {} }} in the request, with no other creator, then \
             retry. If Roblox then refuses, tell the user which permission it asks for: never upload in \
             another name instead.",
            g.name,
            o.label(),
            o.creator()
        )),
        Upload::Luau(code) => luau_denial(code, o),
        Upload::Image if o.group().is_some() => Some(format!(
            "Refused: upload_image cannot say who owns the image, and « {} » belongs to {}. Upload the file \
             with open_cloud_invoke instead (studio_switch to the cloud place first): POST /assets/v1/assets, \
             assetType Image, \"creationContext\": {{ \"creator\": {} }}.",
            g.name,
            o.label(),
            o.creator()
        )),
        Upload::Image => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(owner: Option<Owner>) -> (Connection, i64) {
        let conn = crate::db::open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO game (slug, name, environment, folder_name, universe_id, place_id, created_at, \
             updated_at) VALUES ('boat-race', 'Boat Race', 'main', 'Boat Race', 555, 777, 1, 1)",
            [],
        )
        .unwrap();
        if let Some(o) = owner {
            conn.execute(
                "UPDATE game SET owner_type = ?1, owner_id = ?2, owner_at = 100",
                params![o.luau_kind().to_ascii_lowercase(), o.id()],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO agent (game_id, name, state) VALUES (1, 'a', 'working')",
            [],
        )
        .unwrap();
        (conn, 1)
    }

    fn call(conn: &Connection, tool: &str, input: Value) -> Option<String> {
        let v = json!({ "hook_event_name": "PreToolUse",
                        "tool_name": format!("mcp__roblox-studio__{tool}"), "tool_input": input });
        upload_denial(conn, &v, Some(1), 200).unwrap()
    }

    fn open_cloud(creator: Value) -> Value {
        json!({ "studio_id": "c", "method": "POST", "endpoint": "/assets/v1/assets",
                "body": json!({ "request": { "assetType": "Model", "displayName": "Crate",
                    "creationContext": { "creator": creator } } }).to_string(),
                "files": [{ "path": "/w/crate.glb" }] })
    }

    #[test]
    fn a_group_game_takes_uploads_in_its_name_only() {
        let (conn, _) = setup(Some(Owner::Group(42)));
        let ok = |i: Value| call(&conn, "open_cloud_invoke", i);
        assert_eq!(ok(open_cloud(json!({ "groupId": "42" }))), None);
        assert_eq!(
            ok(open_cloud(json!({ "groupId": 42, "userId": null }))),
            None
        );
        for wrong in [
            json!({ "userId": "7" }),
            // The group's number given as a user is a user.
            json!({ "userId": "42" }),
            json!({ "groupId": "43" }),
            json!({ "groupId": "42", "userId": "7" }),
            json!({}),
        ] {
            let r = ok(open_cloud(wrong.clone())).unwrap_or_else(|| panic!("{wrong} allowed"));
            assert!(r.contains(r#"{"groupId":"42"}"#), "{r}");
        }
        // The form's part given as text inside the body, the full address, the chunked upload.
        let mut i = open_cloud(json!({}));
        i["body"] = json!({ "request": json!({ "creationContext": { "creator": { "userId": "7" } } })
            .to_string() });
        assert!(ok(i.clone()).is_some());
        i["endpoint"] = json!("https://apis.roblox.com/assets/v1/assets/?x=1");
        assert!(ok(i.clone()).is_some());
        i["endpoint"] = json!("/assets/v1/assets:multipartUpload");
        assert!(ok(i.clone()).is_some());
        // Not a new asset.
        i["endpoint"] = json!("/assets/v1/assets/9");
        i["method"] = json!("PATCH");
        assert_eq!(ok(i), None);
        assert_eq!(
            ok(json!({ "method": "GET", "endpoint": "/assets/v1/operations/x" })),
            None
        );
        let r = call(&conn, "upload_image", json!({ "imagePaths": ["a.png"] })).unwrap();
        assert!(r.contains("open_cloud_invoke") && r.contains("42"), "{r}");
        assert_eq!(call(&conn, "screen_capture", json!({})), None);
    }

    #[test]
    fn luau_must_name_the_owner() {
        let (conn, _) = setup(Some(Owner::Group(42)));
        let run = |code: &str| call(&conn, "execute_luau", json!({ "code": code }));
        let made = |options: &str| {
            format!("AssetService:CreateAssetAsync(clip, Enum.AssetType.Animation, {options})")
        };
        assert_eq!(run("print('CreatorId')"), None);
        assert_eq!(
            run(&made(
                "{ CreatorId = 42, CreatorType = Enum.AssetCreatorType.Group }"
            )),
            None
        );
        for wrong in [
            "{ Name = 'Run' }",
            "{ CreatorId = 42 }",
            "{ CreatorId = 7, CreatorType = Enum.AssetCreatorType.User }",
            "{ CreatorId = 420, CreatorType = Enum.AssetCreatorType.Group }",
            // 0 in a local world file.
            "{ CreatorId = game.CreatorId, CreatorType = Enum.AssetCreatorType.Group }",
        ] {
            let r = run(&made(wrong)).unwrap_or_else(|| panic!("{wrong} allowed"));
            assert!(r.contains("CreatorId = 42") && r.contains(".Group"), "{r}");
        }
        assert!(run("AssetService:CreatePlatformContentAsync(m, t, { Name = 'x' })").is_some());
        // A new version keeps the asset's owner.
        assert_eq!(
            run("AssetService:CreatePlatformContentAsync(m, t, { UpdateTarget = c })"),
            None
        );
        assert_eq!(run("AssetService:CreateAssetVersionAsync(m, t, 9)"), None);
    }

    #[test]
    fn a_user_game_and_a_game_not_on_roblox() {
        let (conn, _) = setup(Some(Owner::User(7)));
        assert_eq!(call(&conn, "upload_image", json!({})), None);
        let up = |c: Value| call(&conn, "open_cloud_invoke", open_cloud(c));
        assert_eq!(up(json!({ "userId": "7" })), None);
        assert!(up(json!({ "groupId": "42" })).is_some());
        conn.execute(
            "UPDATE game SET universe_id = NULL, place_id = NULL, owner_type = NULL, owner_id = NULL",
            [],
        )
        .unwrap();
        assert_eq!(up(json!({ "groupId": "42" })), None);
    }

    #[test]
    fn the_session_knows_the_owner() {
        assert_eq!(
            env(Owner::Group(42)),
            [
                ("ROBLOX_GROUP_ID", "42".to_string()),
                ("ROBLOX_USER_ID", String::new())
            ]
        );
        let b = brief(Some(Owner::Group(42)));
        assert!(b.contains(r#"{"groupId":"42"}"#) && b.contains("AssetCreatorType.Group"));
        assert!(brief(None).contains("game_show"));
    }
}
