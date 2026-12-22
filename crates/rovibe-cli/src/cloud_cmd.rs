//! `rovibe cloud`: Open Cloud actions with the optional `agent-cloud` key (see `rovibe_core::cloud`).

use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use rovibe_core::cloud::{self, Api, EventInput, Preview};
use rovibe_core::{Ctx, cloudapi, cloudkey, drift, games, journal, storepage};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum CloudCmd {
    /// Is there work in the place on Roblox that the world file does not have (and an upload would
    /// erase)? Versions saved outside RoVibe, what they hold, Studio sessions opened on the cloud place.
    Check {
        #[arg(long)]
        game: String,
    },
    /// Bring the work found only in the place on Roblox into the world file and code folder (three-way
    /// merge with RoVibe's last upload; the world is backed up first). Close the world in Studio first.
    Merge {
        #[arg(long)]
        game: String,
    },
    /// Accept the place on Roblox as it is: its newest version (or --version) stops blocking uploads,
    /// and what only it holds will be erased by the next one. Only you can do this.
    Accept {
        #[arg(long)]
        game: String,
        #[arg(long)]
        version: Option<i64>,
    },
    /// Run Luau on the game's place in a headless server in the cloud; prints its output and results.
    Luau {
        #[arg(long)]
        game: String,
        /// A .luau file to run.
        #[arg(long, conflicts_with = "script")]
        file: Option<PathBuf>,
        /// Or the code itself.
        #[arg(long)]
        script: Option<String>,
        /// Place version to run on (default: the place as Roblox has it).
        #[arg(long)]
        place_version: Option<i64>,
        /// Seconds (1 to 300).
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// The game's page on Roblox: texts, players, thumbnails, events, shop, badges, news, what to improve.
    Info {
        #[arg(long)]
        game: String,
    },
    /// The `agent-cloud` key: the link that opens Roblox's form with the permissions ticked for your
    /// games, and what the key you have still lacks.
    Key,
    /// The game's thumbnails on Roblox's Home page (2 to 5 active: Roblox tests them).
    #[command(subcommand)]
    Home(HomeCmd),
    /// Any other Open Cloud operation: find it, read what it takes, call it.
    #[command(subcommand)]
    Api(ApiCmd),
    /// The game's events on Roblox.
    #[command(subcommand)]
    Events(EventsCmd),
    /// The thumbnails of the game's page.
    #[command(subcommand)]
    Thumbnails(ThumbsCmd),
    /// Set the game's icon from a square image file or an image asset id.
    Icon {
        #[arg(long)]
        game: String,
        #[arg(long, conflicts_with = "asset")]
        file: Option<PathBuf>,
        #[arg(long)]
        asset: Option<String>,
    },
}

#[derive(Args)]
pub struct EventFields {
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    subtitle: Option<String>,
    #[arg(long)]
    description: Option<String>,
    /// RFC 3339, e.g. 2026-12-24T18:00:00Z.
    #[arg(long)]
    start: Option<String>,
    #[arg(long)]
    end: Option<String>,
    /// private or public.
    #[arg(long)]
    visibility: Option<String>,
    /// Comma-separated, e.g. newSeason,festival.
    #[arg(long, value_delimiter = ',')]
    categories: Option<Vec<String>>,
    #[arg(long)]
    tagline: Option<String>,
    #[arg(long)]
    place: Option<i64>,
    /// An image of the event (16:9 .png or .jpg file, or an image asset id); repeat for more.
    #[arg(long = "image")]
    images: Vec<String>,
}

impl EventFields {
    fn input(self) -> EventInput {
        EventInput {
            title: self.title,
            subtitle: self.subtitle,
            description: self.description,
            start_time: self.start,
            end_time: self.end,
            visibility: self.visibility,
            categories: self.categories,
            tagline: self.tagline,
            place_id: self.place,
            images: None,
        }
    }
}

#[derive(Subcommand)]
pub enum EventsCmd {
    List {
        #[arg(long)]
        game: String,
        /// Also events that have ended.
        #[arg(long)]
        all: bool,
    },
    /// Create an event (private unless --visibility public).
    Create {
        #[arg(long)]
        game: String,
        #[command(flatten)]
        fields: EventFields,
    },
    /// Change the given fields of an event.
    Edit {
        #[arg(long)]
        game: String,
        id: String,
        #[command(flatten)]
        fields: EventFields,
    },
    Delete {
        #[arg(long)]
        game: String,
        id: String,
    },
}

#[derive(Subcommand)]
pub enum HomeCmd {
    List {
        #[arg(long)]
        game: String,
    },
    /// Upload images and show them, with the ones active now or those of --keep.
    Set {
        #[arg(long)]
        game: String,
        files: Vec<PathBuf>,
        /// Home page thumbnail ids to keep active (from `list`); default: those active now.
        #[arg(long, value_delimiter = ',')]
        keep: Option<Vec<String>>,
        /// Start a new test, statistics from zero.
        #[arg(long)]
        new_test: bool,
    },
}

#[derive(Subcommand)]
pub enum ApiCmd {
    /// Search the operations, e.g. "create game pass"; nothing: the groups.
    Find {
        words: Vec<String>,
        #[arg(long)]
        group: Option<String>,
    },
    /// One operation in full: parameters, body, permissions.
    Show { operation: String },
    /// Call an operation on a game.
    Call {
        #[arg(long)]
        game: String,
        operation: String,
        /// A parameter, name=value; repeat for more.
        #[arg(long = "param", value_parser = pair)]
        params: Vec<(String, String)>,
        /// The JSON body.
        #[arg(long)]
        body: Option<String>,
        /// A form's file, field=path; repeat for more.
        #[arg(long = "file", value_parser = pair)]
        files: Vec<(String, String)>,
        /// Needed for an operation that changes the game.
        #[arg(long)]
        yes: bool,
    },
}

fn pair(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.trim().to_string(), v.to_string()))
        .filter(|(k, _)| !k.is_empty())
        .ok_or_else(|| format!("write it name=value, not « {s} »"))
}

