//! The Discord bot (docs/DISCORD.md): talk to RoVibe's orchestrator from anywhere.
//!
//! The bot only makes outgoing connections, like Discord's own app: a WebSocket to Discord's gateway
//! (messages come in there) and HTTPS calls to its API (answers go out there). Nothing listens on the
//! computer, no port is opened on the router.
//!
//! It listens to one person: the owner (`[discord] owner_id`). Every other message is dropped before
//! anything reads it, in direct messages and in servers alike. In a server it only reads messages that
//! mention it, so it needs no privileged intent.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde_json::{Value, json};

pub const API: &str = "https://discord.com/api/v10";
const GATEWAY: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

/// Discord's API, or a stand-in (`ROVIBE_DISCORD_API`, tests).
fn api_base() -> String {
    std::env::var("ROVIBE_DISCORD_API")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| API.into())
}

/// Discord's gateway, or a stand-in (`ROVIBE_DISCORD_GATEWAY`, tests; `ws://` allowed there only).
fn gateway_url() -> String {
    std::env::var("ROVIBE_DISCORD_GATEWAY")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| GATEWAY.into())
}
/// GUILD_MESSAGES | DIRECT_MESSAGES. Not MESSAGE_CONTENT (privileged): direct messages and messages
/// that mention the bot carry their text without it.
pub const INTENTS: u64 = (1 << 9) | (1 << 12);
/// Longest message Discord accepts.
pub const MAX_LEN: usize = 2000;

/// A message from the owner, ready for the orchestrator.
#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    pub channel_id: String,
    pub message_id: String,
    pub text: String,
    /// Direct message (else a server channel, where the bot was mentioned).
    pub direct: bool,
}

/// What the gateway thread reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Connected; the bot's own user id and name.
    Ready {
        bot_id: String,
        bot_name: String,
    },
    Message(Incoming),
    /// Connection back after a drop (the session was resumed).
    Resumed,
    /// Connection lost (it reconnects by itself).
    Disconnected(String),
    /// The token or the setup is wrong: the bot cannot go on.
    Fatal(String),
}

