//! `rovibe blender`: RoVibe's shared headless Blender (see `rovibe_core::blender`, docs/BLENDER.md).

use std::path::PathBuf;

use anyhow::Context;
use clap::Subcommand;
use rovibe_core::{Ctx, blender, util};
use serde_json::json;

use crate::print_json;

/// The scene the command line works in when none is given.
const CLI_SCENE: &str = "cli";

#[derive(Subcommand)]
pub enum BlenderCmd {
    /// Whether RoVibe's Blender runs, its pid, memory and scenes.
    Status,
    /// Start it (no-op when it already runs).
    Start,
    /// Stop it.
    Stop,
    /// Run Blender Python in a scene (`bpy`, `scene`, `Vector`, `math` are defined; print or set `result`).
    Run {
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
        /// A .py file to run.
        #[arg(long, conflicts_with = "code")]
        file: Option<PathBuf>,
        /// Or the code itself.
        #[arg(long)]
        code: Option<String>,
    },
    /// Objects of a scene.
    Scene {
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
    },
    /// Render a scene; prints the image files.
    Render {
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
        /// iso, front, back, right, left, top, iso_back or camera (repeatable; default iso).
        #[arg(long = "view")]
        views: Vec<String>,
        #[arg(long)]
        size: Option<u32>,
        /// eevee, workbench or cycles.
        #[arg(long)]
        engine: Option<String>,
        /// Orbit angle around the model, in degrees (instead of a named view).
        #[arg(long, allow_hyphen_values = true)]
        yaw: Option<f64>,
        #[arg(long, allow_hyphen_values = true)]
        pitch: Option<f64>,
    },
    /// Render a library asset (--asset) or a model file (--file) alone, as the window's viewer does.
    View {
        #[arg(long, conflicts_with = "file")]
        asset: Option<i64>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long = "view")]
        views: Vec<String>,
    },
    /// Put images (VFX textures, QA sheets) on the window's Blender page, in a scene's history.
    Show {
        files: Vec<PathBuf>,
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
        /// Name shown on the page (default: each file's name).
        #[arg(long)]
        label: Option<String>,
    },
    /// Import a model file into a scene.
    Import {
        file: PathBuf,
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
        /// Empty the scene first.
        #[arg(long)]
        clear: bool,
    },
    /// Export a scene to .glb, .gltf, .fbx, .obj or .blend.
    Export {
        file: PathBuf,
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
    },
    /// Empty a scene.
    Reset {
        #[arg(long, default_value = CLI_SCENE)]
        scene: String,
    },
}

pub fn blender_cmd(cmd: BlenderCmd, json_out: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    let (cfg, paths) = (&ctx.config, &ctx.paths);
    let show = |v: &serde_json::Value| -> anyhow::Result<()> {
        if json_out {
            print_json(v)
        } else {
            println!("{}", serde_json::to_string_pretty(v)?);
            Ok(())
        }
    };
    let renders = |r: Vec<blender::Render>| -> anyhow::Result<()> {
        blender::prune_renders(paths, cfg.blender.keep_renders);
        if json_out {
            return print_json(&r);
        }
        for x in r {
            println!("{:<9} {}", x.view, x.file.display());
        }
        Ok(())
    };
    match cmd {
        BlenderCmd::Status => {
            let s = blender::status(cfg, paths);
            if json_out {
                return print_json(&s);
            }
            match (s.running, &s.program) {
                (true, _) => {
                    println!(
                        "running   pid {} · {} · {} MB",
                        s.pid.unwrap_or(0),
                        s.version.as_deref().unwrap_or("?"),
                        s.rss_mb.unwrap_or(0)
                    );
                    println!("scenes    {}", s.scenes.join(", "));
                }
                (false, Some(p)) => println!("stopped   ({})", p.display()),
                (false, None) => println!(
                    "stopped   ({} not found: set [assets] blender)",
                    cfg.assets.blender
                ),
            }
            Ok(())
        }
        BlenderCmd::Start => {
            let pid = blender::start(cfg, paths)?;
            show(&json!({ "running": true, "pid": pid }))
        }
        BlenderCmd::Stop => {
            let stopped = blender::stop(paths)?;
            show(&json!({ "stopped": stopped }))
        }
        BlenderCmd::Run { scene, file, code } => {
            let code = match (file, code) {
                (Some(f), _) => std::fs::read_to_string(util::expand_tilde(&f.to_string_lossy()))
                    .with_context(|| format!("reading {}", f.display()))?,
                (None, Some(c)) => c,
                (None, None) => anyhow::bail!("give --file or --code"),
            };
            let v = blender::exec(cfg, paths, &scene, &code)?;
            if json_out {
                return print_json(&v);
            }
            print!("{}", v["output"].as_str().unwrap_or(""));
            if let Some(r) = v["result"].as_str() {
                println!("result = {r}");
            }
            Ok(())
        }
        BlenderCmd::Scene { scene } => show(&blender::info(cfg, paths, &scene)?),
        BlenderCmd::Render {
            scene,
            views,
            size,
            engine,
            yaw,
            pitch,
        } => {
            let yp = match (yaw, pitch) {
                (None, None) => None,
                (y, p) => Some((y.unwrap_or(-45.0), p.unwrap_or(30.0))),
            };
            renders(blender::render(
                cfg,
                paths,
                &scene,
                &views,
                size,
                engine.as_deref(),
                yp,
            )?)
        }
        BlenderCmd::View { asset, file, views } => {
            let f = match (asset, file) {
                (Some(id), _) => blender::model_file(&ctx.db, id)?,
                (None, Some(f)) => util::expand_tilde(&f.to_string_lossy()),
                (None, None) => anyhow::bail!("give --asset or --file"),
            };
            renders(blender::view_file(cfg, paths, &f, &views)?)
        }
        BlenderCmd::Show {
            files,
            scene,
            label,
        } => {
            let files: Vec<PathBuf> = files
                .iter()
                .map(|f| util::expand_tilde(&f.to_string_lossy()))
                .collect();
            let r = blender::show(paths, &scene, &files, label.as_deref())?;
            blender::prune_renders(paths, cfg.blender.keep_renders);
            renders(r)
        }
        BlenderCmd::Import { file, scene, clear } => {
            let f = util::expand_tilde(&file.to_string_lossy());
            let objs = blender::import(cfg, paths, &scene, &f, clear)?;
            show(&json!({ "imported": objs }))
        }
        BlenderCmd::Export { file, scene } => {
            let f = util::expand_tilde(&file.to_string_lossy());
            show(&blender::export(cfg, paths, &scene, &f)?)
        }
        BlenderCmd::Reset { scene } => {
            blender::reset(cfg, paths, &scene)?;
            show(&json!({ "reset": scene }))
        }
    }
}
