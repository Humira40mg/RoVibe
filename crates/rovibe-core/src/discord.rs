//! The Discord bot (docs/DISCORD.md): talk to RoVibe's orchestrator from anywhere.
//!
//! The bot only makes outgoing connections, like Discord's own app: a WebSocket to Discord's gateway
//! (messages come in there) and HTTPS calls to its API (answers go out there). Nothing listens on the
//! computer, no port is opened on the router.
//!
//! It listens to one person: the owner (`[discord] owner_id`). Every other message is dropped before
//! anything reads it, in direct messages and in servers alike. It answers every message of the owner:
//! in a server that needs the Message Content intent (Developer Portal › Bot); without it, only
//! direct messages and messages that mention the bot carry their text, and the bot says so once.
//! Slash commands (botcmds.rs) work everywhere and need no intent.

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
/// GUILD_MESSAGES | DIRECT_MESSAGES: direct messages and messages that mention the bot carry their
/// text with these alone.
pub const INTENTS: u64 = (1 << 9) | (1 << 12);
/// MESSAGE_CONTENT (privileged, switched on in the Developer Portal): every message carries its text.
pub const CONTENT_INTENT: u64 = 1 << 15;
/// Longest message Discord accepts.
pub const MAX_LEN: usize = 2000;

/// A message from the owner, ready for the orchestrator.
#[derive(Debug, Clone, PartialEq)]
pub struct Incoming {
    pub channel_id: String,
    pub message_id: String,
    pub text: String,
    /// Files sent with it: (name, address).
    pub files: Vec<(String, String)>,
    /// The message it replies to (Discord's Reply), if any.
    pub reply_to: Option<String>,
    /// Direct message (else a server channel).
    pub direct: bool,
    /// Asked with `/ask`: the interaction token, to put the answer in place of "thinking…".
    pub interaction: Option<String>,
}

impl Incoming {
    /// The text with the addresses of its files (for the orchestrator, which cannot open them itself).
    pub fn with_files(&self) -> String {
        let mut t = self.text.clone();
        for (name, url) in &self.files {
            t.push_str(&format!("\n(attached file: {name} {url})"));
        }
        t.trim().to_string()
    }
}

/// A message the bot posts: text (cut into several messages when long), buttons and menus under the last
/// one, and a picture or file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Out {
    pub text: String,
    /// Action rows (see [`row`], [`menu`]).
    pub rows: Vec<Value>,
    /// Name and content.
    pub file: Option<(String, Vec<u8>)>,
}

impl From<String> for Out {
    fn from(text: String) -> Out {
        Out {
            text,
            ..Out::default()
        }
    }
}

impl From<&str> for Out {
    fn from(text: &str) -> Out {
        text.to_string().into()
    }
}

/// What the gateway thread reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Connected; the bot's own user id and name, and its application id (slash commands).
    Ready {
        bot_id: String,
        bot_name: String,
        app_id: String,
    },
    /// A slash command or its autocompletion (anyone's: check the user before acting).
    Interaction(Value),
    /// Discord refused the Message Content intent: server messages that do not mention the bot
    /// arrive without their text until it is switched on.
    ContentIntentMissing,
    Message(Incoming),
    /// Connection back after a drop (the session was resumed).
    Resumed,
    /// Connection lost (it reconnects by itself).
    Disconnected(String),
    /// The token or the setup is wrong: the bot cannot go on.
    Fatal(String),
}

/// Keeps a message only when the owner wrote it: a direct message, or a server message (whose text
/// arrives only with the Message Content intent, or when it mentions the bot). Mentions of the bot are
/// taken out of the text.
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
    if !bot_id.is_empty() {
        for tag in [format!("<@{bot_id}>"), format!("<@!{bot_id}>")] {
            text = text.replace(&tag, "");
        }
    }
    let text = text.trim().to_string();
    let files: Vec<(String, String)> = msg["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(attachment)
        .collect();
    if text.is_empty() && files.is_empty() {
        return None;
    }
    Some(Incoming {
        channel_id: msg["channel_id"].as_str()?.to_string(),
        message_id: msg["id"].as_str().unwrap_or_default().to_string(),
        text,
        files,
        reply_to: msg["message_reference"]["message_id"]
            .as_str()
            .map(String::from),
        direct,
        interaction: None,
    })
}