/// Keeps a message only when the owner wrote it, to the bot: a direct message, or a server message
/// that mentions the bot. The mention is taken out of the text.
pub fn accept(msg: &Value, owner_id: &str, bot_id: &str) -> Option<Incoming> {
    let owner_id = owner_id.trim();
    if owner_id.is_empty() {
        return None;
    }
    let author = &msg["author"];
    if author["id"].as_str() != Some(owner_id) || author["bot"].as_bool() == Some(true) {
        return None;
    }
    // Only plain messages and replies (no joins, pins, thread starters…).
    if !matches!(msg["type"].as_u64(), Some(0) | Some(19) | None) {
        return None;
    }
    let direct = msg["guild_id"].is_null();
    let mut text = msg["content"].as_str().unwrap_or_default().to_string();
    if !direct {
        let mentioned = msg["mentions"]
            .as_array()
            .is_some_and(|m| m.iter().any(|u| u["id"].as_str() == Some(bot_id)));
        if !mentioned || bot_id.is_empty() {
            return None;
        }
        for tag in [format!("<@{bot_id}>"), format!("<@!{bot_id}>")] {
            text = text.replace(&tag, "");
        }
    }
    let mut text = text.trim().to_string();
    if let Some(att) = msg["attachments"].as_array() {
        for a in att {
            if let (Some(name), Some(url)) = (a["filename"].as_str(), a["url"].as_str()) {
                text.push_str(&format!("\n(attached file: {name} {url})"));
            }
        }
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some(Incoming {
        channel_id: msg["channel_id"].as_str()?.to_string(),
        message_id: msg["id"].as_str().unwrap_or_default().to_string(),
        text,
        direct,
    })
}

/// Cuts a long answer into messages Discord accepts: at a line break when there is one, never inside
/// a character, and keeps ``` code blocks balanced across the cut.
pub fn split(text: &str, max: usize) -> Vec<String> {
    let text = text.trim();
    if text.is_empty() {
        return vec![];
    }
    let mut out = vec![];
    let mut rest = text.to_string();
    let mut reopen = String::new();
    while !rest.is_empty() {
        let candidate = format!("{reopen}{rest}");
        if candidate.chars().count() <= max {
            out.push(candidate);
            break;
        }
        // Room for a closing fence.
        let budget = max.saturating_sub(4 + reopen.chars().count()).max(1);
        let head: String = rest.chars().take(budget).collect();
        let cut = match head.rfind('\n') {
            Some(i) if i > budget / 2 => i,
            _ => match head.rfind(' ') {
                Some(i) if i > budget / 2 => i,
                _ => head.len(),
            },
        };
        let mut piece = format!("{reopen}{}", &rest[..cut]);
        rest = rest[cut..].trim_start_matches(['\n', ' ']).to_string();
        // An odd number of fences: the piece ends inside a code block.
        let fences = piece.matches("```").count();
        if fences % 2 == 1 {
            piece.push_str("\n```");
            let lang = piece
                .rsplit("```")
                .nth(1)
                .and_then(|b| b.lines().next())
                .filter(|l| !l.contains(' ') && l.len() < 12)
                .unwrap_or("");
            reopen = format!("```{lang}\n");
        } else {
            reopen.clear();
        }
        out.push(piece);
    }
    out
}

/// Calls the Discord API with the bot token. `None` body: GET.
pub fn api(token: &str, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("{}{path}", api_base());
    let auth = format!("Bot {token}");
    let ua = "DiscordBot (https://github.com/Humira40mg/RoVibe, 0.1)";
    for attempt in 0..3 {
        let resp = match (method, body) {
            ("GET", _) => agent
                .get(&url)
                .header("Authorization", &auth)
                .header("User-Agent", ua)
                .call(),
            ("DELETE", _) => agent
                .delete(&url)
                .header("Authorization", &auth)
                .header("User-Agent", ua)
                .call(),
            ("PUT", b) => agent
                .put(&url)
                .header("Authorization", &auth)
                .header("User-Agent", ua)
                .send_json(b.cloned().unwrap_or(json!({}))),
            (_, b) => agent
                .post(&url)
                .header("Authorization", &auth)
                .header("User-Agent", ua)
                .send_json(b.cloned().unwrap_or(json!({}))),
        };
        // Network trouble: try again shortly (an answer must not be lost to a blip).
        let mut resp = match resp {
            Ok(r) => r,
            Err(e) if attempt < 2 => {
                eprintln!("rovibe discord: {method} {path}: {e}; trying again");
                std::thread::sleep(Duration::from_secs(3));
                continue;
            }
            Err(e) => return Err(e).with_context(|| format!("Discord {method} {path}")),
        };
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status == 429 && attempt < 2 {
            let wait = v["retry_after"].as_f64().unwrap_or(1.0).clamp(0.1, 30.0);
            std::thread::sleep(Duration::from_secs_f64(wait));
            continue;
        }
        if !(200..300).contains(&status) {
            let msg = v["message"].as_str().unwrap_or(text.trim());
            bail!("Discord {method} {path}: HTTP {status} {msg}");
        }
        return Ok(v);
    }
    bail!("Discord {method} {path}: no answer after 3 tries")
}

/// The bot behind a token: (id, name). Checks the token.
pub fn whoami(token: &str) -> anyhow::Result<(String, String)> {
    let v = api(token, "GET", "/users/@me", None)?;
    Ok((
        v["id"].as_str().unwrap_or_default().to_string(),
        v["username"].as_str().unwrap_or_default().to_string(),
    ))
}

/// The direct-message channel with a user (Discord only opens it when the bot shares a server with
/// them, or they added the app to their account).
pub fn dm_channel(token: &str, user_id: &str) -> anyhow::Result<String> {
    let v = api(
        token,
        "POST",
        "/users/@me/channels",
        Some(&json!({ "recipient_id": user_id })),
    )?;
    v["id"]
        .as_str()
        .map(String::from)
        .context("Discord opened no direct-message channel")
}

/// Sends `text` (cut into several messages when long). No pings: mentions are not resolved.
pub fn send(
    token: &str,
    channel_id: &str,
    text: &str,
    reply_to: Option<&str>,
) -> anyhow::Result<()> {
    for (i, part) in split(text, MAX_LEN).into_iter().enumerate() {
        let mut body = json!({ "content": part, "allowed_mentions": { "parse": [] } });
        if let (0, Some(id)) = (i, reply_to.filter(|s| !s.is_empty())) {
            body["message_reference"] = json!({ "message_id": id, "fail_if_not_exists": false });
        }
        api(
            token,
            "POST",
            &format!("/channels/{channel_id}/messages"),
            Some(&body),
        )?;
    }
    Ok(())
}

/// "Bot is typing…" for about ten seconds.
pub fn typing(token: &str, channel_id: &str) {
    let _ = api(
        token,
        "POST",
        &format!("/channels/{channel_id}/typing"),
        None,
    );
}

/// Adds a reaction (an emoji) to a message.
pub fn react(token: &str, channel_id: &str, message_id: &str, emoji: &str) {
    let e: String = emoji
        .bytes()
        .map(|b| format!("%{b:02X}"))
        .collect::<Vec<_>>()
        .join("");
    let _ = api(
        token,
        "PUT",
        &format!("/channels/{channel_id}/messages/{message_id}/reactions/{e}/@me"),
        Some(&json!({})),
    );
}

// ---------------------------------------------------------------------------------------------
// Gateway

/// The gateway connection: TLS, or plain TCP to a local stand-in (tests).
enum Stream {
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
    Plain(TcpStream),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Tls(s) => s.get_ref(),
            Stream::Plain(s) => s,
        }
    }
}