#[derive(Subcommand)]
pub enum ThumbsCmd {
    List {
        #[arg(long)]
        game: String,
    },
    /// Upload an image and add it to the thumbnails.
    Add {
        #[arg(long)]
        game: String,
        file: PathBuf,
        #[arg(long)]
        alt: Option<String>,
        /// 0 = first; default: last.
        #[arg(long)]
        position: Option<usize>,
    },
    /// Keep only these images, in this order.
    Set {
        #[arg(long)]
        game: String,
        assets: Vec<String>,
    },
}

fn check(ctx: &Ctx, g: &games::Game, json_out: bool) -> anyhow::Result<()> {
    // Compared with what an upload would send now.
    let p = rovibe_core::place_build::prepare(&ctx.paths, &ctx.config, g, None)?;
    let mut cfg = ctx.config.clone();
    cfg.sync.check = true;
    let c = drift::run(&ctx.paths, &cfg, g, &p.file)?.context("no check")?;
    if json_out {
        return print_json(&serde_json::to_value(&c)?);
    }
    println!(
        "{}: {}",
        if c.blocked { "BLOCKED" } else { "ok" },
        c.summary
    );
    for f in &c.foreign {
        println!(
            "  v{} saved {}{}",
            f.number,
            f.created.as_deref().unwrap_or("(time unknown)"),
            f.creator
                .map(|u| format!(" by Roblox user {u}"))
                .unwrap_or_default()
        );
    }
    for s in &c.cloud_sessions {
        println!(
            "  Studio on the cloud place {}{}",
            crate::fmt_time(s.opened_at),
            s.holder
                .as_deref()
                .map(|h| format!(" ({h})"))
                .unwrap_or_default()
        );
    }
    for l in c.lost.iter().flatten() {
        println!("  only in the cloud: {}", drift::describe(l));
    }
    for n in &c.notes {
        println!("  ({n})");
    }
    Ok(())
}