/// The name and address of an attachment object.
fn attachment(a: &Value) -> Option<(String, String)> {
    Some((
        a["filename"].as_str()?.to_string(),
        a["url"].as_str()?.to_string(),
    ))
}

/// Biggest file taken from a message.
const MAX_DOWNLOAD: u64 = 50 * 1024 * 1024;

/// Downloads a file the owner sent, from Discord's own servers only.
pub fn download(url: &str) -> anyhow::Result<Vec<u8>> {
    let ours = ["https://cdn.discordapp.com/", "https://media.discordapp.net/"]
        .iter()
        .any(|b| url.starts_with(b))
        // The stand-in of the tests.
        || (api_base() != API && url.starts_with(&api_base()));
    anyhow::ensure!(ours, "not a file kept by Discord");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into();
    agent
        .get(url)
        .call()
        .context("downloading the file from Discord")?
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD)
        .read_to_vec()
        .context("downloading the file from Discord")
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

/// Calls the Discord API with the bot token.
pub fn api(token: &str, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    let bytes = body.map_or_else(|| b"{}".to_vec(), |b| b.to_string().into_bytes());
    call(token, method, path, "application/json", &bytes)
}

fn call(
    token: &str,
    method: &str,
    path: &str,
    content_type: &str,
    body: &[u8],
) -> anyhow::Result<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("{}{path}", api_base());
    let auth = format!("Bot {token}");
    let ua = "DiscordBot (https://github.com/Humira40mg/RoVibe, 0.1)";
    for attempt in 0..3 {
        let resp = match method {
            "GET" | "DELETE" => {
                let r = if method == "GET" {
                    agent.get(&url)
                } else {
                    agent.delete(&url)
                };
                r.header("Authorization", &auth)
                    .header("User-Agent", ua)
                    .call()
            }
            _ => {
                let r = match method {
                    "PATCH" => agent.patch(&url),
                    "PUT" => agent.put(&url),
                    _ => agent.post(&url),
                };
                r.header("Authorization", &auth)
                    .header("User-Agent", ua)
                    .header("Content-Type", content_type)
                    .send(body)
            }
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

/// One message's JSON, with its file when it has one (multipart).
fn put(
    token: &str,
    method: &str,
    path: &str,
    json: &Value,
    file: Option<&(String, Vec<u8>)>,
) -> anyhow::Result<Value> {
    let Some((name, content)) = file else {
        return api(token, method, path, Some(json));
    };
    let name: String = name
        .chars()
        .filter(|c| !matches!(c, '"' | '\r' | '\n' | '\\'))
        .collect();
    let edge = "rovibe-5f2c81d0a7e94b36";
    let mut b = format!(
        "--{edge}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n\
         {json}\r\n--{edge}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    b.extend_from_slice(content);
    b.extend_from_slice(format!("\r\n--{edge}--\r\n").as_bytes());
    call(
        token,
        method,
        path,
        &format!("multipart/form-data; boundary={edge}"),
        &b,
    )
}

/// The messages `o` makes: the file goes with the first, the buttons under the last.
fn parts(o: &Out) -> Vec<Value> {
    let mut texts = split(&o.text, MAX_LEN);
    if texts.is_empty() {
        texts.push(if o.file.is_some() { "" } else { "…" }.into());
    }
    let last = texts.len() - 1;
    texts
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let mut m = json!({ "content": t, "allowed_mentions": { "parse": [] } });
            if i == last && !o.rows.is_empty() {
                m["components"] = json!(o.rows);
            }
            m
        })
        .collect()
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
    if text.trim().is_empty() {
        return Ok(());
    }
    post(token, channel_id, &text.into(), reply_to).map(|_| ())
}

/// Posts a message in a channel; returns the ids of the messages it made.
pub fn post(
    token: &str,
    channel_id: &str,
    o: &Out,
    reply_to: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let mut ids = vec![];
    for (i, mut body) in parts(o).into_iter().enumerate() {
        if let (0, Some(id)) = (i, reply_to.filter(|s| !s.is_empty())) {
            body["message_reference"] = json!({ "message_id": id, "fail_if_not_exists": false });
        }
        let v = put(
            token,
            "POST",
            &format!("/channels/{channel_id}/messages"),
            &body,
            o.file.as_ref().filter(|_| i == 0),
        )?;
        ids.extend(v["id"].as_str().map(String::from));
    }
    Ok(ids)
}

/// Button colours.
pub const BLUE: u64 = 1;
pub const GREY: u64 = 2;
pub const GREEN: u64 = 3;
pub const RED: u64 = 4;
/// Longest id of a button, a menu or one of its choices.
pub const MAX_ID: usize = 100;

fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max - 1).chain(['…']).collect()
}

