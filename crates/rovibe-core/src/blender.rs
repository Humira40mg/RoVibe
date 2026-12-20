//! RoVibe's headless Blender (docs/BLENDER.md): one `blender -b` process that agents and the window share,
//! started with the window (`[blender] autostart`) or by the first agent that needs it, and stopped after
//! `[blender] idle_minutes` without a request. It runs `templates/blender/server.py`, which answers JSON
//! requests on a Unix socket one at a time; each agent works in its own scene. Renders land in
//! `<state dir>/blender/renders/<scene>/`, where the window's Blender page shows them.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::{Value, json};

use crate::Paths;
use crate::config::Config;

const SERVER: &str = include_str!("../templates/blender/server.py");

/// The scene of the window's own previews (library assets).
pub const LIBRARY_SCENE: &str = "library";

/// Views `render` knows (besides `camera`, the scene's own camera).
pub const VIEWS: [&str; 7] = ["iso", "front", "back", "right", "left", "top", "iso_back"];

pub fn dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("blender")
}

pub fn socket_path(paths: &Paths) -> PathBuf {
    dir(paths).join("blender.sock")
}

pub fn renders_dir(paths: &Paths) -> PathBuf {
    dir(paths).join("renders")
}

pub fn log_file(paths: &Paths) -> PathBuf {
    dir(paths).join("blender.log")
}

fn pid_file(paths: &Paths) -> PathBuf {
    dir(paths).join("pid")
}

/// The pid of RoVibe's Blender when its process is alive (it may be busy and not answer a ping).
pub fn alive_pid(paths: &Paths) -> Option<u32> {
    let p = std::fs::read_to_string(pid_file(paths))
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    crate::procs::ProcId::of(p)
        .is_some_and(|x| x.is_alive())
        .then_some(p)
}

/// Resident memory of a process, in MB.
pub fn rss_of(pid: u32) -> Option<u64> {
    rss_mb(pid)
}