fn merge(ctx: &Ctx, g: &games::Game, json_out: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        !rovibe_core::cloud_merge::world_open_in_studio(&ctx.db, g.id),
        "Studio has the world of « {} » open: its next save would undo the merge. Release the studio lock \
         (or close the world) first",
        g.name
    );
    anyhow::ensure!(
        rovibe_core::secrets::get(&ctx.paths, &ctx.config.sync.key)?.is_some(),
        "no `{}` key: merging reads the place's versions (asset: read) and downloads them (legacy-asset: manage)",
        ctx.config.sync.key
    );
    let p = rovibe_core::cloud_merge::pull(&ctx.paths, &ctx.config, &ctx.db, g)?;
    if json_out {
        return print_json(&serde_json::to_value(&p)?);
    }
    let Some(p) = p else {
        println!(
            "« {} »: nothing to bring in, the place on Roblox has no version RoVibe did not make",
            g.name
        );
        return Ok(());
    };
    println!(
        "« {} »: v{} (since RoVibe's v{}) → {}",
        g.name, p.cloud_version, p.base_version, p.summary
    );
    for (path, n) in &p.merged.added {
        println!(
            "  added {path} ({n} instance{})",
            if *n > 1 { "s" } else { "" }
        );
    }
    for (path, props) in &p.merged.changed {
        println!("  changed {path}: {}", props.join(", "));
    }
    for (path, file) in &p.merged.scripts_to_code {
        println!("  script {path} → {}", file.display());
    }
    for c in &p.merged.conflicts {
        println!("  kept the world's: {c}");
    }
    for l in &p.remaining {
        println!("  still only in the cloud: {}", drift::describe(l));
    }
    if let Some(b) = &p.backup {
        println!("  world before: {}", b.display());
    }
    Ok(())
}

fn accept(ctx: &Ctx, g: &games::Game, version: Option<i64>, json_out: bool) -> anyhow::Result<()> {
    let actor = crate::assets_cmd::actor();
    anyhow::ensure!(
        !actor.starts_with("agent:"),
        "only the user can accept the cloud place as it is: tell them (agent_status)"
    );
    let version = match version {
        Some(v) => v,
        None => {
            let place = g.place_id.context("the game has no place id")?;
            let (key, _) = rovibe_core::secrets::get(&ctx.paths, &ctx.config.sync.key)?
                .with_context(|| {
                    format!(
                        "no `{}` key to read the newest version: give --version",
                        ctx.config.sync.key
                    )
                })?;
            drift::list_versions(&key, place)?
                .iter()
                .map(|v| v.number)
                .max()
                .context("Roblox lists no version: give --version")?
        }
    };
    journal::log(
        &ctx.db,
        &actor,
        Some(g.id),
        drift::ACCEPT_ACTION,
        &json!({ "version": version }),
    )?;
    if json_out {
        return print_json(&json!({ "game": g.slug, "accepted": version }));
    }
    println!(
        "« {} »: the place on Roblox as of v{version} is accepted; what only it holds will be erased by the next upload",
        g.name
    );
    Ok(())
}

/// The key's link and state.
fn key(ctx: &Ctx, json_out: bool) -> anyhow::Result<()> {
    let universes: Vec<i64> = games::list_active(&ctx.db, None)?
        .iter()
        .filter_map(|g| g.universe_id)
        .collect();
    let link = cloudkey::link(&universes);
    let report = rovibe_core::secrets::get(&ctx.paths, cloud::KEY)?
        .map(|(k, _)| cloudkey::check(&k))
        .transpose()?;
    if json_out {
        return print_json(&json!({ "link": link, "needs": cloudkey::NEEDS, "key": report }));
    }
    match &report {
        None => println!("no `{}` key yet", cloud::KEY),
        Some(r) => {
            println!(
                "key « {} »: {}",
                r.name,
                if r.works() {
                    "works"
                } else if r.expired {
                    "EXPIRED"
                } else {
                    "DISABLED"
                }
            );
            for (scope, why) in &r.missing {
                println!("  without {scope}: no {why}");
            }
        }
    }
    println!(
        "\nCreate one with the permissions ticked (then `rovibe stats key set agent-cloud`):\n{link}"
    );
    Ok(())
}