/// A row of buttons (id, label, colour), five at most. A button whose id Discord would refuse is left out.
pub fn row(buttons: &[(String, String, u64)]) -> Value {
    let list: Vec<Value> = buttons
        .iter()
        .filter(|b| b.0.chars().count() <= MAX_ID)
        .take(5)
        .map(|(id, label, style)| json!({ "type": 2, "style": style, "label": short(label, 80), "custom_id": id }))
        .collect();
    json!({ "type": 1, "components": list })
}

/// A drop-down menu: choices are (value, label, description), 25 at most.
pub fn menu(id: &str, placeholder: &str, choices: &[(String, String, String)]) -> Value {
    let list: Vec<Value> = choices
        .iter()
        .filter(|c| c.0.chars().count() <= MAX_ID)
        .take(25)
        .map(|(value, label, desc)| {
            let mut o = json!({ "value": value, "label": short(label, 100) });
            if !desc.trim().is_empty() {
                o["description"] = json!(short(desc.trim(), 100));
            }
            o
        })
        .collect();
    json!({ "type": 1, "components": [{
        "type": 3, "custom_id": id, "placeholder": short(placeholder, 150), "options": list,
    }]})
}

/// Two buttons under a message: yes (green) and no (red), with the ids Discord sends back.
pub fn yes_no(yes: (&str, &str), no: (&str, &str)) -> Value {
    let button = |style: u64, (id, label): (&str, &str)| json!({ "type": 2, "style": style, "label": label.chars().take(80).collect::<String>(), "custom_id": id });
    json!([{ "type": 1, "components": [button(3, yes), button(4, no)] }])
}

/// Sends one message with buttons; returns its id.
pub fn send_buttons(
    token: &str,
    channel_id: &str,
    text: &str,
    buttons: &Value,
) -> anyhow::Result<String> {
    let v = api(
        token,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(&json!({
            "content": text.chars().take(MAX_LEN).collect::<String>(),
            "allowed_mentions": { "parse": [] },
            "components": buttons,
        })),
    )?;
    v["id"]
        .as_str()
        .map(String::from)
        .context("Discord gave no message id")
}

/// Changes a message of the bot and takes its buttons away.
pub fn edit_plain(
    token: &str,
    channel_id: &str,
    message_id: &str,
    text: &str,
) -> anyhow::Result<()> {
    api(
        token,
        "PATCH",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        Some(&plain(text)),
    )?;
    Ok(())
}

fn plain(text: &str) -> Value {
    json!({
        "content": text.chars().take(MAX_LEN).collect::<String>(),
        "allowed_mentions": { "parse": [] },
        "components": [],
    })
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
    let mut intents = INTENTS | CONTENT_INTENT;
    while !stop.load(Ordering::Relaxed) {
        match gateway_once(
            token,
            owner_id,
            intents,
            &tx,
            &stop,
            &mut session,
            &mut bot_id,
        ) {
            Ok(GatewayEnd::Stop) => return,
            Ok(GatewayEnd::Reconnect) => pause = 1,
            // The Message Content intent is not switched on: go on without it.
            Ok(GatewayEnd::NoContentIntent) => {
                intents = INTENTS;
                pause = 1;
                let _ = tx.send(Event::ContentIntentMissing);
            }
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
    NoContentIntent,
    Fatal(String),
}

fn gateway_once(
    token: &str,
    owner_id: &str,
    intents: u64,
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
                if code == 4014 && intents & CONTENT_INTENT != 0 {
                    *session = None;
                    return Ok(GatewayEnd::NoContentIntent);
                }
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
                            "intents": intents,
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
                            app_id: d["application"]["id"]
                                .as_str()
                                .unwrap_or(bot_id.as_str())
                                .to_string(),
                            bot_id: bot_id.clone(),
                            bot_name: d["user"]["username"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                        });
                    }
                    Some("INTERACTION_CREATE") => {
                        let _ = tx.send(Event::Interaction(d.clone()));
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

// ---------------------------------------------------------------------------------------------
// Slash commands

/// Registers the slash commands (replaces the application's whole list: idempotent).
pub fn register(token: &str, app_id: &str) -> anyhow::Result<()> {
    api(
        token,
        "PUT",
        &format!("/applications/{app_id}/commands"),
        Some(&crate::botcmds::commands()),
    )?;
    Ok(())
}

/// Who used an interaction (in a server or in a direct message).
pub fn interaction_user(i: &Value) -> Option<&str> {
    i["member"]["user"]["id"]
        .as_str()
        .or_else(|| i["user"]["id"].as_str())
}

/// The value of a command's option.
pub fn option<'a>(i: &'a Value, name: &str) -> Option<&'a str> {
    i["data"]["options"]
        .as_array()?
        .iter()
        .find(|o| o["name"].as_str() == Some(name))?["value"]
        .as_str()
}