/// Folder name of a scene's renders (same rule as the server's).
pub fn safe_name(name: &str) -> String {
    let mut out = String::new();
    let mut last_us = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || "_.-".contains(c) {
            out.push(c);
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    let out: String = out.chars().take(64).collect();
    if out.is_empty() {
        "default".into()
    } else {
        out
    }
}

/// Sends one request and waits for its answer (renders can take a while: `timeout`).
pub fn request(paths: &Paths, req: &Value, timeout: Duration) -> anyhow::Result<Value> {
    let mut s =
        UnixStream::connect(socket_path(paths)).context("RoVibe's Blender is not running")?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    s.write_all(format!("{req}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(s)
        .read_line(&mut line)
        .context("no answer from Blender (still busy, or it stopped)")?;
    let v: Value = serde_json::from_str(&line).context("Blender's answer is not JSON")?;
    if let Some(e) = v["error"].as_str() {
        let out = v["output"].as_str().unwrap_or("");
        bail!(
            "Blender: {}{}",
            e.trim(),
            if out.is_empty() {
                String::new()
            } else {
                format!("\n--- output ---\n{out}")
            }
        );
    }
    Ok(v)
}

/// Blender's answer to a ping, or `None` when it is not running.
pub fn ping(paths: &Paths) -> Option<Value> {
    request(paths, &json!({ "op": "ping" }), Duration::from_secs(3)).ok()
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub running: bool,
    pub pid: Option<u32>,
    pub version: Option<String>,
    pub scenes: Vec<String>,
    /// Resident memory of the Blender process, in MB.
    pub rss_mb: Option<u64>,
    pub program: Option<PathBuf>,
}

fn rss_mb(pid: u32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kb: u64 = s
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kb / 1024)
}

pub fn status(cfg: &Config, paths: &Paths) -> Status {
    let program = crate::util::find_program(&cfg.assets.blender);
    match ping(paths) {
        Some(v) => {
            let pid = v["pid"].as_u64().map(|p| p as u32);
            Status {
                running: true,
                pid,
                version: v["version"].as_str().map(String::from),
                scenes: v["scenes"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                rss_mb: pid.and_then(rss_mb),
                program,
            }
        }
        None => Status {
            running: false,
            pid: None,
            version: None,
            scenes: vec![],
            rss_mb: None,
            program,
        },
    }
}

/// Starts RoVibe's Blender if it is not running, and waits until it answers. Returns its pid.
pub fn start(cfg: &Config, paths: &Paths) -> anyhow::Result<u32> {
    if let Some(v) = ping(paths) {
        return Ok(v["pid"].as_u64().unwrap_or(0) as u32);
    }
    let program = crate::util::find_program(&cfg.assets.blender).with_context(|| {
        format!(
            "Blender not found (« {} »): install it or set [assets] blender in config.toml",
            cfg.assets.blender
        )
    })?;
    let d = dir(paths);
    std::fs::create_dir_all(renders_dir(paths))?;
    let script = d.join("server.py");
    crate::util::write_atomic(&script, SERVER.as_bytes())?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(log_file(paths))?;
    let mut c = Command::new(&program);
    c.args(["-b", "--factory-startup", "--python-exit-code", "1", "-P"])
        .arg(&script)
        .arg("--")
        .arg(socket_path(paths))
        .arg((cfg.blender.idle_minutes * 60).to_string())
        .arg(renders_dir(paths))
        .arg(&cfg.blender.engine)
        .current_dir(&d)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // Not RoVibe's identity, and not in the caller's process group (closing a terminal must not stop it).
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("ROVIBE_") {
            c.env_remove(&k);
        }
    }
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    let mut child = c
        .spawn()
        .with_context(|| format!("starting {}", program.display()))?;
    let pid = child.id();
    let _ = std::fs::write(pid_file(paths), pid.to_string());
    let t0 = Instant::now();
    loop {
        if ping(paths).is_some() {
            break;
        }
        if let Ok(Some(st)) = child.try_wait() {
            let tail = tail_log(paths, 8);
            bail!("Blender stopped at start ({st}): {tail}");
        }
        if t0.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            bail!(
                "Blender did not answer within a minute: {}",
                tail_log(paths, 8)
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // Reap it when it exits, so it never stays a zombie of a long-lived caller.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

fn tail_log(paths: &Paths, n: usize) -> String {
    let t = std::fs::read_to_string(log_file(paths)).unwrap_or_default();
    let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join(" | ")
}

/// Asks Blender to quit (then ends it if it does not).
pub fn stop(paths: &Paths) -> anyhow::Result<bool> {
    let pid = std::fs::read_to_string(pid_file(paths))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    let asked = request(paths, &json!({ "op": "quit" }), Duration::from_secs(5)).is_ok();
    if let Some(p) = pid {
        let t0 = Instant::now();
        while crate::procs::ProcId::of(p).is_some_and(|x| x.is_alive())
            && t0.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        if crate::procs::ProcId::of(p).is_some_and(|x| x.is_alive()) {
            crate::procs::terminate(&[p], Duration::from_secs(3));
        }
    }
    let _ = std::fs::remove_file(pid_file(paths));
    Ok(asked || pid.is_some())
}

/// Sends a request, starting Blender first when needed.
pub fn call(cfg: &Config, paths: &Paths, req: Value, timeout: Duration) -> anyhow::Result<Value> {
    if ping(paths).is_none() {
        start(cfg, paths)?;
    }
    request(paths, &req, timeout)
}

/// Runs Python in `scene` (`bpy`, `scene`, `Vector`, `math` are defined; set `result` to return a
/// value). Returns what it printed and `result`.
pub fn exec(cfg: &Config, paths: &Paths, scene: &str, code: &str) -> anyhow::Result<Value> {
    call(
        cfg,
        paths,
        json!({ "op": "exec", "scene": scene, "code": code }),
        Duration::from_secs(600),
    )
}

pub fn info(cfg: &Config, paths: &Paths, scene: &str) -> anyhow::Result<Value> {
    call(
        cfg,
        paths,
        json!({ "op": "info", "scene": scene }),
        Duration::from_secs(60),
    )
}

/// The numbers of the model in `scene` against Roblox's limits (triangles per mesh, materials, UVs,
/// broken geometry, bone influences, textures, size in studs, origin), with `ok` false on an error.
/// `max_tris`: the budget of the whole model.
pub fn check(
    cfg: &Config,
    paths: &Paths,
    scene: &str,
    max_tris: Option<u64>,
) -> anyhow::Result<Value> {
    let mut req = json!({ "op": "check", "scene": scene });
    if let Some(m) = max_tris {
        req["max_tris"] = json!(m);
    }
    call(cfg, paths, req, Duration::from_secs(120))
}

/// One rendered image.
#[derive(Debug, Clone, Serialize)]
pub struct Render {
    pub file: PathBuf,
    pub view: String,
    pub engine: String,
}

/// Renders `scene` from each view (framed on its objects; `camera` uses the scene's camera).
pub fn render(
    cfg: &Config,
    paths: &Paths,
    scene: &str,
    views: &[String],
    size: Option<u32>,
    engine: Option<&str>,
    yaw_pitch: Option<(f64, f64)>,
) -> anyhow::Result<Vec<Render>> {
    for v in views {
        anyhow::ensure!(
            VIEWS.contains(&v.as_str()) || v == "camera",
            "unknown view {v}: one of {}, camera",
            VIEWS.join(", ")
        );
    }
    let mut req = json!({
        "op": "render", "scene": scene,
        "views": if views.is_empty() { vec!["iso".to_string()] } else { views.to_vec() },
        "size": size.unwrap_or(cfg.blender.size),
        "engine": engine.unwrap_or(&cfg.blender.engine),
    });
    if let Some((y, p)) = yaw_pitch {
        req["yaw"] = json!(y);
        req["pitch"] = json!(p);
    }
    let v = call(cfg, paths, req, Duration::from_secs(900))?;
    Ok(v["renders"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| Render {
            file: PathBuf::from(r["file"].as_str().unwrap_or_default()),
            view: r["view"].as_str().unwrap_or_default().to_string(),
            engine: r["engine"].as_str().unwrap_or_default().to_string(),
        })
        .collect())
}

/// Imports a model file into `scene` (`clear`: empty the scene first). Returns the new objects' names.
pub fn import(
    cfg: &Config,
    paths: &Paths,
    scene: &str,
    file: &Path,
    clear: bool,
) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(file.is_file(), "{} does not exist", file.display());
    let v = call(
        cfg,
        paths,
        json!({ "op": "import", "scene": scene, "file": file, "clear": clear }),
        Duration::from_secs(600),
    )?;
    Ok(v["objects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(String::from))
        .collect())
}

/// Exports `scene` to a .glb, .gltf, .fbx, .obj or .blend file.
pub fn export(cfg: &Config, paths: &Paths, scene: &str, file: &Path) -> anyhow::Result<Value> {
    call(
        cfg,
        paths,
        json!({ "op": "export", "scene": scene, "file": file }),
        Duration::from_secs(600),
    )
}

pub fn reset(cfg: &Config, paths: &Paths, scene: &str) -> anyhow::Result<()> {
    call(
        cfg,
        paths,
        json!({ "op": "reset", "scene": scene }),
        Duration::from_secs(60),
    )?;
    Ok(())
}

/// The file of a library asset Blender can open, or why not.
pub fn model_file(conn: &rusqlite::Connection, id: i64) -> anyhow::Result<PathBuf> {
    let a = crate::assets::get(conn, id)?;
    let f = PathBuf::from(&a.file_path);
    anyhow::ensure!(
        is_model(&f),
        "asset {id} « {} » is not a 3D model Blender opens",
        a.name
    );
    Ok(f)
}

/// Whether Blender opens this file (by extension).
pub fn is_model(f: &Path) -> bool {
    let ext = f
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    crate::previews::BLENDER_FORMATS.contains(&ext.as_str())
}

/// Renders a library model for the window: imported alone into the `library` scene.
pub fn view_file(
    cfg: &Config,
    paths: &Paths,
    file: &Path,
    views: &[String],
) -> anyhow::Result<Vec<Render>> {
    import(cfg, paths, LIBRARY_SCENE, file, true)?;
    render(cfg, paths, LIBRARY_SCENE, views, None, None, None)
}

/// A label as a file name the page shows back: letters of any language, digits and spaces are kept.
fn label_name(label: &str) -> String {
    let out: String = label
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " _.-()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if out.trim().is_empty() {
        "image".into()
    } else {
        out
    }
}

/// Largest side of an image `show` puts on the page (bigger ones are scaled down for it).
const SHOW_MAX: u32 = 2048;

/// Puts images an agent made outside the 3D scene (VFX textures and flipbooks, QA contact sheets) on the
/// window's Blender page, in `scene`'s history next to its renders. Needs no running Blender. Transparent
/// images are laid on a dark grey, as particles are seen in a game, so white-on-transparent textures show.
/// `label` names them on the page (default: each file's name).
pub fn show(
    paths: &Paths,
    scene: &str,
    files: &[PathBuf],
    label: Option<&str>,
) -> anyhow::Result<Vec<Render>> {
    anyhow::ensure!(!files.is_empty(), "give at least one image");
    let folder = renders_dir(paths).join(safe_name(scene));
    std::fs::create_dir_all(&folder)?;
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut out = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let img = image::ImageReader::open(f)
            .with_context(|| format!("{}", f.display()))?
            .with_guessed_format()?
            .decode()
            .with_context(|| format!("{} is not an image RoVibe reads", f.display()))?;
        let mut img = img.to_rgba8();
        if img.width().max(img.height()) > SHOW_MAX {
            img = image::DynamicImage::ImageRgba8(img)
                .resize(SHOW_MAX, SHOW_MAX, image::imageops::FilterType::Triangle)
                .to_rgba8();
        }
        if img.pixels().any(|p| p[3] < 255) {
            let mut bg = image::RgbaImage::from_pixel(
                img.width(),
                img.height(),
                image::Rgba([40, 40, 44, 255]),
            );
            image::imageops::overlay(&mut bg, &img, 0, 0);
            img = bg;
        }
        let stem = f
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let name = match label {
            Some(l) if files.len() == 1 => l.to_string(),
            Some(l) => format!("{l} {stem}"),
            None => stem,
        };
        let name = label_name(&name);
        // Files sort by modification time; distinct names keep every image of one call.
        let file = folder.join(format!("{}-{name}.png", start + i as u128));
        let tmp = file.with_extension("png.tmp");
        img.save_with_format(&tmp, image::ImageFormat::Png)?;
        std::fs::rename(&tmp, &file)?;
        out.push(Render {
            file,
            view: name,
            engine: "image".into(),
        });
    }
    Ok(out)
}

/// A scene's renders, newest first.
pub fn renders_of(paths: &Paths, scene: &str) -> Vec<(PathBuf, std::time::SystemTime)> {
    let d = renders_dir(paths).join(safe_name(scene));
    let mut v: Vec<(PathBuf, std::time::SystemTime)> = std::fs::read_dir(&d)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "png"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    v.sort_by_key(|b| std::cmp::Reverse(b.1));
    v
}

/// Scenes that have renders, most recent first.
pub fn rendered_scenes(paths: &Paths) -> Vec<(String, std::time::SystemTime)> {
    let mut v: Vec<(String, std::time::SystemTime)> = std::fs::read_dir(renders_dir(paths))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let newest = renders_of(paths, &name).first()?.1;
            Some((name, newest))
        })
        .collect();
    v.sort_by_key(|b| std::cmp::Reverse(b.1));
    v
}

/// Keeps the newest `keep` renders of each scene.
pub fn prune_renders(paths: &Paths, keep: usize) {
    for (scene, _) in rendered_scenes(paths) {
        for (f, _) in renders_of(paths, &scene).into_iter().skip(keep) {
            let _ = std::fs::remove_file(f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_puts_images_on_the_page() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        // A white blob on transparency, as VFX textures are, and an opaque sheet.
        let mut tex = image::RgbaImage::new(8, 8);
        tex.put_pixel(4, 4, image::Rgba([255, 255, 255, 255]));
        let tex_file = d.path().join("puff.flipbook.png");
        tex.save(&tex_file).unwrap();
        let sheet_file = d.path().join("sheet.jpg");
        image::RgbImage::from_pixel(4, 4, image::Rgb([10, 200, 10]))
            .save(&sheet_file)
            .unwrap();

        let r = show(&paths, "boat-1", &[tex_file, sheet_file], None).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].view, "puff.flipbook");
        assert_eq!(r[1].view, "sheet");
        assert_eq!(renders_of(&paths, "boat-1").len(), 2);
        // Transparency laid on grey: the background is opaque, the blob still white.
        let shown = image::open(&r[0].file).unwrap().to_rgba8();
        assert_eq!(shown.get_pixel(0, 0)[3], 255);
        assert_eq!(shown.get_pixel(4, 4), &image::Rgba([255, 255, 255, 255]));

        let r = show(
            &paths,
            "boat-1",
            &[r[1].file.clone()],
            Some("Fumée v2 / 4x4"),
        )
        .unwrap();
        assert_eq!(r[0].view, "Fumée v2 _ 4x4");
        assert!(show(&paths, "boat-1", &[d.path().join("nope.png")], None).is_err());
        assert!(show(&paths, "boat-1", &[], None).is_err());
    }

    /// A fake `blender` speaking the same protocol (python3, no bpy): enough for the plumbing.
    const FAKE: &str = r#"#!/usr/bin/env python3
import sys, os, json, socket, time
a = sys.argv[sys.argv.index("--") + 1:]
sock, idle, renders = a[0], float(a[1]), a[2]
try: os.unlink(sock)
except FileNotFoundError: pass
s = socket.socket(socket.AF_UNIX); s.bind(sock); s.listen(4); s.settimeout(0.5)
last = time.time(); scenes = set()
while True:
    try: c, _ = s.accept()
    except socket.timeout:
        if idle > 0 and time.time() - last > idle: break
        continue
    last = time.time()
    buf = b""
    while not buf.endswith(b"\n"):
        d = c.recv(65536)
        if not d: break
        buf += d
    r = json.loads(buf)
    op = r["op"]
    if op == "quit":
        c.sendall(b'{"bye":true}\n'); c.close(); break
    if r.get("scene"): scenes.add(r["scene"])
    if op == "ping": ans = {"version": "fake", "pid": os.getpid(), "scenes": sorted(scenes)}
    elif op == "exec": ans = {"output": "ran " + r["code"], "result": None} if "boom" not in r["code"] else {"error": "Traceback: boom", "output": "partial"}
    elif op == "render":
        out = []
        for v in r["views"]:
            d = os.path.join(renders, r["scene"]); os.makedirs(d, exist_ok=True)
            f = os.path.join(d, "%d-%s.png" % (int(time.time()*1000), v)); open(f, "wb").write(b"png")
            out.append({"file": f, "view": v, "engine": "BLENDER_WORKBENCH"}); time.sleep(0.01)
        ans = {"renders": out}
    else: ans = {"error": "unknown op"}
    c.sendall((json.dumps(ans) + "\n").encode()); c.close()
os.unlink(sock)
"#;

    #[test]
    fn service_plumbing() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        paths.ensure().unwrap();
        let fake = t.path().join("blender");
        std::fs::write(&fake, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut cfg = Config::default();
        cfg.assets.blender = fake.to_string_lossy().into();
        assert!(!status(&cfg, &paths).running);

        let r = render(
            &cfg,
            &paths,
            "boat-race-1",
            &["iso".into(), "top".into()],
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(r.len(), 2);
        assert!(
            r[0].file
                .starts_with(renders_dir(&paths).join("boat-race-1"))
        );
        let st = status(&cfg, &paths);
        assert!(
            st.running && st.scenes == vec!["boat-race-1".to_string()],
            "{st:?}"
        );
        assert_eq!(renders_of(&paths, "boat-race-1").len(), 2);
        assert_eq!(rendered_scenes(&paths)[0].0, "boat-race-1");
        prune_renders(&paths, 1);
        assert_eq!(renders_of(&paths, "boat-race-1").len(), 1);

        assert!(render(&cfg, &paths, "x", &["sideways".into()], None, None, None).is_err());
        assert_eq!(
            exec(&cfg, &paths, "x", "print(1)").unwrap()["output"],
            "ran print(1)"
        );
        let e = exec(&cfg, &paths, "x", "boom").unwrap_err().to_string();
        assert!(e.contains("boom") && e.contains("partial"), "{e}");

        assert!(stop(&paths).unwrap());
        assert!(!status(&cfg, &paths).running);
        assert_eq!(safe_name("agent: boat/1"), "agent_boat_1");
    }

    #[test]
    fn server_script_is_python() {
        assert!(SERVER.contains("def op_render") && SERVER.contains("ROVIBE_BLENDER_READY"));
    }
}