fn api_docs(ctx: &Ctx, cmd: &ApiCmd, json_out: bool) -> anyhow::Result<()> {
    let ops = cloudapi::catalogue(&ctx.paths)?;
    match cmd {
        ApiCmd::Find { words, group } if words.is_empty() && group.is_none() => {
            let g = cloudapi::groups(&ops);
            if json_out {
                return print_json(&g);
            }
            for (name, n) in g {
                println!("{n:>4}  {name}");
            }
        }
        ApiCmd::Find { words, group } => {
            let hits = cloudapi::find(&ops, &words.join(" "), group.as_deref(), 20);
            if json_out {
                return print_json(&hits);
            }
            for h in hits {
                println!(
                    "{:<8} {}",
                    format!("{:?}", h.level).to_lowercase(),
                    h.operation
                );
                if h.call != h.operation {
                    println!("         {}", h.call);
                }
                println!("         {}", h.summary);
            }
        }
        ApiCmd::Show { operation } => {
            let v = cloudapi::details(cloudapi::get(&ops, operation)?);
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        ApiCmd::Call { .. } => unreachable!(),
    }
    Ok(())
}

fn game_of(cmd: &CloudCmd) -> &str {
    match cmd {
        CloudCmd::Key | CloudCmd::Api(ApiCmd::Find { .. } | ApiCmd::Show { .. }) => "",
        CloudCmd::Info { game }
        | CloudCmd::Api(ApiCmd::Call { game, .. })
        | CloudCmd::Home(HomeCmd::List { game } | HomeCmd::Set { game, .. })
        | CloudCmd::Luau { game, .. }
        | CloudCmd::Icon { game, .. }
        | CloudCmd::Check { game }
        | CloudCmd::Merge { game }
        | CloudCmd::Accept { game, .. } => game,
        CloudCmd::Events(
            EventsCmd::List { game, .. }
            | EventsCmd::Create { game, .. }
            | EventsCmd::Edit { game, .. }
            | EventsCmd::Delete { game, .. },
        ) => game,
        CloudCmd::Thumbnails(
            ThumbsCmd::List { game } | ThumbsCmd::Add { game, .. } | ThumbsCmd::Set { game, .. },
        ) => game,
    }
}

pub fn cloud_cmd(cmd: CloudCmd, json_out: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match &cmd {
        CloudCmd::Key => return key(&ctx, json_out),
        CloudCmd::Api(a @ (ApiCmd::Find { .. } | ApiCmd::Show { .. })) => {
            return api_docs(&ctx, a, json_out);
        }
        _ => {}
    }
    let g = games::get(&ctx.db, game_of(&cmd))?;
    match cmd {
        CloudCmd::Check { .. } => return check(&ctx, &g, json_out),
        CloudCmd::Merge { .. } => return merge(&ctx, &g, json_out),
        CloudCmd::Accept { version, .. } => return accept(&ctx, &g, version, json_out),
        _ => {}
    }
    let api = Api::new(cloud::key(&ctx.paths)?);
    let (universe, place) = cloud::ids(&g)?;
    let log = |action: &str, detail: serde_json::Value| {
        journal::log(
            &ctx.db,
            &crate::assets_cmd::actor(),
            Some(g.id),
            action,
            &detail,
        )
    };
    let show = |v: &serde_json::Value| -> anyhow::Result<()> {
        if json_out {
            print_json(v)
        } else {
            println!("{}", serde_json::to_string_pretty(v)?);
            Ok(())
        }
    };
    match cmd {
        CloudCmd::Check { .. }
        | CloudCmd::Merge { .. }
        | CloudCmd::Accept { .. }
        | CloudCmd::Key
        | CloudCmd::Api(ApiCmd::Find { .. } | ApiCmd::Show { .. }) => {
            unreachable!()
        }
        CloudCmd::Info { .. } => show(&storepage::overview(&api, universe, place)?),
        CloudCmd::Home(HomeCmd::List { .. }) => show(&json!(storepage::home_list(&api, universe)?)),
        CloudCmd::Home(HomeCmd::Set {
            files,
            keep,
            new_test,
            ..
        }) => {
            let h = storepage::home_set(&api, universe, &files, keep.as_deref(), new_test)?;
            log(
                "cloud.home_thumbnails_set",
                json!({ "files": files, "active": h.active(), "new_test": new_test }),
            )?;
            show(&json!(h))
        }
        CloudCmd::Api(ApiCmd::Call {
            operation,
            params,
            body,
            files,
            yes,
            ..
        }) => {
            let ops = cloudapi::catalogue(&ctx.paths)?;
            let op = cloudapi::get(&ops, &operation)?;
            let change = cloudapi::level(op).0 == cloudapi::Level::Change;
            // An agent's changes go through its tool, where the user is asked.
            anyhow::ensure!(
                !change || !crate::assets_cmd::actor().starts_with("agent:"),
                "{} changes the game: agents call it with the cloud_api_change tool",
                op.id
            );
            anyhow::ensure!(
                !change || yes,
                "{} changes the game on Roblox ({}): add --yes",
                op.id,
                op.summary
            );
            let input = cloudapi::Input {
                params: params.into_iter().map(|(k, v)| (k, json!(v))).collect(),
                body: body
                    .map(|b| serde_json::from_str(&b).context("--body is not JSON"))
                    .transpose()?,
                files: files.into_iter().map(|(k, f)| (k, f.into())).collect(),
            };
            let target = cloudapi::Target { universe, place };
            let owner = || cloud::owner(universe);
            let v = cloudapi::call(&api, op, &target, &owner, &input, yes)?;
            if change {
                log(
                    "cloud.api",
                    json!({
                        "operation": op.id, "call": format!("{} {}", op.method, op.path),
                        "sent": { "params": input.params, "body": input.body, "files": input.files },
                    }),
                )?;
            }
            show(&v)
        }
        CloudCmd::Luau {
            file,
            script,
            place_version,
            timeout,
            ..
        } => {
            let script = match (file, script) {
                (Some(f), _) => std::fs::read_to_string(&f)
                    .with_context(|| format!("cannot read {}", f.display()))?,
                (None, Some(s)) => s,
                (None, None) => anyhow::bail!("give --file or --script"),
            };
            let r = cloud::luau_run(&api, universe, place, place_version, &script, timeout)?;
            log(
                "cloud.luau",
                json!({ "state": r.state, "task": r.task, "error": r.error }),
            )?;
            if json_out {
                return print_json(&r);
            }
            for l in &r.logs {
                println!("{l}");
            }
            println!("-- {} · results: {}", r.state, r.results);
            if let Some(e) = &r.error {
                anyhow::bail!("{e}");
            }
            Ok(())
        }
        CloudCmd::Events(EventsCmd::List { all, .. }) => {
            show(&json!(cloud::events_list(&api, universe, all)?))
        }
        CloudCmd::Events(EventsCmd::Create { fields, .. }) => {
            let images = fields.images.clone();
            let mut input = fields.input();
            cloud::event_ready(&input)?;
            let group = cloud::owner(universe)?.group();
            if !images.is_empty() {
                input.images = cloud::event_images(&api, universe, Some(&images))?;
            }
            let v = cloud::event_create(&api, universe, &input, group)?;
            log("cloud.event_created", json!({ "event": v }))?;
            show(&v)
        }
        CloudCmd::Events(EventsCmd::Edit { id, fields, .. }) => {
            let images = fields.images.clone();
            let mut input = fields.input();
            if !images.is_empty() {
                input.images = cloud::event_images(&api, universe, Some(&images))?;
            }
            let v = cloud::event_update(&api, &id, &input)?;
            log("cloud.event_updated", json!({ "id": id, "event": v }))?;
            show(&v)
        }
        CloudCmd::Events(EventsCmd::Delete { id, .. }) => {
            cloud::event_delete(&api, &id)?;
            log("cloud.event_deleted", json!({ "id": id }))?;
            show(&json!({ "deleted": id }))
        }
        CloudCmd::Thumbnails(ThumbsCmd::List { .. }) => {
            show(&json!(cloud::previews_get(&api, place)?))
        }
        CloudCmd::Thumbnails(ThumbsCmd::Add {
            file,
            alt,
            position,
            ..
        }) => {
            let l = cloud::thumbnail_add(&api, universe, place, &file, alt, position)?;
            log(
                "cloud.thumbnail_added",
                json!({ "file": file, "thumbnails": l }),
            )?;
            show(&json!(l))
        }
        CloudCmd::Thumbnails(ThumbsCmd::Set { assets, .. }) => {
            let current = cloud::previews_get(&api, place)?;
            let mut list = vec![];
            for a in assets {
                let asset = cloud::asset_path(&a)?;
                list.push(
                    current
                        .iter()
                        .find(|c| c.asset == asset)
                        .cloned()
                        .unwrap_or(Preview {
                            asset,
                            alt_text: None,
                        }),
                );
            }
            cloud::previews_set(&api, place, &list)?;
            log("cloud.thumbnails_set", json!({ "thumbnails": list }))?;
            show(&json!(list))
        }
        CloudCmd::Icon { file, asset, .. } => {
            let path = match (file, asset) {
                (Some(f), _) => format!(
                    "assets/{}",
                    cloud::image_upload(&api, &f, "icon", cloud::owner(universe)?)?
                ),
                (None, Some(a)) => cloud::asset_path(&a)?,
                (None, None) => anyhow::bail!("give --file or --asset"),
            };
            cloud::icon_set(&api, place, &path)?;
            log("cloud.icon_set", json!({ "icon": path }))?;
            show(&json!({ "icon": path }))
        }
    }
}