/// A number or yes/no option.
pub fn option_value<'a>(i: &'a Value, name: &str) -> &'a Value {
    i["data"]["options"]
        .as_array()
        .and_then(|l| l.iter().find(|o| o["name"].as_str() == Some(name)))
        .map_or(&Value::Null, |o| &o["value"])
}

/// The file given to an option: (name, address).
pub fn option_file(i: &Value, name: &str) -> Option<(String, String)> {
    attachment(&i["data"]["resolved"]["attachments"][option(i, name)?])
}

/// What was typed in the window opened by [`open_form`].
pub fn typed(i: &Value) -> Option<&str> {
    i["data"]["components"]
        .as_array()?
        .iter()
        .find_map(|c| c["component"]["value"].as_str())
}

/// The option being typed (autocompletion): (name, what is typed so far).
pub fn focused(i: &Value) -> Option<(&str, &str)> {
    let o = i["data"]["options"]
        .as_array()?
        .iter()
        .find(|o| o["focused"].as_bool() == Some(true))?;
    Some((o["name"].as_str()?, o["value"].as_str().unwrap_or("")))
}

fn callback(token: &str, i: &Value, body: Value) -> anyhow::Result<()> {
    let id = i["id"].as_str().context("interaction without id")?;
    let tok = i["token"].as_str().context("interaction without token")?;
    api(
        token,
        "POST",
        &format!("/interactions/{id}/{tok}/callback"),
        Some(&body),
    )?;
    Ok(())
}

/// A press on a button: the new text of its message, whose buttons go away.
pub fn update_pressed(token: &str, i: &Value, text: &str) -> anyhow::Result<()> {
    callback(token, i, json!({ "type": 7, "data": plain(text) }))
}

/// Answers an interaction at once with a short text. `private`: only the user sees it.
pub fn reply_interaction(token: &str, i: &Value, text: &str, private: bool) -> anyhow::Result<()> {
    let mut data = json!({ "content": short(text, MAX_LEN), "allowed_mentions": { "parse": [] } });
    if private {
        data["flags"] = json!(64);
    }
    callback(token, i, json!({ "type": 4, "data": data }))
}

/// "The bot is thinking…": the answer comes later (`finish_interaction`, within 15 minutes).
pub fn defer_interaction(token: &str, i: &Value) -> anyhow::Result<()> {
    callback(token, i, json!({ "type": 5 }))
}

/// Opens a window with one text box, as the answer to a button. `id` comes back with what was typed
/// ([`typed`]).
pub fn open_form(token: &str, i: &Value, id: &str, title: &str, label: &str) -> anyhow::Result<()> {
    callback(
        token,
        i,
        json!({ "type": 9, "data": {
            "custom_id": id,
            "title": short(title, 45),
            "components": [{ "type": 18, "label": short(label, 45), "component": {
                "type": 4, "custom_id": "text", "style": 2, "max_length": 4000, "required": true,
            }}],
        }}),
    )
}

/// Offers autocompletion choices: (shown name, value).
pub fn autocomplete(token: &str, i: &Value, choices: &[(String, String)]) -> anyhow::Result<()> {
    let list: Vec<Value> = choices
        .iter()
        .take(25)
        .map(|(n, v)| json!({ "name": n.chars().take(100).collect::<String>(), "value": v }))
        .collect();
    callback(token, i, json!({ "type": 8, "data": { "choices": list } }))
}