impl std::io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Tls(s) => s.read(buf),
            Stream::Plain(s) => s.read(buf),
        }
    }
}

impl std::io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Tls(s) => s.write(buf),
            Stream::Plain(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Tls(s) => s.flush(),
            Stream::Plain(s) => s.flush(),
        }
    }
}

type Socket = tungstenite::WebSocket<Stream>;

fn connect_ws(url: &str) -> anyhow::Result<Socket> {
    let (tls, rest) = match (url.strip_prefix("wss://"), url.strip_prefix("ws://")) {
        (Some(r), _) => (true, r),
        // Plain WebSocket: only to a stand-in on this computer.
        (None, Some(r)) if r.starts_with("127.0.0.1") || r.starts_with("localhost") => (false, r),
        _ => bail!("gateway URL « {url} » is not wss://"),
    };
    let authority = rest
        .split(['/', '?'])
        .next()
        .unwrap_or_default()
        .to_string();
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().context("gateway port")?),
        None => (authority.clone(), if tls { 443 } else { 80 }),
    };
    let tcp = TcpStream::connect((host.as_str(), port))
        .with_context(|| format!("connecting to {host}"))?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(30)))?;
    if !tls {
        let (ws, _) =
            tungstenite::client(url, Stream::Plain(tcp)).map_err(|e| anyhow::anyhow!("{e}"))?;
        ws.get_ref()
            .tcp()
            .set_read_timeout(Some(Duration::from_millis(500)))?;
        return Ok(ws);
    }
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host.clone())?;
    let conn = rustls::ClientConnection::new(Arc::new(cfg), name)?;
    let stream = Stream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)));
    let (ws, _) = tungstenite::client(url, stream).map_err(|e| anyhow::anyhow!("{e}"))?;
    // Short reads from now on, so heartbeats go out on time while nothing comes in.
    ws.get_ref()
        .tcp()
        .set_read_timeout(Some(Duration::from_millis(500)))?;
    Ok(ws)
}

fn would_block(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

/// Close codes after which reconnecting cannot help.
fn fatal_close(code: u16) -> Option<&'static str> {
    Some(match code {
        4004 => {
            "Discord refused the bot token: paste it again (Developer Portal › Bot › Reset Token)"
        }
        4010..=4013 => "Discord refused the connection settings (RoVibe needs an update)",
        4014 => "Discord refused an intent: check the bot's settings in the Developer Portal",
        _ => return None,
    })
}

struct Session {
    id: String,
    resume_url: String,
    seq: Option<u64>,
}