/// Puts the answer of a deferred interaction in place of "thinking…" (more messages when long).
pub fn finish_interaction(
    token: &str,
    app_id: &str,
    itoken: &str,
    text: &str,
) -> anyhow::Result<()> {
    finish(token, app_id, itoken, &text.into()).map(|_| ())
}

/// The same with buttons and a file; returns the ids of the messages.
pub fn finish(token: &str, app_id: &str, itoken: &str, o: &Out) -> anyhow::Result<Vec<String>> {
    let mut ids = vec![];
    for (i, mut body) in parts(o).into_iter().enumerate() {
        let (method, path) = if i == 0 {
            // Buttons of an earlier version of the message go away.
            if body["components"].is_null() {
                body["components"] = json!([]);
            }
            (
                "PATCH",
                format!("/webhooks/{app_id}/{itoken}/messages/@original"),
            )
        } else {
            ("POST", format!("/webhooks/{app_id}/{itoken}"))
        };
        let v = put(
            token,
            method,
            &path,
            &body,
            o.file.as_ref().filter(|_| i == 0),
        )?;
        ids.extend(v["id"].as_str().map(String::from));
    }
    Ok(ids)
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
    fn in_a_server_every_owner_message() {
        // With the Message Content intent every message has its text.
        let plain = msg(OWNER, Some("7"), "hello", &[]);
        assert_eq!(accept(&plain, OWNER, BOT).unwrap().text, "hello");
        // Without it, a message that does not mention the bot comes without text: nothing to do.
        assert!(accept(&msg(OWNER, Some("7"), "", &[]), OWNER, BOT).is_none());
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
        file["message_reference"] = json!({ "message_id": "77" });
        let got = accept(&file, OWNER, BOT).unwrap();
        assert!(got.text.is_empty() && got.with_files().contains("a.png https://cdn/x.png"));
        assert_eq!(got.reply_to.as_deref(), Some("77"));
    }

    #[test]
    fn buttons_go_under_the_last_part() {
        let o = Out {
            text: "line\n".repeat(900),
            rows: vec![row(&[
                ("a:1".into(), "Go".into(), GREEN),
                ("x".repeat(101), "Refused by Discord".into(), GREY),
            ])],
            file: None,
        };
        let p = parts(&o);
        assert!(p.len() > 1);
        assert!(p[0]["components"].is_null());
        let b = &p.last().unwrap()["components"][0]["components"];
        assert_eq!(b.as_array().unwrap().len(), 1);
        let m = menu(
            "pick",
            "Choose",
            &[("v".into(), "L".repeat(200), String::new())],
        );
        let o = &m["components"][0]["options"][0];
        assert_eq!(o["label"].as_str().unwrap().chars().count(), 100);
        assert!(o["description"].is_null());
    }

    #[test]
    fn files_come_from_discord_only() {
        for bad in [
            "https://example.com/a.png",
            "http://cdn.discordapp.com/a.png",
            "https://cdn.discordapp.com.evil.org/a.png",
        ] {
            assert!(download(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_an_interaction_holds() {
        let i = json!({
            "member": { "user": { "id": OWNER } },
            "data": { "options": [
                { "name": "game", "value": "sh", "focused": true },
                { "name": "task", "value": "x" },
            ]},
        });
        assert_eq!(interaction_user(&i), Some(OWNER));
        assert_eq!(option(&i, "task"), Some("x"));
        assert_eq!(focused(&i), Some(("game", "sh")));
        let form = json!({ "data": { "components": [
            { "type": 18, "component": { "type": 4, "custom_id": "text", "value": "hello" } },
        ]}});
        assert_eq!(typed(&form), Some("hello"));
        let f = json!({ "data": {
            "options": [{ "name": "file", "type": 11, "value": "5" }, { "name": "n", "value": 3 }],
            "resolved": { "attachments": { "5": { "filename": "a.png", "url": "https://x" } } },
        }});
        assert_eq!(
            option_file(&f, "file"),
            Some(("a.png".into(), "https://x".into()))
        );
        assert_eq!(option_value(&f, "n").as_i64(), Some(3));
        assert_eq!(
            interaction_user(&json!({ "user": { "id": "5" } })),
            Some("5")
        );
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