/// Runs the gateway until `stop` says so, sending what happens to `tx`. Reconnects (and resumes) by
/// itself after network trouble, with a growing pause.
pub fn run_gateway(
    token: &str,
    owner_id: &str,
    tx: std::sync::mpsc::Sender<Event>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    let mut session: Option<Session> = None;
    let mut bot_id = String::new();
    let mut pause = 1u64;
    while !stop.load(Ordering::Relaxed) {
        match gateway_once(token, owner_id, &tx, &stop, &mut session, &mut bot_id) {
            Ok(GatewayEnd::Stop) => return,
            Ok(GatewayEnd::Reconnect) => pause = 1,
            Ok(GatewayEnd::Fatal(why)) => {
                let _ = tx.send(Event::Fatal(why));
                return;
            }
            Err(e) => {
                let _ = tx.send(Event::Disconnected(format!("{e:#}")));
                pause = (pause * 2).min(60);
            }
        }
        let until = Instant::now() + Duration::from_secs(pause);
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

enum GatewayEnd {
    Stop,
    Reconnect,
    Fatal(String),
}

fn gateway_once(
    token: &str,
    owner_id: &str,
    tx: &std::sync::mpsc::Sender<Event>,
    stop: &std::sync::atomic::AtomicBool,
    session: &mut Option<Session>,
    bot_id: &mut String,
) -> anyhow::Result<GatewayEnd> {
    use std::sync::atomic::Ordering;
    use tungstenite::Message;
    let url = match session {
        Some(s) if !s.resume_url.is_empty() => format!("{}/?v=10&encoding=json", s.resume_url),
        _ => gateway_url(),
    };
    let mut ws = connect_ws(&url)?;
    let mut interval = Duration::from_secs(41);
    let mut next_beat = Instant::now() + Duration::from_secs(3600);
    let mut acked = true;
    let send = |ws: &mut Socket, v: Value| -> anyhow::Result<()> {
        ws.send(Message::text(v.to_string()))
            .map_err(|e| anyhow::anyhow!("gateway send: {e}"))
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = ws.close(None);
            let _ = ws.flush();
            return Ok(GatewayEnd::Stop);
        }
        if Instant::now() >= next_beat {
            if !acked {
                // No answer to the last heartbeat: the connection is dead.
                return Ok(GatewayEnd::Reconnect);
            }
            send(
                &mut ws,
                json!({ "op": 1, "d": session.as_ref().and_then(|s| s.seq) }),
            )?;
            acked = false;
            next_beat = Instant::now() + interval;
        }
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if would_block(&e) => {
                let _ = ws.flush();
                continue;
            }
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return Ok(GatewayEnd::Reconnect);
            }
            Err(e) => bail!("gateway: {e}"),
        };
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Close(frame) => {
                let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1000);
                if let Some(why) = fatal_close(code) {
                    return Ok(GatewayEnd::Fatal(why.into()));
                }
                // These codes need a new session.
                if matches!(code, 4007 | 4009) {
                    *session = None;
                }
                return Ok(GatewayEnd::Reconnect);
            }
            _ => continue,
        };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let (Some(s), Some(n)) = (session.as_mut(), v["s"].as_u64()) {
            s.seq = Some(n);
        }
        match v["op"].as_u64() {
            // Hello: start beating, then identify or resume.
            Some(10) => {
                interval =
                    Duration::from_millis(v["d"]["heartbeat_interval"].as_u64().unwrap_or(41250));
                next_beat = Instant::now() + interval.mul_f64(0.3);
                acked = true;
                match session {
                    Some(s) if s.seq.is_some() => send(
                        &mut ws,
                        json!({ "op": 6, "d": { "token": token, "session_id": s.id, "seq": s.seq } }),
                    )?,
                    _ => send(
                        &mut ws,
                        json!({ "op": 2, "d": {
                            "token": token,
                            "intents": INTENTS,
                            "properties": { "os": "linux", "browser": "rovibe", "device": "rovibe" },
                        }}),
                    )?,
                }
            }
            Some(11) => acked = true,
            // Asked for a heartbeat now.
            Some(1) => {
                send(
                    &mut ws,
                    json!({ "op": 1, "d": session.as_ref().and_then(|s| s.seq) }),
                )?;
            }
            // Reconnect (resume).
            Some(7) => return Ok(GatewayEnd::Reconnect),
            // Invalid session: resumable or not.
            Some(9) => {
                if v["d"].as_bool() != Some(true) {
                    *session = None;
                }
                std::thread::sleep(Duration::from_secs(2));
                return Ok(GatewayEnd::Reconnect);
            }
            Some(0) => {
                let d = &v["d"];
                match v["t"].as_str() {
                    Some("READY") => {
                        *bot_id = d["user"]["id"].as_str().unwrap_or_default().to_string();
                        *session = Some(Session {
                            id: d["session_id"].as_str().unwrap_or_default().to_string(),
                            resume_url: d["resume_gateway_url"]
                                .as_str()
                                .unwrap_or_default()
                                .trim_end_matches('/')
                                .to_string(),
                            seq: v["s"].as_u64(),
                        });
                        let _ = tx.send(Event::Ready {
                            bot_id: bot_id.clone(),
                            bot_name: d["user"]["username"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                        });
                    }
                    Some("RESUMED") => {
                        let _ = tx.send(Event::Resumed);
                    }
                    Some("MESSAGE_CREATE") => {
                        if let Some(m) = accept(d, owner_id, bot_id) {
                            let _ = tx.send(Event::Message(m));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "111111111111111111";
    const BOT: &str = "222222222222222222";

    fn msg(author: &str, guild: Option<&str>, content: &str, mentions: &[&str]) -> Value {
        json!({
            "id": "9", "channel_id": "5", "type": 0,
            "author": { "id": author },
            "guild_id": guild,
            "content": content,
            "mentions": mentions.iter().map(|m| json!({ "id": m })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn only_the_owner_gets_through() {
        let dm = msg(OWNER, None, "hello", &[]);
        assert_eq!(accept(&dm, OWNER, BOT).unwrap().text, "hello");
        assert!(accept(&msg("333333333333333333", None, "hello", &[]), OWNER, BOT).is_none());
        // No owner configured: nobody.
        assert!(accept(&dm, "", BOT).is_none());
        // A bot pretending (same id) is still dropped.
        let mut b = dm.clone();
        b["author"]["bot"] = json!(true);
        assert!(accept(&b, OWNER, BOT).is_none());
    }

    #[test]
    fn in_a_server_only_mentions() {
        let plain = msg(OWNER, Some("7"), "hello", &[]);
        assert!(accept(&plain, OWNER, BOT).is_none());
        let m = msg(
            OWNER,
            Some("7"),
            &format!("<@{BOT}> start an agent"),
            &[BOT],
        );
        let got = accept(&m, OWNER, BOT).unwrap();
        assert_eq!(got.text, "start an agent");
        assert!(!got.direct);
        let other = msg(
            "333333333333333333",
            Some("7"),
            &format!("<@{BOT}> hi"),
            &[BOT],
        );
        assert!(accept(&other, OWNER, BOT).is_none());
    }

    #[test]
    fn empty_and_system_messages_are_dropped() {
        assert!(accept(&msg(OWNER, None, "   ", &[]), OWNER, BOT).is_none());
        let mut pin = msg(OWNER, None, "x", &[]);
        pin["type"] = json!(6);
        assert!(accept(&pin, OWNER, BOT).is_none());
        let mut file = msg(OWNER, None, "", &[]);
        file["attachments"] = json!([{ "filename": "a.png", "url": "https://cdn/x.png" }]);
        assert!(accept(&file, OWNER, BOT).unwrap().text.contains("a.png"));
    }

    #[test]
    fn split_keeps_messages_short_and_fences_balanced() {
        assert!(split("  ", 2000).is_empty());
        assert_eq!(split("short", 2000), vec!["short"]);
        let long = (0..400)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let parts = split(&long, 2000);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 2000));
        assert_eq!(parts.join("\n").matches("line ").count(), 400);
        let code = format!("```lua\n{}\n```", "print(1)\n".repeat(400));
        for p in split(&code, 2000) {
            assert!(p.chars().count() <= 2000);
            assert_eq!(p.matches("```").count() % 2, 0, "{p}");
        }
        // No line break at all, multibyte text.
        let wide = "é".repeat(5000);
        let parts = split(&wide, 2000);
        assert!(parts.iter().all(|p| p.chars().count() <= 2000));
        assert_eq!(parts.concat().chars().count(), 5000);
    }
}
