//! The team: employees (agents that last, learn and report) and the user's preferences, as files of
//! the memory vault, so they read in Obsidian and every change is versioned (vaultgit.rs).
//!
//! ```text
//! _memory/
//!   _toi/PREFERENCES.md        what the user likes, read by every employee
//!   _equipe/<slug>/
//!     PROFIL.md                front matter: name, cli, model, specialty, traits, games, rights,
//!                              learning (auto | ask), hired, cloned_from; body: the user's own words
//!                              on what they expect (agents never change it)
//!     CARNET.md                the playbook: one bullet per lesson, `<!-- c3 · date · source · +2 -0 -->`
//!     OUBLIS.md                lessons the user removed: carnet_add refuses them, the coffee break skips them
//!     MEMORY.md                short index (Claude Code's auto memory points here) + notes/
//!     rapports/                one report per day of work (the pile on the desk, seance.rs)
//!     missions/<date>-<slug>/  MISSION.md, RELAIS.md (handover written before the context is compacted)
//!     archives/                each session word for word (.txt, indexed for memory_recall, not in git)
//!   _equipe/_commun/           auto memory, reports and archives of agents started without an employee
//!   _equipe/.anciens/<slug>/   employees who left (fire), ready to be hired again
//! ```
//!
//! The files are the source of truth; the database only indexes them (memory_note, memory_archive).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::Environment;
use crate::memory::{self, FmValue, FrontMatter, join_note, split_note, today};
use crate::util::slugify;

/// Folder of the team in the vault.
pub const TEAM: &str = "_equipe";
/// Folder of the user's own notes.
pub const YOU: &str = "_toi";
/// Folder for agents started without an employee.
pub const COMMON: &str = "_commun";
/// Folder of employees who left, inside the team folder (hidden: it starts with a dot).
pub const FORMER: &str = ".anciens";
pub const PROFILE_FILE: &str = "PROFIL.md";
pub const PLAYBOOK_FILE: &str = "CARNET.md";
/// Lessons the user removed from the playbook: never learned again (one bullet per lesson).
pub const FORGOTTEN_FILE: &str = "OUBLIS.md";
pub const INDEX_FILE: &str = "MEMORY.md";
pub const PREFERENCES_FILE: &str = "PREFERENCES.md";
/// `learning` values: lessons go into the playbook at once, or wait for the user's yes.
pub const LEARNING: [&str; 2] = ["auto", "ask"];
/// Mission states.
pub const MISSION_STATES: [&str; 3] = ["open", "done", "dropped"];
/// Lines of MEMORY.md Claude Code loads (and so does the briefing of other CLIs).
const INDEX_LINES: usize = 200;
/// Longest archive kept for one session, in bytes of text.
const ARCHIVE_MAX: usize = 4_000_000;

// ---------------------------------------------------------------------------------------------
// Where things are

pub fn team_dir(env: &Environment) -> PathBuf {
    memory::vault(env).join(TEAM)
}

pub fn dir(env: &Environment, slug: &str) -> PathBuf {
    team_dir(env).join(slug)
}

/// The folder of `employee`, or the common one.
pub fn owner_dir(env: &Environment, employee: Option<&str>) -> PathBuf {
    dir(env, employee.unwrap_or(COMMON))
}

pub fn preferences_file(env: &Environment) -> PathBuf {
    memory::vault(env).join(YOU).join(PREFERENCES_FILE)
}

fn fr(lang: &str) -> bool {
    lang.starts_with("fr")
}

/// Creates the user's preferences page when it is missing.
pub fn ensure_preferences(env: &Environment, lang: &str) -> anyhow::Result<PathBuf> {
    let f = preferences_file(env);
    if !f.exists() {
        let mut fm = FrontMatter::default();
        fm.set("kind", FmValue::Scalar("preference".into()));
        let body = if fr(lang) {
            "# Préférences\n\nCe que tu aimes et comment tu veux que l'équipe travaille : tous les employés lisent cette page.\n"
        } else {
            "# Preferences\n\nWhat you like and how you want the team to work: every employee reads this page.\n"
        };
        std::fs::create_dir_all(f.parent().unwrap())?;
        crate::util::write_atomic(&f, join_note(&fm, body).as_bytes())?;
    }
    Ok(f)
}

/// The common folder of agents without an employee (their auto memory, reports and archives).
pub fn ensure_common(env: &Environment) -> anyhow::Result<PathBuf> {
    let d = dir(env, COMMON);
    for sub in ["rapports", "archives"] {
        std::fs::create_dir_all(d.join(sub))?;
    }
    Ok(d)
}

// ---------------------------------------------------------------------------------------------
// Employees

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Profile {
    pub slug: String,
    pub name: String,
    /// `claude` or another agent CLI profile (`codex`, `opencode`, `agy`…).
    pub cli: String,
    /// None (or `auto`): RoVibe picks it from the specialty ([`work_of`]).
    pub model: Option<String>,
    /// Claude Code effort (`low`, `medium`, `high`, `xhigh`); None: RoVibe's pick with an auto model,
    /// Claude's default with a chosen one.
    pub effort: Option<String>,
    /// None: does everything.
    pub specialty: Option<String>,
    pub traits: Vec<String>,
    /// Games they work on (slugs); empty: every game.
    pub games: Vec<String>,
    /// Extra rights the user gave (`publish_saved`, `cloud`…).
    pub rights: Vec<String>,
    /// `auto` or `ask`.
    pub learning: String,
    pub hired: Option<String>,
    /// Books of the library taken back from them (library.rs): they read every other one.
    pub books_off: Vec<String>,
    /// What the user expects from them, in the user's words.
    pub expectation: String,
    /// The employee whose experience they started with (hired as a clone).
    pub cloned_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Employee {
    #[serde(flatten)]
    pub profile: Profile,
    pub dir: PathBuf,
    /// Left the team (in `.anciens`).
    pub former: bool,
    /// Bullets of the playbook, and those waiting for the user's yes.
    pub playbook: usize,
    pub proposed: usize,
    pub unread_reports: usize,
    /// The model and effort their sessions run with.
    pub work: Work,
}

/// What hiring takes.
#[derive(Debug, Clone, Default)]
pub struct Hire {
    pub name: String,
    /// Default: from the name.
    pub slug: Option<String>,
    pub cli: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub specialty: Option<String>,
    pub traits: Vec<String>,
    pub games: Vec<String>,
    pub rights: Vec<String>,
    /// Default `auto`.
    pub learning: Option<String>,
    pub expectation: String,
    /// Start with the experience of this employee (current or former): their playbook, memory
    /// index and notes, and the books they read. Not their reports, missions, archives or look.
    pub clone_from: Option<String>,
}

impl Hire {
    /// A hire that works like `p` (same CLI, model, specialty, character, games, learning), to
    /// clone them. Rights that need the user's say (publish, cloud) are not carried over.
    pub fn like(p: &Profile) -> Hire {
        Hire {
            cli: p.cli.clone(),
            model: p.model.clone(),
            effort: p.effort.clone(),
            specialty: p.specialty.clone(),
            traits: p.traits.clone(),
            games: p.games.clone(),
            rights: p
                .rights
                .iter()
                .filter(|r| !GUARDED_RIGHTS.contains(&r.as_str()))
                .cloned()
                .collect(),
            learning: Some(p.learning.clone()),
            clone_from: Some(p.slug.clone()),
            ..Hire::default()
        }
    }
}

/// Changes to a profile (`None`: unchanged; an empty string or list clears).
#[derive(Debug, Clone, Default)]
pub struct ProfileUpdate {
    pub name: Option<String>,
    pub cli: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub specialty: Option<String>,
    pub traits: Option<Vec<String>>,
    pub games: Option<Vec<String>>,
    pub rights: Option<Vec<String>>,
    pub learning: Option<String>,
    pub expectation: Option<String>,
    pub books_off: Option<Vec<String>>,
}

fn check_slug(slug: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !slug.is_empty()
            && !slug.starts_with(['_', '.'])
            && slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
        "« {slug} » is not a usable employee name (letters, digits and dashes)"
    );
    Ok(())
}

/// Effort levels Claude Code takes (`effortLevel`).
pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];

fn check_effort(e: Option<String>) -> anyhow::Result<Option<String>> {
    match e {
        Some(x) if x == "auto" => Ok(None),
        Some(x) => {
            anyhow::ensure!(
                EFFORTS.contains(&x.as_str()),
                "effort is one of {} (or auto)",
                EFFORTS.join(", ")
            );
            Ok(Some(x))
        }
        None => Ok(None),
    }
}

/// The model and effort an employee's Claude Code sessions run with, and whether RoVibe picked them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Work {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The model comes from the specialty, not from the profile.
    pub auto: bool,
}

/// RoVibe's pick from a specialty, for Claude Code: the strongest model at high effort for anything that
/// creates or judges the game (code, 3D in Blender, maps, VFX, design, tests); Sonnet for well-scoped
/// reading and answering (stats, players' feedback), at high effort for music and sound prompts; Haiku
/// for proofreading. When in doubt: the strong one.
pub fn auto_work(specialty: Option<&str>) -> (&'static str, Option<&'static str>) {
    let words: Vec<String> = specialty
        .unwrap_or_default()
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect();
    let has = |stems: &[&str]| words.iter().any(|w| stems.iter().any(|s| w.starts_with(s)));
    // Anything that creates wins over a reading job named beside it ("stats et code").
    if has(&[
        "code",
        "dev",
        "program",
        "script",
        "gameplay",
        "3d",
        "model",
        "modél",
        "blender",
        "map",
        "level",
        "playtest",
        "build",
        "constru",
        "vfx",
        "effet",
        "anim",
        "ui",
        "interface",
        "design",
        "concep",
        "test",
        "qa",
        "créa",
        "crea",
        "art",
        "graphis",
    ]) {
        return ("opus", Some("high"));
    }
    if has(&[
        "relecture",
        "relire",
        "relecteur",
        "relectrice",
        "proofread",
        "orthograph",
        "typo",
    ]) {
        return ("haiku", None);
    }
    if has(&[
        "musique", "music", "audio", "son", "sons", "sound", "sfx", "bruitage", "compos",
    ]) {
        return ("sonnet", Some("high"));
    }
    if has(&[
        "stat",
        "analytic",
        "chiffre",
        "feedback",
        "avis",
        "retour",
        "support",
        "communaut",
        "community",
        "modérat",
        "moderat",
        "joueur",
        "player",
    ]) {
        return ("sonnet", Some("medium"));
    }
    ("opus", Some("high"))
}

/// How `p` works: the profile's model and effort, or RoVibe's pick from their specialty. Only Claude
/// Code gets a pick (other CLIs name their models differently): None leaves their own default.
pub fn work_of(p: &Profile) -> Work {
    match &p.model {
        Some(m) => Work {
            model: Some(m.clone()),
            effort: p.effort.clone(),
            auto: false,
        },
        None if p.cli == "claude" => {
            let (m, e) = auto_work(p.specialty.as_deref());
            Work {
                model: Some(m.into()),
                effort: p.effort.clone().or(e.map(String::from)),
                auto: true,
            }
        }
        None => Work {
            model: None,
            effort: p.effort.clone(),
            auto: true,
        },
    }
}

fn opt(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn set_opt(fm: &mut FrontMatter, key: &str, v: &Option<String>) {
    match v {
        Some(v) => fm.set(key, FmValue::Scalar(v.clone())),
        None => fm.remove(key),
    }
}

fn profile_text(p: &Profile) -> String {
    let mut fm = FrontMatter::default();
    fm.set("kind", FmValue::Scalar("profile".into()));
    fm.set("name", FmValue::Scalar(p.name.clone()));
    fm.set("cli", FmValue::Scalar(p.cli.clone()));
    set_opt(&mut fm, "model", &p.model);
    set_opt(&mut fm, "effort", &p.effort);
    set_opt(&mut fm, "specialty", &p.specialty);
    fm.set("traits", FmValue::List(p.traits.clone()));
    fm.set("games", FmValue::List(p.games.clone()));
    fm.set("rights", FmValue::List(p.rights.clone()));
    fm.set("learning", FmValue::Scalar(p.learning.clone()));
    set_opt(&mut fm, "hired", &p.hired);
    if !p.books_off.is_empty() {
        fm.set("books_off", FmValue::List(p.books_off.clone()));
    }
    set_opt(&mut fm, "cloned_from", &p.cloned_from);
    join_note(&fm, &format!("{}\n", p.expectation.trim()))
}

/// Reads `PROFIL.md` of the employee in `dir`.
pub fn read_profile(dir: &Path) -> anyhow::Result<Profile> {
    let f = dir.join(PROFILE_FILE);
    let text = std::fs::read_to_string(&f).with_context(|| format!("reading {}", f.display()))?;
    let (fm, body) = split_note(&text);
    let slug = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Profile {
        name: fm.scalar("name").unwrap_or_else(|| slug.clone()),
        slug,
        cli: fm.scalar("cli").unwrap_or_else(|| "claude".into()),
        model: opt(fm.scalar("model")).filter(|m| m != "auto"),
        effort: opt(fm.scalar("effort")).filter(|e| EFFORTS.contains(&e.as_str())),
        specialty: opt(fm.scalar("specialty")),
        traits: fm.list("traits"),
        games: fm.list("games"),
        rights: fm.list("rights"),
        learning: fm
            .scalar("learning")
            .filter(|l| LEARNING.contains(&l.as_str()))
            .unwrap_or_else(|| "auto".into()),
        hired: fm.scalar("hired"),
        books_off: fm.list("books_off"),
        expectation: body.trim().to_string(),
        cloned_from: opt(fm.scalar("cloned_from")),
    })
}

fn employee_at(dir: &Path, former: bool) -> anyhow::Result<Employee> {
    let profile = read_profile(dir)?;
    let bullets = playbook_at(dir).unwrap_or_default();
    let unread = reports_at(dir)
        .unwrap_or_default()
        .iter()
        .filter(|r| !r.read)
        .count();
    Ok(Employee {
        work: work_of(&profile),
        profile,
        dir: dir.to_path_buf(),
        former,
        playbook: bullets.iter().filter(|b| !b.proposed).count(),
        proposed: bullets.iter().filter(|b| b.proposed).count(),
        unread_reports: unread,
    })
}

/// Hires an employee: creates their folder and files.
pub fn hire(env: &Environment, h: &Hire, lang: &str, git: bool) -> anyhow::Result<Employee> {
    let name = h.name.trim();
    anyhow::ensure!(!name.is_empty(), "give the employee a name");
    let slug = h.slug.clone().unwrap_or_else(|| slugify(name));
    check_slug(&slug)?;
    // Not into an empty folder where the vault's disk should be mounted.
    env.ensure_vault()?;
    anyhow::ensure!(
        !h.expectation.trim().is_empty(),
        "say in a sentence what you expect from {name}: it guides them in every session"
    );
    let learning = h.learning.clone().unwrap_or_else(|| "auto".into());
    anyhow::ensure!(
        LEARNING.contains(&learning.as_str()),
        "learning is « auto » or « ask »"
    );
    let d = dir(env, &slug);
    if d.exists() {
        bail!("there is already an employee « {slug} »");
    }
    if team_dir(env).join(FORMER).join(&slug).exists() {
        bail!("« {slug} » worked here before: hire them again with `rovibe team rehire {slug}`");
    }
    let source = match &h.clone_from {
        Some(from) => {
            Some(get(env, from).with_context(|| format!("no employee « {from} » to clone"))?)
        }
        None => None,
    };
    let cli = h.cli.trim();
    let p = Profile {
        slug: slug.clone(),
        name: name.to_string(),
        cli: if cli.is_empty() { "claude" } else { cli }.to_string(),
        model: opt(h.model.clone()).filter(|m| m != "auto"),
        effort: check_effort(opt(h.effort.clone()))?,
        specialty: opt(h.specialty.clone()),
        traits: h.traits.clone(),
        games: h.games.clone(),
        rights: clean_rights(&h.rights)?,
        learning,
        hired: Some(today()),
        books_off: source
            .as_ref()
            .map(|s| s.profile.books_off.clone())
            .unwrap_or_default(),
        expectation: h.expectation.trim().to_string(),
        cloned_from: source.as_ref().map(|s| s.profile.slug.clone()),
    };
    for sub in ["notes", "rapports", "missions", "archives"] {
        std::fs::create_dir_all(d.join(sub))?;
    }
    crate::util::write_atomic(&d.join(PROFILE_FILE), profile_text(&p).as_bytes())?;
    // Their look in the office, at random (a clone gets their own).
    crate::look::write(&d, &crate::look::Look::random())?;
    let (pb, idx) = if fr(lang) {
        (
            format!(
                "# Carnet de {name}\n\nCe que {name} a appris au fil des missions : une consigne par puce. Tu peux en \
                 ajouter, en corriger ou en barrer ; RoVibe garde l'identifiant en fin de ligne.\n\n"
            ),
            format!(
                "# Mémoire de {name}\n\nIndex court, une ligne par souvenir ; le détail est dans notes/.\n"
            ),
        )
    } else {
        (
            format!(
                "# {name}'s playbook\n\nWhat {name} learned along the missions: one rule per bullet. Add, fix or remove \
                 any; RoVibe keeps the id at the end of the line.\n\n"
            ),
            format!("# {name}'s memory\n\nShort index, one line per memory; details in notes/.\n"),
        )
    };
    let mut fm = FrontMatter::default();
    fm.set("kind", FmValue::Scalar("playbook".into()));
    crate::util::write_atomic(&d.join(PLAYBOOK_FILE), join_note(&fm, &pb).as_bytes())?;
    fm.set("kind", FmValue::Scalar("index".into()));
    crate::util::write_atomic(&d.join(INDEX_FILE), join_note(&fm, &idx).as_bytes())?;
    ensure_preferences(env, lang)?;
    let msg = match &source {
        Some(s) => {
            inherit(&s.dir, &d, &s.profile.slug)?;
            format!("Hired {name} ({slug}), cloned from {}", s.profile.slug)
        }
        None => format!("Hired {name} ({slug})"),
    };
    crate::vaultgit::commit_if(git, &memory::vault(env), &msg);
    employee_at(&d, false)
}

/// Copies the experience of the employee in `from` (cloned as `slug`) into the new employee's
/// folder `to`: the lessons of their playbook (not those still waiting for the user's yes), the
/// lines of their memory index and their notes. Reports, missions and archives stay theirs.
fn inherit(from: &Path, to: &Path, slug: &str) -> anyhow::Result<()> {
    let lessons: Vec<Bullet> = playbook_at(from)?
        .into_iter()
        .filter(|b| !b.proposed)
        .map(|b| Bullet {
            source: Some(format!("from {slug}")),
            ..b
        })
        .collect();
    if !lessons.is_empty() {
        edit_playbook(to, |bs| {
            bs.extend(lessons);
            Ok(())
        })?;
    }
    // Memory index: their lines (not their title and intro) under the new one's.
    let theirs = std::fs::read_to_string(from.join(INDEX_FILE)).unwrap_or_default();
    let (_, their_body) = split_note(&theirs);
    let lines: Vec<&str> = their_body
        .lines()
        .filter(|l| l.starts_with("- ") || l.starts_with("* "))
        .collect();
    if !lines.is_empty() {
        let f = to.join(INDEX_FILE);
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        let (fm, body) = split_note(&text);
        let mut body = body.trim_end().to_string();
        body.push_str("\n\n");
        for l in lines {
            body.push_str(l);
            body.push('\n');
        }
        crate::util::write_atomic(&f, join_note(&fm, &body).as_bytes())?;
    }
    let notes = from.join("notes");
    if notes.is_dir() {
        crate::library::copy_dir(&notes, &to.join("notes"))?;
    }
    // What the user made them forget stays forgotten.
    if from.join(FORGOTTEN_FILE).is_file() {
        std::fs::copy(from.join(FORGOTTEN_FILE), to.join(FORGOTTEN_FILE))?;
    }
    Ok(())
}

/// One employee, current or former.
pub fn get(env: &Environment, slug: &str) -> anyhow::Result<Employee> {
    env.ensure_vault()?;
    let d = dir(env, slug);
    if slug != COMMON && d.join(PROFILE_FILE).is_file() {
        return employee_at(&d, false);
    }
    let f = team_dir(env).join(FORMER).join(slug);
    if f.join(PROFILE_FILE).is_file() {
        return employee_at(&f, true);
    }
    bail!("no employee « {slug} » (see `rovibe team list`)")
}

/// A current employee (not one who left).
pub fn current(env: &Environment, slug: &str) -> anyhow::Result<Employee> {
    let e = get(env, slug)?;
    anyhow::ensure!(
        !e.former,
        "{} left the team: hire them again first (`rovibe team rehire {slug}`)",
        e.profile.name
    );
    Ok(e)
}

// ---------------------------------------------------------------------------------------------
// Rights: what an employee may do beyond reading, building and remembering. A right lets them use
// its RoVibe tools without asking; without it, `studio` and `assets` tools still ask the user (as for
// any agent) while `publish` and `cloud` are refused.

/// Each right, and the RoVibe tools (`mcp__rovibe__…`) it covers.
pub const RIGHTS: [(&str, &[&str]); 4] = [
    (
        "studio",
        &[
            "lock_acquire",
            "lock_renew",
            "lock_release",
            "studio_switch",
            "video_shoot",
        ],
    ),
    (
        "assets",
        &[
            "assets_register",
            "assets_link_to_game",
            "assets_mark_uploaded",
            "assets_override",
        ],
    ),
    ("publish", &["publish_saved"]),
    (
        "cloud",
        &[
            "cloud_luau_run",
            "cloud_events_list",
            "cloud_event_save",
            "cloud_event_delete",
            "cloud_thumbnails_list",
            "cloud_thumbnail_add",
            "cloud_thumbnails_set",
            "cloud_icon_set",
            "cloud_overview",
            "cloud_home_thumbnails",
            "cloud_home_thumbnails_set",
            "cloud_api_read",
        ],
    ),
];

/// Tools a right opens but that ask the user every time, right or not: [`crate::cloudapi`] can change
/// prices, texts or running servers with one call.
pub const ALWAYS_ASKED: [(&str, &str); 1] = [("cloud", "cloud_api_change")];

/// Rights refused (not just asked for) to an employee who does not have them.
pub const GUARDED_RIGHTS: [&str; 2] = ["publish", "cloud"];

/// A right by its name (`publish_saved` is `publish`).
pub fn right_name(r: &str) -> Option<&'static str> {
    let r = r.trim().to_lowercase();
    let r = if r == "publish_saved" {
        "publish".to_string()
    } else {
        r
    };
    RIGHTS.iter().map(|(n, _)| *n).find(|n| *n == r)
}

fn clean_rights(rights: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for r in rights.iter().filter(|r| !r.trim().is_empty()) {
        let n = right_name(r).with_context(|| {
            format!(
                "unknown right « {r} »: {}",
                RIGHTS
                    .iter()
                    .map(|(n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        if !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    Ok(out)
}

impl Profile {
    pub fn has_right(&self, right: &str) -> bool {
        self.rights.iter().any(|r| right_name(r) == Some(right))
    }

    /// Claude Code permission rules for this employee: RoVibe tools allowed without asking, and
    /// those refused.
    pub fn permission_rules(&self) -> (Vec<String>, Vec<String>) {
        let (mut allow, mut deny) = (vec![], vec![]);
        for (name, tools) in RIGHTS {
            let rules = tools.iter().map(|t| format!("mcp__rovibe__{t}"));
            if self.has_right(name) {
                allow.extend(rules);
            } else if GUARDED_RIGHTS.contains(&name) {
                deny.extend(rules);
                deny.extend(
                    ALWAYS_ASKED
                        .iter()
                        .filter(|(right, _)| *right == name)
                        .map(|(_, t)| format!("mcp__rovibe__{t}")),
                );
            }
        }
        (allow, deny)
    }
}

/// For the MCP server: refuses a guarded right to the employee of this session (`ROVIBE_EMPLOYEE`)
/// when they do not have it. Agents that are not employees are not concerned.
pub fn check_right(cfg: &crate::config::Config, right: &str) -> Result<(), String> {
    check_right_of(
        cfg,
        std::env::var("ROVIBE_EMPLOYEE")
            .ok()
            .filter(|s| !s.is_empty())
            .as_deref(),
        right,
    )
}

fn check_right_of(
    cfg: &crate::config::Config,
    employee: Option<&str>,
    right: &str,
) -> Result<(), String> {
    let Some(slug) = employee else {
        return Ok(());
    };
    let e = cfg
        .environments
        .iter()
        .find_map(|env| get(env, slug).ok())
        .ok_or_else(|| format!("employee « {slug} » not found"))?;
    if e.former || !e.profile.has_right(right) {
        return Err(format!(
            "{} does not have the « {right} » right: ask the user (they give it in the employee's profile, \
             or with `rovibe team edit {slug} --right {right}`)",
            e.profile.name
        ));
    }
    Ok(())
}

/// The team, by hiring date; with `former`, those who left too.
/// Whether this employee belongs to the game's team: they list it, or list no game (hired before
/// teams were per game: they work on every game until given one). No game: everyone.
pub fn works_on(p: &Profile, game: Option<&str>) -> bool {
    match game {
        None => true,
        Some(g) => p.games.is_empty() || p.games.iter().any(|x| x == g),
    }
}

pub fn list(env: &Environment, former: bool) -> anyhow::Result<Vec<Employee>> {
    // No vault (its disk is not mounted): say so, rather than show a team with nobody in it.
    env.ensure_vault()?;
    let mut out = vec![];
    let mut scan = |root: PathBuf, is_former: bool| {
        let Ok(rd) = std::fs::read_dir(&root) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(['_', '.']) || !e.path().join(PROFILE_FILE).is_file() {
                continue;
            }
            if let Ok(emp) = employee_at(&e.path(), is_former) {
                out.push(emp);
            }
        }
    };
    scan(team_dir(env), false);
    if former {
        scan(team_dir(env).join(FORMER), true);
    }
    out.sort_by(|a, b| {
        (a.former, &a.profile.hired, &a.profile.slug).cmp(&(
            b.former,
            &b.profile.hired,
            &b.profile.slug,
        ))
    });
    Ok(out)
}

/// Changes a profile (the user's action: agents cannot change their profile).
pub fn update_profile(
    env: &Environment,
    slug: &str,
    u: &ProfileUpdate,
    git: bool,
) -> anyhow::Result<Employee> {
    let e = current(env, slug)?;
    let mut p = e.profile.clone();
    if let Some(n) = opt(u.name.clone()) {
        p.name = n;
    }
    if let Some(c) = opt(u.cli.clone()) {
        p.cli = c;
    }
    if let Some(m) = &u.model {
        p.model = opt(Some(m.clone())).filter(|m| m != "auto");
    }
    if let Some(x) = &u.effort {
        p.effort = check_effort(opt(Some(x.clone())))?;
    }
    if let Some(s) = &u.specialty {
        p.specialty = opt(Some(s.clone()));
    }
    if let Some(t) = &u.traits {
        p.traits = t.clone();
    }
    if let Some(g) = &u.games {
        p.games = g.clone();
    }
    if let Some(r) = &u.rights {
        p.rights = clean_rights(r)?;
    }
    if let Some(l) = &u.learning {
        anyhow::ensure!(
            LEARNING.contains(&l.as_str()),
            "learning is « auto » or « ask »"
        );
        p.learning = l.clone();
    }
    if let Some(x) = opt(u.expectation.clone()) {
        p.expectation = x;
    }
    if let Some(b) = &u.books_off {
        let mut b = b.clone();
        b.sort();
        b.dedup();
        p.books_off = b;
    }
    crate::util::write_atomic(&e.dir.join(PROFILE_FILE), profile_text(&p).as_bytes())?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("Profile of {} changed", p.name),
    );
    employee_at(&e.dir, false)
}

/// Lends `book` to an employee (`on`) or takes it back: every book is lent unless taken back.
pub fn lend(
    env: &Environment,
    slug: &str,
    book: &str,
    on: bool,
    git: bool,
) -> anyhow::Result<Employee> {
    let e = current(env, slug)?;
    let mut off = e.profile.books_off.clone();
    off.retain(|b| b != book);
    if !on {
        off.push(book.to_string());
    }
    update_profile(
        env,
        slug,
        &ProfileUpdate {
            books_off: Some(off),
            ..ProfileUpdate::default()
        },
        git,
    )
}

/// Moves an employee to `.anciens/` (nothing is deleted; `rehire` brings them back with everything
/// they learned).
pub fn fire(env: &Environment, slug: &str, git: bool) -> anyhow::Result<Employee> {
    let e = current(env, slug)?;
    let to = team_dir(env).join(FORMER).join(slug);
    anyhow::ensure!(
        !to.exists(),
        "{} is already among former employees",
        to.display()
    );
    std::fs::create_dir_all(to.parent().unwrap())?;
    std::fs::rename(&e.dir, &to)?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("{} left the team", e.profile.name),
    );
    employee_at(&to, true)
}

pub fn rehire(env: &Environment, slug: &str, git: bool) -> anyhow::Result<Employee> {
    let from = team_dir(env).join(FORMER).join(slug);
    anyhow::ensure!(
        from.join(PROFILE_FILE).is_file(),
        "« {slug} » is not a former employee"
    );
    let to = dir(env, slug);
    anyhow::ensure!(!to.exists(), "there is already an employee « {slug} »");
    std::fs::rename(&from, &to)?;
    let e = employee_at(&to, false)?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("{} is back", e.profile.name),
    );
    Ok(e)
}

// ---------------------------------------------------------------------------------------------
// Playbook (CARNET.md): lessons added, fixed or removed one bullet at a time, never rewritten whole
// (whole rewrites lose details along the way).

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Bullet {
    /// `c<n>`.
    pub id: String,
    pub text: String,
    pub date: Option<String>,
    /// Where it comes from: `user`, `session <id>`, `coffee break`…
    pub source: Option<String>,
    pub useful: i64,
    pub harmful: i64,
    /// Waits for the user's yes (`learning: ask`).
    pub proposed: bool,
}

impl Bullet {
    fn line(&self) -> String {
        let mut meta = vec![self.id.clone()];
        meta.push(self.date.clone().unwrap_or_else(today));
        if let Some(s) = &self.source {
            meta.push(s.replace("-->", "").replace('·', "-"));
        }
        meta.push(format!("+{} -{}", self.useful, self.harmful));
        if self.proposed {
            meta.push("proposed".into());
        }
        format!("- {} <!-- {} -->", one_line(&self.text), meta.join(" · "))
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A top-level bullet of the playbook, with or without RoVibe's comment.
fn parse_bullet(line: &str) -> Option<Bullet> {
    let rest = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))?;
    let rest = rest.trim_end();
    let mut b = Bullet::default();
    let text = match (rest.rfind("<!--"), rest.ends_with("-->")) {
        (Some(a), true) => {
            let meta = &rest[a + 4..rest.len() - 3];
            for (i, part) in meta.split('·').map(str::trim).enumerate() {
                if i == 0 && part.starts_with('c') && part[1..].chars().all(|c| c.is_ascii_digit())
                {
                    b.id = part.to_string();
                } else if part.len() == 10 && part.as_bytes()[4] == b'-' {
                    b.date = Some(part.to_string());
                } else if part == "proposed" {
                    b.proposed = true;
                } else if let Some((u, h)) = part.strip_prefix('+').and_then(|x| x.split_once(" -"))
                {
                    b.useful = u.trim().parse().unwrap_or(0);
                    b.harmful = h.trim().parse().unwrap_or(0);
                } else if !part.is_empty() {
                    b.source = Some(part.to_string());
                }
            }
            rest[..a].trim()
        }
        _ => rest.trim(),
    };
    if text.is_empty() || text.starts_with("~~") {
        return None;
    }
    b.text = text.to_string();
    Some(b)
}

fn playbook_at(dir: &Path) -> anyhow::Result<Vec<Bullet>> {
    let text = std::fs::read_to_string(dir.join(PLAYBOOK_FILE)).unwrap_or_default();
    let (_, body) = split_note(&text);
    Ok(body.lines().filter_map(parse_bullet).collect())
}

/// The playbook of a current employee.
pub fn playbook(env: &Environment, slug: &str) -> anyhow::Result<Vec<Bullet>> {
    playbook_at(&current(env, slug)?.dir)
}

/// Rewrites the playbook with `f` applied to its bullets (by id), giving ids to bullets the user
/// typed without one. Bullets keep their line (changed ones are rewritten there, removed ones
/// disappear), new ones go at the end; lines that are not bullets stay as they are.
fn edit_playbook(
    dir: &Path,
    f: impl FnOnce(&mut Vec<Bullet>) -> anyhow::Result<()>,
) -> anyhow::Result<Vec<Bullet>> {
    let file = dir.join(PLAYBOOK_FILE);
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let (fm, body) = split_note(&text);
    let parsed: Vec<Option<Bullet>> = body.lines().map(parse_bullet).collect();
    let mut next = parsed
        .iter()
        .flatten()
        .filter_map(|b| b.id.get(1..)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    // The id each line holds (None: not a bullet).
    let mut line_ids: Vec<Option<String>> = vec![];
    let mut bullets: Vec<Bullet> = vec![];
    for b in parsed {
        match b {
            Some(mut b) => {
                if b.id.is_empty() {
                    next += 1;
                    b.id = format!("c{next}");
                    b.source.get_or_insert_with(|| "user".into());
                }
                line_ids.push(Some(b.id.clone()));
                bullets.push(b);
            }
            None => line_ids.push(None),
        }
    }
    f(&mut bullets)?;
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    for (line, id) in body.lines().zip(&line_ids) {
        match id {
            Some(id) => {
                if let Some(b) = bullets.iter().find(|b| &b.id == id) {
                    out.push_str(&b.line());
                    out.push('\n');
                    seen.insert(id.clone());
                }
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    let new: Vec<&Bullet> = bullets.iter().filter(|b| !seen.contains(&b.id)).collect();
    if !new.is_empty() {
        while out.ends_with("\n\n") {
            out.pop();
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        for b in new {
            out.push_str(&b.line());
            out.push('\n');
        }
    }
    crate::util::write_atomic(&file, join_note(&fm, &out).as_bytes())?;
    Ok(bullets)
}

/// What a playbook change returns.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlaybookChange {
    pub bullet: Bullet,
    /// Bullets in force now.
    pub count: usize,
    /// More than `[memory] carnet_max`: the next weekly tidy condenses it.
    pub over_limit: bool,
}

fn change(
    env: &Environment,
    slug: &str,
    git: bool,
    max: usize,
    message: impl Fn(&Bullet) -> String,
    f: impl FnOnce(&mut Vec<Bullet>) -> anyhow::Result<String>,
) -> anyhow::Result<PlaybookChange> {
    let e = current(env, slug)?;
    let mut id = String::new();
    let bullets = edit_playbook(&e.dir, |b| {
        id = f(b)?;
        Ok(())
    })?;
    let bullet = bullets
        .iter()
        .find(|b| b.id == id)
        .cloned()
        .unwrap_or(Bullet {
            id: id.clone(),
            ..Bullet::default()
        });
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("{}: {}", e.profile.name, message(&bullet)),
    );
    let count = bullets.iter().filter(|b| !b.proposed).count();
    Ok(PlaybookChange {
        bullet,
        count,
        over_limit: count > max,
    })
}

/// Adds a lesson. With `learning: ask`, a lesson that does not come from the user waits for their yes.
pub fn playbook_add(
    env: &Environment,
    slug: &str,
    text: &str,
    source: &str,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    let text = one_line(text);
    anyhow::ensure!(!text.is_empty(), "the lesson is empty");
    anyhow::ensure!(
        text.chars().count() <= 400,
        "one short rule per bullet (400 characters at most)"
    );
    let dir = current(env, slug)?.dir;
    if source == "user" {
        // Taught again by the user: no longer forgotten.
        drop_forgotten(&dir, &text)?;
    } else if forgotten_at(&dir).iter().any(|f| same_lesson(f, &text)) {
        bail!(
            "the user removed this lesson from the playbook: do not learn it again (it is in {FORGOTTEN_FILE})"
        );
    }
    let ask = read_profile(&dir)?.learning == "ask" && source != "user";
    change(
        env,
        slug,
        git,
        max,
        |b| format!("learned {} « {} »", b.id, b.text),
        |bs| {
            if let Some(same) = bs.iter().find(|b| b.text.eq_ignore_ascii_case(&text)) {
                return Ok(same.id.clone());
            }
            let n = bs
                .iter()
                .filter_map(|b| b.id.get(1..)?.parse::<u32>().ok())
                .max()
                .unwrap_or(0)
                + 1;
            let id = format!("c{n}");
            bs.push(Bullet {
                id: id.clone(),
                text: text.clone(),
                date: Some(today()),
                source: Some(source.to_string()),
                useful: 0,
                harmful: 0,
                proposed: ask,
            });
            Ok(id)
        },
    )
}

fn find_bullet<'a>(bs: &'a mut [Bullet], id: &str) -> anyhow::Result<&'a mut Bullet> {
    let id = id.trim().trim_start_matches('[').trim_end_matches(']');
    bs.iter_mut()
        .find(|b| b.id == id)
        .with_context(|| format!("no bullet « {id} » in the playbook"))
}

pub fn playbook_edit(
    env: &Environment,
    slug: &str,
    id: &str,
    text: &str,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    let text = one_line(text);
    anyhow::ensure!(!text.is_empty(), "the lesson is empty");
    change(
        env,
        slug,
        git,
        max,
        |b| format!("fixed {} « {} »", b.id, b.text),
        |bs| {
            let b = find_bullet(bs, id)?;
            b.text = text.clone();
            b.date = Some(today());
            Ok(b.id.clone())
        },
    )
}

pub fn playbook_remove(
    env: &Environment,
    slug: &str,
    id: &str,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    let mut removed = Bullet::default();
    let r = change(
        env,
        slug,
        git,
        max,
        |b| format!("dropped {}", b.id),
        |bs| {
            let b = find_bullet(bs, id)?.clone();
            bs.retain(|x| x.id != b.id);
            removed = b.clone();
            Ok(b.id)
        },
    )?;
    Ok(PlaybookChange {
        bullet: removed,
        ..r
    })
}

/// Counts that a lesson helped (`useful`) or misled (`!useful`).
pub fn playbook_vote(
    env: &Environment,
    slug: &str,
    id: &str,
    useful: bool,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    change(
        env,
        slug,
        git,
        max,
        |b| format!("{} {}", if useful { "+1 on" } else { "-1 on" }, b.id),
        |bs| {
            let b = find_bullet(bs, id)?;
            if useful {
                b.useful += 1;
            } else {
                b.harmful += 1;
            }
            Ok(b.id.clone())
        },
    )
}

/// The user's yes to a proposed lesson.
pub fn playbook_accept(
    env: &Environment,
    slug: &str,
    id: &str,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    change(
        env,
        slug,
        git,
        max,
        |b| format!("accepted {} « {} »", b.id, b.text),
        |bs| {
            let b = find_bullet(bs, id)?;
            b.proposed = false;
            Ok(b.id.clone())
        },
    )
}

/// Two lessons that say the same words (case, spaces and final punctuation aside).
fn same_lesson(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        one_line(s)
            .trim_end_matches(['.', '!', ';', ' '])
            .to_lowercase()
    };
    norm(a) == norm(b)
}

fn forgotten_at(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join(FORGOTTEN_FILE)).unwrap_or_default();
    let (_, body) = split_note(&text);
    body.lines()
        .filter_map(|l| l.strip_prefix("- "))
        .map(|l| match l.rfind("<!--") {
            Some(a) if l.trim_end().ends_with("-->") => l[..a].trim().to_string(),
            _ => l.trim().to_string(),
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// Lessons the user removed with [`playbook_forget`], oldest first.
pub fn forgotten(env: &Environment, slug: &str) -> anyhow::Result<Vec<String>> {
    Ok(forgotten_at(&current(env, slug)?.dir))
}

/// Takes a lesson out of the forgotten list (`true` when it was there).
fn drop_forgotten(dir: &Path, text: &str) -> anyhow::Result<bool> {
    let file = dir.join(FORGOTTEN_FILE);
    let Ok(old) = std::fs::read_to_string(&file) else {
        return Ok(false);
    };
    let (fm, body) = split_note(&old);
    let mut found = false;
    let mut out = String::new();
    for line in body.lines() {
        let lesson = line.strip_prefix("- ").map(|l| match l.rfind("<!--") {
            Some(a) => l[..a].trim(),
            None => l.trim(),
        });
        if !found && lesson.is_some_and(|l| same_lesson(l, text)) {
            found = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if found {
        crate::util::write_atomic(&file, join_note(&fm, &out).as_bytes())?;
    }
    Ok(found)
}

/// The user removes a lesson for good: it leaves the playbook and goes to OUBLIS.md, so neither the
/// employee nor their coffee break learns it again (carnet_add refuses it).
pub fn playbook_forget(
    env: &Environment,
    slug: &str,
    id: &str,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    let e = current(env, slug)?;
    let want = id.trim().trim_start_matches('[').trim_end_matches(']');
    let b = playbook_at(&e.dir)?
        .into_iter()
        .find(|b| b.id == want)
        .with_context(|| format!("no bullet « {want} » in the playbook"))?;
    let file = e.dir.join(FORGOTTEN_FILE);
    if !forgotten_at(&e.dir).iter().any(|f| same_lesson(f, &b.text)) {
        let old = std::fs::read_to_string(&file).unwrap_or_else(|_| {
            let mut fm = FrontMatter::default();
            fm.set("kind", FmValue::Scalar("forgotten".into()));
            join_note(
                &fm,
                &format!(
                    "# {name} — forgotten\n\nLessons the user removed from the playbook: never learn them again. \
                     Remove a line to allow it.\n\n",
                    name = e.profile.name
                ),
            )
        });
        let mut new = old;
        if !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str(&format!("- {} <!-- {} -->\n", one_line(&b.text), today()));
        crate::util::write_atomic(&file, new.as_bytes())?;
    }
    let mut r = playbook_remove(env, slug, &b.id, false, max)?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("{}: forgot {} « {} »", e.profile.name, b.id, b.text),
    );
    r.bullet = b;
    Ok(r)
}

/// The user allows a forgotten lesson again: back in the playbook, as theirs.
pub fn playbook_unforget(
    env: &Environment,
    slug: &str,
    text: &str,
    git: bool,
    max: usize,
) -> anyhow::Result<PlaybookChange> {
    let e = current(env, slug)?;
    anyhow::ensure!(
        drop_forgotten(&e.dir, text)?,
        "« {} » is not among the forgotten lessons",
        one_line(text)
    );
    playbook_add(env, slug, text, "user", git, max)
}

// ---------------------------------------------------------------------------------------------
// Reports (rapports/): one per day of work, `<day>-seance.md`, written by a small model from the
// conversations (seance.rs). Older RoVibe versions also copied each last answer here, and the summaries of the
// coffee breaks: those files stay, but they are not reports any more.

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReportRef {
    /// File name in `rapports/`.
    pub file: String,
    pub title: String,
    /// The day it is about (`2026-12-27`), and when the work started and ended (`14:05`).
    pub day: String,
    pub from: Option<String>,
    pub to: Option<String>,
    /// The games' names.
    pub about: Vec<String>,
    pub read: bool,
}

/// What a report says.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// The day it is about: writing it again replaces that day's report.
    pub day: String,
    pub title: String,
    /// The game's slug, when it is about one.
    pub game: Option<String>,
    /// The names of the games it is about.
    pub about: Vec<String>,
    /// When the work started and ended (`14:05`).
    pub from: String,
    pub to: String,
    pub body: String,
}

const REPORT_SUFFIX: &str = "-seance.md";

fn short(key: &str) -> String {
    let k: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(12)
        .collect();
    if k.is_empty() { "report".into() } else { k }
}

fn find_by_suffix(dir: &Path, suffix: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(suffix))
        })
}

/// Writes (or replaces) the report of the day `r.day` in `owner`'s pile, unread.
pub fn write_report(owner: &Path, r: &Report) -> anyhow::Result<PathBuf> {
    let d = owner.join("rapports");
    std::fs::create_dir_all(&d)?;
    let file = d.join(format!("{}{REPORT_SUFFIX}", r.day));
    let mut fm = FrontMatter::default();
    fm.set("kind", FmValue::Scalar("report".into()));
    fm.set("title", FmValue::Scalar(one_line(&r.title)));
    set_opt(&mut fm, "game", &r.game);
    if !r.about.is_empty() {
        fm.set("about", FmValue::List(r.about.clone()));
    }
    fm.set("from", FmValue::Scalar(r.from.clone()));
    fm.set("to", FmValue::Scalar(r.to.clone()));
    fm.set("updated", FmValue::Scalar(today()));
    fm.set("read", FmValue::Scalar("false".into()));
    let body = format!("{}\n", r.body.trim());
    crate::util::write_atomic(&file, join_note(&fm, &body).as_bytes())?;
    Ok(file)
}

fn reports_at(owner: &Path) -> anyhow::Result<Vec<ReportRef>> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(owner.join("rapports")) else {
        return Ok(out);
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(day) = name.strip_suffix(REPORT_SUFFIX) else {
            continue;
        };
        let text = std::fs::read_to_string(e.path()).unwrap_or_default();
        let (fm, _) = split_note(&text);
        out.push(ReportRef {
            title: fm.scalar("title").unwrap_or_else(|| day.to_string()),
            day: day.to_string(),
            from: fm.scalar("from"),
            to: fm.scalar("to"),
            about: fm.list("about"),
            read: fm.scalar("read").as_deref() == Some("true"),
            file: name,
        });
    }
    out.sort_by(|a, b| b.file.cmp(&a.file));
    Ok(out)
}

/// Reports of an employee, newest first.
pub fn reports(env: &Environment, slug: &str) -> anyhow::Result<Vec<ReportRef>> {
    let d = if slug == COMMON {
        dir(env, COMMON)
    } else {
        get(env, slug)?.dir
    };
    reports_at(&d)
}

pub fn mark_report_read(
    env: &Environment,
    slug: &str,
    file: &str,
    read: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !file.contains('/') && file.ends_with(".md"),
        "« {file} » is not a report file"
    );
    let d = if slug == COMMON {
        dir(env, COMMON)
    } else {
        get(env, slug)?.dir
    };
    let f = d.join("rapports").join(file);
    let text = std::fs::read_to_string(&f).with_context(|| format!("no report « {file} »"))?;
    let (mut fm, body) = split_note(&text);
    fm.set("read", FmValue::Scalar(read.to_string()));
    crate::util::write_atomic(&f, join_note(&fm, &body).as_bytes())?;
    Ok(())
}

/// The text of a report (without its front matter).
pub fn read_report(env: &Environment, slug: &str, file: &str) -> anyhow::Result<String> {
    anyhow::ensure!(
        !file.contains('/') && file.ends_with(".md"),
        "« {file} » is not a report file"
    );
    let d = if slug == COMMON {
        dir(env, COMMON)
    } else {
        get(env, slug)?.dir
    };
    let text = std::fs::read_to_string(d.join("rapports").join(file))
        .with_context(|| format!("no report « {file} »"))?;
    Ok(split_note(&text).1)
}

// ---------------------------------------------------------------------------------------------
// Missions (missions/<date>-<slug>/): what was asked, when it is done, and the handover note.

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Mission {
    /// Folder name: `<date>-<slug>`.
    pub id: String,
    pub title: String,
    pub game: Option<String>,
    pub state: String,
    pub done_when: Option<String>,
    /// What must pass before the work is done (checks.rs); empty: `[checks] default`.
    pub checks: Vec<String>,
    pub created: Option<String>,
    pub instruction: String,
    pub has_relay: bool,
}

#[derive(Debug, Clone, Default)]
pub struct NewMission {
    pub title: String,
    pub game: Option<String>,
    pub instruction: String,
    pub done_when: Option<String>,
    /// Checks the work must pass (checks.rs); empty: `[checks] default`.
    pub checks: Vec<String>,
}

fn mission_at(d: &Path) -> anyhow::Result<Mission> {
    let text = std::fs::read_to_string(d.join("MISSION.md"))?;
    let (fm, body) = split_note(&text);
    let id = d
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Mission {
        title: fm.scalar("title").unwrap_or_else(|| id.clone()),
        id,
        game: fm.scalar("game"),
        state: fm.scalar("state").unwrap_or_else(|| "open".into()),
        done_when: fm.scalar("done_when"),
        checks: fm.list("checks"),
        created: fm.scalar("created"),
        instruction: body.trim().to_string(),
        has_relay: d.join("RELAIS.md").is_file(),
    })
}

/// The folder of a current employee's mission (`missions/<id>`).
pub fn mission_dir(env: &Environment, slug: &str, id: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        !id.is_empty() && !id.contains(['/', '.']),
        "« {id} » is not a mission id"
    );
    let d = current(env, slug)?.dir.join("missions").join(id);
    anyhow::ensure!(d.join("MISSION.md").is_file(), "no mission « {id} »");
    Ok(d)
}

pub fn create_mission(
    env: &Environment,
    slug: &str,
    m: &NewMission,
    git: bool,
) -> anyhow::Result<Mission> {
    let e = current(env, slug)?;
    anyhow::ensure!(
        !m.instruction.trim().is_empty(),
        "the mission has no instruction"
    );
    let title = if m.title.trim().is_empty() {
        one_line(&m.instruction).chars().take(60).collect()
    } else {
        one_line(&m.title)
    };
    let base = format!(
        "{}-{}",
        today(),
        slugify(&title).chars().take(40).collect::<String>()
    );
    let root = e.dir.join("missions");
    let mut id = base.clone();
    let mut n = 1;
    while root.join(&id).exists() {
        n += 1;
        id = format!("{base}-{n}");
    }
    let d = root.join(&id);
    std::fs::create_dir_all(&d)?;
    let mut fm = FrontMatter::default();
    fm.set("kind", FmValue::Scalar("mission".into()));
    fm.set("title", FmValue::Scalar(title.clone()));
    set_opt(&mut fm, "game", &m.game);
    fm.set("state", FmValue::Scalar("open".into()));
    set_opt(&mut fm, "done_when", &opt(m.done_when.clone()));
    if !m.checks.is_empty() {
        fm.set("checks", FmValue::List(m.checks.clone()));
    }
    fm.set("created", FmValue::Scalar(today()));
    crate::util::write_atomic(
        &d.join("MISSION.md"),
        join_note(&fm, &format!("{}\n", m.instruction.trim())).as_bytes(),
    )?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("Mission for {}: {title}", e.profile.name),
    );
    mission_at(&d)
}

/// Missions of an employee, newest first.
pub fn missions(env: &Environment, slug: &str) -> anyhow::Result<Vec<Mission>> {
    let root = get(env, slug)?.dir.join("missions");
    let mut out: Vec<Mission> = std::fs::read_dir(&root)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| mission_at(&e.path()).ok())
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(out)
}

pub fn set_mission_state(
    env: &Environment,
    slug: &str,
    id: &str,
    state: &str,
    git: bool,
) -> anyhow::Result<Mission> {
    anyhow::ensure!(
        MISSION_STATES.contains(&state),
        "a mission is {}",
        MISSION_STATES.join(", ")
    );
    let d = mission_dir(env, slug, id)?;
    let f = d.join("MISSION.md");
    let (mut fm, body) = split_note(&std::fs::read_to_string(&f)?);
    fm.set("state", FmValue::Scalar(state.into()));
    crate::util::write_atomic(&f, join_note(&fm, &body).as_bytes())?;
    crate::vaultgit::commit_if(git, &memory::vault(env), &format!("Mission {id}: {state}"));
    mission_at(&d)
}

/// Adds the user's note to a mission sent back (under a dated « Feedback » heading), so the next session
/// reads it with the mission.
pub fn add_mission_feedback(
    env: &Environment,
    slug: &str,
    id: &str,
    note: &str,
    git: bool,
) -> anyhow::Result<Mission> {
    let d = mission_dir(env, slug, id)?;
    let f = d.join("MISSION.md");
    let (fm, body) = split_note(&std::fs::read_to_string(&f)?);
    let body = format!(
        "{}\n\n## Feedback ({})\n\n{}\n",
        body.trim_end(),
        today(),
        note.trim()
    );
    crate::util::write_atomic(&f, join_note(&fm, &body).as_bytes())?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("Mission {id}: sent back"),
    );
    mission_at(&d)
}

/// The handover note of a mission (written before the context is compacted, read by the fresh
/// session that takes over).
pub fn write_relay(
    env: &Environment,
    slug: &str,
    id: &str,
    text: &str,
    git: bool,
) -> anyhow::Result<PathBuf> {
    let d = mission_dir(env, slug, id)?;
    let mut fm = FrontMatter::default();
    fm.set("kind", FmValue::Scalar("relay".into()));
    fm.set("updated", FmValue::Scalar(today()));
    let f = d.join("RELAIS.md");
    crate::util::write_atomic(&f, join_note(&fm, &format!("{}\n", text.trim())).as_bytes())?;
    crate::vaultgit::commit_if(
        git,
        &memory::vault(env),
        &format!("Handover note for mission {id}"),
    );
    Ok(f)
}

pub fn read_relay(env: &Environment, slug: &str, id: &str) -> anyhow::Result<Option<String>> {
    let f = mission_dir(env, slug, id)?.join("RELAIS.md");
    Ok(std::fs::read_to_string(f)
        .ok()
        .map(|t| split_note(&t).1.trim().to_string()))
}

/// One mission of a current employee.
pub fn mission(env: &Environment, slug: &str, id: &str) -> anyhow::Result<Mission> {
    mission_at(&mission_dir(env, slug, id)?)
}

/// The first message of a fresh session that goes on with a mission (the mission and its handover
/// note come in the briefing).
pub fn continue_prompt(title: &str) -> String {
    format!(
        "Go on with your mission « {} »: it is in your briefing with its handover note (RELAIS.md). Say in one \
         sentence where it stands, then continue.",
        one_line(title)
    )
}

/// Longest handover note put in a briefing.
const RELAY_BRIEF_MAX: usize = 6000;

/// The mission part of a session's briefing: what to do and, when a session already worked on it, its
/// handover note.
pub fn mission_briefing(env: &Environment, slug: &str, id: &str) -> Option<String> {
    let d = mission_dir(env, slug, id).ok()?;
    let m = mission_at(&d).ok()?;
    let mut out = format!(
        "## Your mission: {} ({})\n\n{}\n",
        m.title,
        d.join("MISSION.md").display(),
        m.instruction
    );
    if let Some(w) = &m.done_when {
        out.push_str(&format!("\nDone when: {w}\n"));
    }
    if !m.checks.is_empty() {
        out.push_str(&format!(
            "\nChecks this mission must pass before you finish: {} (see `code_check`, `studio_test`, `studio_views`).\n",
            m.checks.join(", ")
        ));
    }
    out.push_str(
        "\nThis session works on this mission only. When it is done, say so plainly in your last answer: the \
         user closes it.\n",
    );
    if let Some(r) = std::fs::read_to_string(d.join("RELAIS.md"))
        .ok()
        .map(|t| split_note(&t).1.trim().to_string())
        .filter(|t| !t.is_empty())
    {
        out.push_str(&format!(
            "\n## Handover note ({})\n\nAn earlier session on this mission (or this one, before its conversation was \
             shortened) left this. Go on from there instead of starting over; check what it says before you rely \
             on it.\n\n{}\n",
            d.join("RELAIS.md").display(),
            trim_to(&r, RELAY_BRIEF_MAX)
        ));
    }
    Some(out)
}

/// The handover note RoVibe writes from a session's transcript (JSON lines) before its conversation is
/// shortened or when it ends: where it stood, what the user said lately, the files changed. `previous`:
/// the note it replaces, kept short at the end.
pub fn relay_from_transcript(jsonl: &str, previous: Option<&str>, why: &str) -> Option<String> {
    let mut user: Vec<String> = vec![];
    let mut last_answer: Option<String> = None;
    let mut files: Vec<String> = vec![];
    for line in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["isMeta"].as_bool() == Some(true)
            || v["isSidechain"].as_bool() == Some(true)
            || v["isCompactSummary"].as_bool() == Some(true)
        {
            continue;
        }
        let role = v["type"].as_str().unwrap_or_default();
        let mut texts: Vec<String> = vec![];
        match &v["message"]["content"] {
            Value::String(s) => texts.push(s.clone()),
            Value::Array(items) => {
                for it in items {
                    match it["type"].as_str() {
                        Some("text") => texts.extend(it["text"].as_str().map(str::to_string)),
                        Some("tool_use") if role == "assistant" => {
                            let name = it["name"].as_str().unwrap_or_default();
                            if ["Edit", "Write", "MultiEdit", "NotebookEdit"].contains(&name) {
                                let i = &it["input"];
                                if let Some(f) =
                                    i["file_path"].as_str().or(i["notebook_path"].as_str())
                                {
                                    if !files.iter().any(|x| x == f) {
                                        files.push(f.to_string());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        let text = texts.join("\n").trim().to_string();
        if text.is_empty() || text.starts_with('<') {
            continue;
        }
        match role {
            // A colleague's words are not the user's.
            "user" if !crate::teamtalk::parse(&text).is_empty() => {}
            "user" => user.push(text),
            "assistant" => last_answer = Some(text),
            _ => {}
        }
    }
    if user.is_empty() && last_answer.is_none() && files.is_empty() {
        return None;
    }
    let mut out = format!("Written by RoVibe {why}.\n");
    if let Some(a) = &last_answer {
        out.push_str(&format!(
            "\n## Where it stood (the last answer)\n\n{}\n",
            trim_to(a, 2500)
        ));
    }
    if !user.is_empty() {
        out.push_str("\n## What the user said lately (oldest first)\n\n");
        let from = user.len().saturating_sub(6);
        for u in &user[from..] {
            out.push_str(&format!("- {}\n", trim_to(&one_line(u), 500)));
        }
    }
    if !files.is_empty() {
        out.push_str("\n## Files changed\n\n");
        for f in files.iter().take(40) {
            out.push_str(&format!("- {f}\n"));
        }
        if files.len() > 40 {
            out.push_str(&format!("- …and {} more\n", files.len() - 40));
        }
    }
    if let Some(p) = previous.map(str::trim).filter(|p| !p.is_empty()) {
        // Only the previous note's own part, not the one it kept in turn.
        let own = p.split("\n## Before that").next().unwrap_or(p);
        out.push_str(&format!(
            "\n## Before that (the previous handover note)\n\n{}\n",
            trim_to(own.trim(), 1500)
        ));
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// Archives: each session word for word (the conversation's text and the tools used, not the tools'
// output), so a detail no note kept can still be found (memory_recall). Claude Code deletes its own
// transcripts after a while; these stay.

/// The text of a Claude Code transcript (JSON lines).
pub fn transcript_text(jsonl: &str) -> String {
    let mut out = String::new();
    let mut last_role = "";
    for line in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let role = match v["type"].as_str() {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ => continue,
        };
        if v["isMeta"].as_bool() == Some(true) || v["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let mut parts: Vec<String> = vec![];
        match &v["message"]["content"] {
            Value::String(s) => parts.push(s.clone()),
            Value::Array(items) => {
                for it in items {
                    match it["type"].as_str() {
                        Some("text") => {
                            if let Some(t) = it["text"].as_str() {
                                parts.push(t.to_string());
                            }
                        }
                        Some("tool_use") => {
                            let name = it["name"].as_str().unwrap_or("tool");
                            let i = &it["input"];
                            let what = [
                                "file_path",
                                "command",
                                "pattern",
                                "query",
                                "url",
                                "description",
                            ]
                            .iter()
                            .find_map(|k| i[*k].as_str())
                            .map(|s| one_line(s).chars().take(160).collect::<String>())
                            .unwrap_or_default();
                            parts.push(format!("[{name}] {what}").trim_end().to_string());
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        let text = parts.join("\n").trim().to_string();
        // Command wrappers and hook reminders are not the conversation.
        if text.is_empty() || text.starts_with("<command-") || text.starts_with("<local-command") {
            continue;
        }
        // What a colleague wrote is never taken for the user's word (coffee breaks learn from the user's).
        let theirs = if role == "user" {
            crate::teamtalk::parse(&text)
        } else {
            vec![]
        };
        let (role, text) = if theirs.is_empty() {
            (role, text)
        } else {
            let t: Vec<String> = theirs
                .iter()
                .map(|m| format!("{}: {}", m.from, m.text))
                .collect();
            ("colleague (not the user)", t.join("\n"))
        };
        if role != last_role {
            let when = v["timestamp"].as_str().unwrap_or_default();
            let when = when.get(..16).unwrap_or(when).replace('T', " ");
            out.push_str(&format!("\n## {role} {when}\n"));
            last_role = role;
        }
        out.push_str(&text);
        out.push('\n');
        if out.len() > ARCHIVE_MAX {
            out.push_str("\n[…the rest of the session is not archived]\n");
            break;
        }
    }
    out.trim_start().to_string()
}

#[derive(Debug, Clone, Default)]
pub struct Session<'a> {
    pub id: &'a str,
    pub game: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub employee: Option<&'a str>,
}

/// Copies the session's transcript into its owner's `archives/` (again: the file grows with the
/// session) and indexes it. `None` when the transcript has no conversation yet.
pub fn archive_session(
    conn: &Connection,
    env: &Environment,
    s: &Session,
    transcript: &Path,
) -> anyhow::Result<Option<PathBuf>> {
    let raw = std::fs::read_to_string(transcript)
        .with_context(|| format!("reading {}", transcript.display()))?;
    let text = transcript_text(&raw);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let owner = match s.employee {
        Some(e) if current(env, e).is_ok() => dir(env, e),
        _ => ensure_common(env)?,
    };
    let d = owner.join("archives");
    std::fs::create_dir_all(&d)?;
    let suffix = format!("-{}.txt", short(s.id));
    let file =
        find_by_suffix(&d, &suffix).unwrap_or_else(|| d.join(format!("{}{suffix}", today())));
    let mut head = format!("session: {}\n", s.id);
    if let Some(g) = s.game {
        head.push_str(&format!("game: {g}\n"));
    }
    if let Some(a) = s.agent {
        head.push_str(&format!("agent: {a}\n"));
    }
    crate::util::write_atomic(&file, format!("{head}\n{text}").as_bytes())?;
    sync_archives(conn, env)?;
    Ok(Some(file))
}

/// The session and the game an archive is about.
pub(crate) fn archive_head(text: &str) -> (Option<String>, Option<String>) {
    let (mut session, mut game) = (None, None);
    for l in text.lines().take(4) {
        if let Some(v) = l.strip_prefix("session: ") {
            session = Some(v.trim().to_string());
        } else if let Some(v) = l.strip_prefix("game: ") {
            game = Some(v.trim().to_string());
        }
    }
    (session, game)
}

/// Brings the archive index in line with the files.
pub fn sync_archives(conn: &Connection, env: &Environment) -> anyhow::Result<usize> {
    // Not there (disk not mounted): the archives were not deleted, keep their index.
    let root = env.ensure_vault()?;
    let mut files = vec![];
    if let Ok(rd) = std::fs::read_dir(team_dir(env)) {
        for e in rd.flatten() {
            let owner = e.file_name().to_string_lossy().into_owned();
            if owner.starts_with('.') {
                continue;
            }
            if let Ok(ad) = std::fs::read_dir(e.path().join("archives")) {
                for f in ad.flatten() {
                    let p = f.path();
                    if p.extension().is_some_and(|x| x == "txt") {
                        files.push((owner.clone(), p));
                    }
                }
            }
        }
    }
    let mut known = std::collections::HashMap::new();
    {
        let mut st = conn
            .prepare("SELECT path, id, mtime, size FROM memory_archive WHERE environment = ?1")?;
        let rows = st.query_map([&env.name], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ),
            ))
        })?;
        for r in rows {
            let (p, v) = r?;
            known.insert(p, v);
        }
    }
    let tx = conn.unchecked_transaction()?;
    let mut seen = BTreeSet::new();
    let mut changed = 0;
    for (owner, p) in files {
        let Ok(rel) = p.strip_prefix(&root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        seen.insert(rel.clone());
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let size = meta.len() as i64;
        if known
            .get(&rel)
            .is_some_and(|(_, m, s)| *m == mt && *s == size)
        {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(&p) else {
            continue;
        };
        let (session, game) = archive_head(&body);
        tx.execute(
            "INSERT INTO memory_archive (environment, path, employee, game, session, mtime, size, body) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT (environment, path) DO UPDATE SET \
             employee=excluded.employee, game=excluded.game, session=excluded.session, mtime=excluded.mtime, \
             size=excluded.size, body=excluded.body",
            params![env.name, rel, owner, game, session, mt, size, body],
        )?;
        changed += 1;
    }
    for (p, (id, _, _)) in &known {
        if !seen.contains(p) {
            tx.execute("DELETE FROM memory_archive WHERE id = ?1", [id])?;
            changed += 1;
        }
    }
    tx.commit()?;
    Ok(changed)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ArchiveHit {
    pub path: String,
    pub employee: Option<String>,
    pub game: Option<String>,
    pub session: Option<String>,
    /// The matching passage (« » around the words found).
    pub snippet: String,
}

/// Searches past sessions word for word.
pub fn recall_archives(
    conn: &Connection,
    env: &Environment,
    query: &str,
    employee: Option<&str>,
    game: Option<&str>,
    limit: usize,
) -> anyhow::Result<Vec<ArchiveHit>> {
    recall_archives_with(conn, env, query, employee, game, limit, &[])
}

/// [`recall_archives`], mixed with the passages closest in meaning (`near`, from
/// [`crate::semantic::nearest`] over `"archive"`): reciprocal rank fusion, one hit per archive.
pub fn recall_archives_with(
    conn: &Connection,
    env: &Environment,
    query: &str,
    employee: Option<&str>,
    game: Option<&str>,
    limit: usize,
    near: &[crate::semantic::Near],
) -> anyhow::Result<Vec<ArchiveHit>> {
    sync_archives(conn, env)?;
    let words = archives_by_words(conn, env, query, employee, game, limit)?;
    if near.is_empty() {
        return Ok(words);
    }
    let mut meaning = vec![];
    let mut st = conn.prepare(
        "SELECT path, employee, game, session, body FROM memory_archive \
         WHERE id = ?1 AND (?2 IS NULL OR employee = ?2) AND (?3 IS NULL OR game = ?3)",
    )?;
    for n in near {
        let row = st
            .query_row(params![n.ref_id, employee, game], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .optional()?;
        let Some((path, employee, game, session, body)) = row else {
            continue;
        };
        let passage = body.get(n.start..n.end.min(body.len())).unwrap_or("");
        let text = one_line(passage);
        meaning.push(ArchiveHit {
            path,
            employee,
            game,
            session,
            snippet: if text.chars().count() > 400 {
                text.chars().take(400).collect::<String>() + "…"
            } else {
                text
            },
        });
    }
    let order = crate::semantic::fuse(&[
        words.iter().map(|h| h.path.clone()).collect(),
        meaning.iter().map(|h| h.path.clone()).collect(),
    ]);
    let mut all: std::collections::HashMap<String, ArchiveHit> = std::collections::HashMap::new();
    for h in meaning.into_iter().rev().chain(words.into_iter().rev()) {
        all.insert(h.path.clone(), h);
    }
    Ok(order
        .into_iter()
        .filter_map(|p| all.remove(&p))
        .take(limit.clamp(1, 50))
        .collect())
}

fn archives_by_words(
    conn: &Connection,
    env: &Environment,
    query: &str,
    employee: Option<&str>,
    game: Option<&str>,
    limit: usize,
) -> anyhow::Result<Vec<ArchiveHit>> {
    let terms = crate::assets::query_terms(query);
    if terms.is_empty() {
        return Ok(vec![]);
    }
    let m = terms
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut st = conn.prepare(
        "SELECT a.path, a.employee, a.game, a.session, snippet(memory_archive_fts, 0, '«', '»', '…', 32) \
         FROM memory_archive_fts JOIN memory_archive a ON a.id = memory_archive_fts.rowid \
         WHERE memory_archive_fts MATCH ?2 AND a.environment = ?1 AND (?3 IS NULL OR a.employee = ?3) \
           AND (?4 IS NULL OR a.game = ?4) ORDER BY bm25(memory_archive_fts) LIMIT ?5",
    )?;
    let rows = st.query_map(
        params![env.name, m, employee, game, limit.clamp(1, 50) as i64],
        |r| {
            Ok(ArchiveHit {
                path: r.get(0)?,
                employee: r.get(1)?,
                game: r.get(2)?,
                session: r.get(3)?,
                snippet: one_line(&r.get::<_, String>(4)?),
            })
        },
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// New archives of an employee since `t` (Unix time): the sessions a coffee break has not read yet.
pub fn archives_since(env: &Environment, slug: &str, t: i64) -> Vec<PathBuf> {
    let mut out: Vec<(i64, PathBuf)> = std::fs::read_dir(dir(env, slug).join("archives"))
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let m = e.metadata().ok()?.modified().ok()?;
                    let s = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
                    (s > t && e.path().extension().is_some_and(|x| x == "txt"))
                        .then(|| (s, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.into_iter().map(|(_, p)| p).collect()
}

// ---------------------------------------------------------------------------------------------
// Briefing: what an employee gets when a session starts, in stages: who they are, their playbook,
// the user's preferences (and their own index for CLIs other than Claude Code, which loads MEMORY.md
// itself as auto memory). Everything else is read on demand.

fn trim_to(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>() + "\n…"
    }
}

fn preferences_text(env: &Environment) -> Option<String> {
    let text = std::fs::read_to_string(preferences_file(env)).ok()?;
    let (_, body) = split_note(&text);
    // The page as created holds a heading and one line of help: nothing to say yet.
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    (lines.len() > 1).then(|| body.trim().to_string())
}

/// The team part of a session's briefing, at most `max_chars`. `with_index`: add the employee's
/// MEMORY.md (CLIs that do not load it themselves).
pub fn briefing(
    env: &Environment,
    employee: Option<&str>,
    with_index: bool,
    max_chars: usize,
) -> Option<String> {
    let mut out = String::new();
    let e = employee.and_then(|s| current(env, s).ok());
    if let Some(e) = &e {
        let p = &e.profile;
        out.push_str(&format!(
            "## You: {}\n\nYou are {}, a member of the user's RoVibe team. You last across sessions: your folder is {} \
             (PROFIL.md, your playbook CARNET.md, your memory MEMORY.md and notes/, your reports rapports/, your \
             missions missions/).",
            p.name,
            p.name,
            e.dir.display()
        ));
        match &p.specialty {
            Some(s) => out.push_str(&format!(" Specialty: {s}.")),
            None => out.push_str(" You do everything."),
        }
        if !p.traits.is_empty() {
            out.push_str(&format!(" Character: {}.", p.traits.join(", ")));
        }
        out.push_str(&format!(
            "\n\nWhat the user expects from you, in their words:\n\n> {}\n",
            p.expectation.replace('\n', "\n> ")
        ));
        if is_tester(p.specialty.as_deref()) {
            out.push_str(&tester_text(env, &p.slug, &p.games));
        }
        if is_video_editor(p.specialty.as_deref()) {
            out.push_str(EDITOR_ROLE);
        }
        let bullets: Vec<Bullet> = playbook_at(&e.dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|b| !b.proposed)
            .collect();
        if !bullets.is_empty() {
            out.push_str("\n## Your playbook (lessons from past missions: follow them)\n\n");
            for b in &bullets {
                out.push_str(&format!("- {} ({})\n", b.text, b.id));
            }
        }
        if with_index {
            if let Ok(t) = std::fs::read_to_string(e.dir.join(INDEX_FILE)) {
                let body = split_note(&t).1;
                let idx: Vec<&str> = body.lines().take(INDEX_LINES).collect();
                if idx
                    .iter()
                    .filter(|l| l.trim_start().starts_with("- "))
                    .count()
                    > 0
                {
                    out.push_str(&format!(
                        "\n## Your memory index (MEMORY.md; details in notes/)\n\n{}\n",
                        idx.join("\n").trim()
                    ));
                }
            }
        }
    }
    if let Some(p) = preferences_text(env) {
        out.push_str(&format!(
            "\n## The user's preferences ({YOU}/{PREFERENCES_FILE})\n\n{p}\n"
        ));
    }
    let hint = if e.is_some() {
        "\nWhen the user corrects you or tells you how they like things done, add it to your playbook with \
         carnet_add (one short rule per bullet, in the user's language; carnet_edit or carnet_remove to fix one). \
         Facts about a game go into the game memory (memory_write; pass `replaces` when a fact changed). Your \
         past sessions can be searched word for word with memory_recall.\n"
    } else {
        "\nPast sessions of every agent can be searched word for word with memory_recall.\n"
    };
    if out.trim().is_empty() && e.is_none() {
        return None;
    }
    let room = max_chars.saturating_sub(hint.chars().count());
    let mut out = trim_to(out.trim_start(), room);
    out.push_str(hint);
    Some(out)
}

/// Whether a specialty makes the employee the team's tester (tester, testeur, QA…): they check the others'
/// finished work instead of writing features. Someone who checks their own work finds it good.
pub fn is_tester(specialty: Option<&str>) -> bool {
    let Some(s) = specialty else { return false };
    let s = s.to_lowercase();
    s.split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "qa" || w.starts_with("test") || w == "tests")
}

/// How many finished missions of the others a tester's briefing lists.
const TESTER_MISSIONS: usize = 6;

/// The tester's part of the briefing: the role, and the others' latest finished missions on the tester's
/// games, newest first, with their verification report when there is one.
fn tester_text(env: &Environment, me: &str, games: &[String]) -> String {
    let mut out = String::from(
        "\n\n## Your role: tester\n\nYou do not write features. You check the work the others say is done: \
         read their mission and VERIFICATION.md, run `code_check`, play it with `studio_test` (write a scenario in \
         the code folder's tests/ when none covers it), look with `studio_views`, and try what a player would do \
         wrong (twice in a row, with no money, leaving in the middle). Fix nothing yourself beyond a typo: list \
         each problem in your last answer with the steps to see it, the file and line, and who should fix it. Say \
         plainly when the work is good.\n",
    );
    let mut done: Vec<(String, String, Mission)> = vec![];
    for e in list(env, false).unwrap_or_default() {
        if e.profile.slug == me {
            continue;
        }
        for m in missions(env, &e.profile.slug).unwrap_or_default() {
            if m.state != "done" {
                continue;
            }
            if !games.is_empty() && !m.game.as_ref().is_some_and(|g| games.contains(g)) {
                continue;
            }
            done.push((e.profile.slug.clone(), e.profile.name.clone(), m));
        }
    }
    // Mission ids start with their date: newest first.
    done.sort_by(|a, b| b.2.id.cmp(&a.2.id));
    if !done.is_empty() {
        out.push_str("\nLatest finished missions of the team:\n\n");
        for (slug, name, m) in done.iter().take(TESTER_MISSIONS) {
            let dir = mission_dir(env, slug, &m.id).ok();
            let proof = dir
                .as_ref()
                .map(|d| d.join("VERIFICATION.md"))
                .filter(|f| f.is_file());
            out.push_str(&format!(
                "- {name}: {} ({}{}){}\n",
                m.title,
                m.game.as_deref().unwrap_or("no game"),
                dir.map(|d| format!(", {}", d.display()))
                    .unwrap_or_default(),
                if proof.is_some() {
                    ", has VERIFICATION.md"
                } else {
                    ", never verified"
                }
            ));
        }
    }
    out
}

/// Whether a specialty makes the employee the team's video editor (monteur vidéo, video editor…): they film the
/// games and cut their presentation videos (video.rs). They alone get the `video_*` tools, and their
/// conversations stay with the game they are about.
pub fn is_video_editor(specialty: Option<&str>) -> bool {
    let Some(s) = specialty else { return false };
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| {
            [
                "video", "vidéo", "vídeo", "monteu", "montage", "trailer", "schnitt",
            ]
            .iter()
            .any(|p| w.starts_with(p))
        })
}

/// The video editor's part of the briefing.
const EDITOR_ROLE: &str = "\n\n## Your role: video editor\n\nYou film the user's games and cut their presentation \
videos. Read the roblox-video book before each video: it has the method, the tools (video_project, video_music, \
video_shoot, video_montage) and what Roblox refuses. You do not change the game.\n\
- The user chooses the music, never you: propose two or three of the game's musics and wait.\n\
- What the user says about a video goes down at once, before you change the video. A taste that holds for any video \
(pace, text, camera, sound) is a lesson: carnet_add. What only concerns this game (a moment to show, a place to \
avoid) is a fact of the game: memory_write.\n\
- Each game is a separate job. Do not bring up another game's video unless the user does.\n";

/// Kept in the team folder once the video editor was offered: they are hired once, and someone let go does not
/// come back by themselves.
const EDITOR_MARK: &str = ".monteur-video";

/// Hires the video editor RoVibe comes with, once per environment. `None` when it was already done, or when
/// someone on the team already has that job.
pub fn ensure_video_editor(
    env: &Environment,
    lang: &str,
    git: bool,
) -> anyhow::Result<Option<Employee>> {
    let mark = team_dir(env).join(EDITOR_MARK);
    if mark.exists() {
        return Ok(None);
    }
    env.ensure_vault()?;
    let everyone = list(env, true)?;
    let someone = everyone
        .iter()
        .any(|e| is_video_editor(e.profile.specialty.as_deref()));
    let hired = if someone {
        None
    } else {
        let name = ["Charlie", "Sacha", "Camille", "Alix"]
            .into_iter()
            .find(|n| everyone.iter().all(|e| e.profile.slug != slugify(n)))
            .context("no free name for the video editor")?;
        let (specialty, expectation) = if fr(lang) {
            (
                "Monteur vidéo",
                "Filmer mes jeux et monter des vidéos de présentation qui donnent envie de cliquer : les meilleurs \
                 moments de gameplay, coupés sur le rythme de la musique que je choisis, avec les bruitages du jeu. \
                 Retiens mes retours pour les vidéos suivantes.",
            )
        } else {
            (
                "Video editor",
                "Film my games and cut presentation videos that make people want to click: the best gameplay moments, \
                 cut on the beat of the music I choose, with the game's sound effects. Remember my feedback for the \
                 next videos.",
            )
        };
        Some(hire(
            env,
            &Hire {
                name: name.into(),
                cli: "claude".into(),
                specialty: Some(specialty.into()),
                expectation: expectation.into(),
                // They open Studio at each take, and never publish.
                rights: vec!["studio".into()],
                ..Hire::default()
            },
            lang,
            git,
        )?)
    };
    std::fs::create_dir_all(team_dir(env))?;
    std::fs::write(&mark, "")?;
    Ok(hired)
}

/// Seconds since the Unix epoch of a file's last change, 0 when unknown.
pub fn mtime_s(p: &Path) -> i64 {
    std::fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn rovibe_picks_a_strong_model_unless_the_job_is_simple() {
        let w = |s: &str| auto_work(Some(s));
        assert_eq!(auto_work(None), ("opus", Some("high")));
        assert_eq!(w("Modélisation 3D"), ("opus", Some("high")));
        assert_eq!(w("Gameplay, code serveur"), ("opus", Some("high")));
        assert_eq!(w("Testeur"), ("opus", Some("high")));
        assert_eq!(w("Analyse des statistiques"), ("sonnet", Some("medium")));
        assert_eq!(
            w("Répondre aux avis des joueurs"),
            ("sonnet", Some("medium"))
        );
        assert_eq!(w("Prompts de musique"), ("sonnet", Some("high")));
        assert_eq!(w("Relecture des textes"), ("haiku", None));
        // Creation named beside a reading job keeps the strong model.
        assert_eq!(w("Stats et code"), ("opus", Some("high")));
        // "son" is a word, not the start of « saison ».
        assert_eq!(w("Saison"), ("opus", Some("high")));
    }

    #[test]
    fn testers_are_recognised() {
        for s in ["Tester", "testeuse", "QA", "Tests et QA", "Testeur UI"] {
            assert!(is_tester(Some(s)), "{s}");
        }
        for s in ["UI", "Contest maps", "Latest"] {
            assert!(!is_tester(Some(s)), "{s}");
        }
        assert!(!is_tester(None));
    }

    #[test]
    fn a_team_per_game() {
        let mut p = Profile::default();
        assert!(works_on(&p, Some("boat")), "no game listed: every game");
        p.games = vec!["boat".into()];
        assert!(works_on(&p, Some("boat")));
        assert!(!works_on(&p, Some("obby")));
        assert!(works_on(&p, None));
    }

    use super::*;
    use crate::config::Environment;

    fn env(root: &Path) -> Environment {
        Environment::new("main", &root.to_string_lossy())
    }

    #[test]
    fn the_video_editor_joins_once_and_has_the_job_described() {
        for s in [
            "Monteur vidéo",
            "Video editor",
            "trailers",
            "Montage de vidéos",
        ] {
            assert!(is_video_editor(Some(s)), "{s}");
        }
        for s in ["Musique", "Stats", "Édition de maps"] {
            assert!(!is_video_editor(Some(s)), "{s}");
        }
        assert!(!is_video_editor(None));

        let dir = tempfile::tempdir().unwrap();
        let e = env(dir.path());
        let hired = ensure_video_editor(&e, "fr", false).unwrap().unwrap();
        assert!(is_video_editor(hired.profile.specialty.as_deref()));
        // A creative job: the strong model. They open Studio, and never publish.
        assert_eq!(hired.work.model.as_deref(), Some("opus"));
        assert_eq!(hired.profile.rights, ["studio"]);
        let text = briefing(&e, Some(&hired.profile.slug), false, 8000).unwrap();
        assert!(text.contains("## Your role: video editor"));
        // Once: someone let go does not come back.
        fire(&e, &hired.profile.slug, false).unwrap();
        assert!(ensure_video_editor(&e, "fr", false).unwrap().is_none());

        // Nobody is added beside someone who already has the job.
        let dir = tempfile::tempdir().unwrap();
        let e = env(dir.path());
        let mine = Hire {
            name: "Lou".into(),
            cli: "claude".into(),
            specialty: Some("Vidéos".into()),
            expectation: "Des vidéos".into(),
            ..Hire::default()
        };
        hire(&e, &mine, "fr", false).unwrap();
        assert!(ensure_video_editor(&e, "fr", false).unwrap().is_none());
        assert_eq!(list(&e, false).unwrap().len(), 1);
    }

    #[test]
    fn a_team_on_a_disk_that_is_not_mounted_is_not_an_empty_team() {
        let e = env(Path::new("/run/media/nobody/NoSuchDisk-rovibe-test/Game"));
        let err = list(&e, false).unwrap_err();
        assert!(
            format!("{err:#}").contains("NoSuchDisk-rovibe-test"),
            "{err:#}"
        );
        assert!(get(&e, "lea").is_err());
        // Nothing is indexed away either: the notes and archives were not deleted.
        let conn = crate::db::open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO memory_note (environment, path, title, body, mtime, size) \
             VALUES ('main', '_equipe/lea/CARNET.md', 'CARNET', '', 1, 1)",
            [],
        )
        .unwrap();
        assert!(crate::memory::sync(&conn, &e).is_err());
        assert!(sync_archives(&conn, &e).is_err());
        let n: i64 = conn
            .query_row("SELECT count(*) FROM memory_note", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn a_new_environment_has_an_empty_team() {
        let d = tempfile::tempdir().unwrap();
        assert!(list(&env(&d.path().join("new")), false).unwrap().is_empty());
    }

    fn lea(e: &Environment) -> Employee {
        hire(
            e,
            &Hire {
                name: "Léa".into(),
                cli: "claude".into(),
                traits: vec!["calme".into()],
                expectation: "Fais des systèmes propres et teste-les dans Studio.".into(),
                ..Hire::default()
            },
            "fr",
            false,
        )
        .unwrap()
    }

    #[test]
    fn a_clone_starts_with_the_experience_not_the_history() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let l = lea(&e);
        playbook_add(
            &e,
            "lea",
            "Toujours tester la sauvegarde.",
            "user",
            false,
            50,
        )
        .unwrap();
        update_profile(
            &e,
            "lea",
            &ProfileUpdate {
                learning: Some("ask".into()),
                rights: Some(vec!["studio".into(), "publish".into()]),
                books_off: Some(vec!["blender".into()]),
                ..ProfileUpdate::default()
            },
            false,
        )
        .unwrap();
        // Waits for the user's yes: not carried over.
        playbook_add(&e, "lea", "Peut-être ceci.", "session x", false, 50).unwrap();
        std::fs::write(l.dir.join("notes").join("sauvegarde.md"), "# Sauvegarde\n").unwrap();
        let idx = l.dir.join(INDEX_FILE);
        let mut t = std::fs::read_to_string(&idx).unwrap();
        t.push_str("- [[sauvegarde]] toutes les 60 s\n");
        std::fs::write(&idx, t).unwrap();
        std::fs::write(l.dir.join("rapports").join("r.md"), "x").unwrap();
        let src = get(&e, "lea").unwrap();
        let mut h = Hire::like(&src.profile);
        assert_eq!(
            h.rights,
            vec!["studio".to_string()],
            "publish needs the user's say"
        );
        h.name = "Noé".into();
        h.expectation = "Comme Léa, mais sur l'interface.".into();
        let n = hire(&e, &h, "fr", false).unwrap();
        assert_eq!(n.profile.cloned_from.as_deref(), Some("lea"));
        assert_eq!(n.profile.traits, vec!["calme".to_string()]);
        assert_eq!(n.profile.learning, "ask");
        assert_eq!(n.profile.books_off, vec!["blender".to_string()]);
        let pb = playbook(&e, "noe").unwrap();
        assert_eq!(pb.len(), 1);
        assert_eq!(pb[0].text, "Toujours tester la sauvegarde.");
        assert_eq!(pb[0].source.as_deref(), Some("from lea"));
        assert!(n.dir.join("notes").join("sauvegarde.md").exists());
        let idx = std::fs::read_to_string(n.dir.join(INDEX_FILE)).unwrap();
        assert!(idx.starts_with("---") && idx.contains("# Mémoire de Noé"));
        assert!(idx.contains("- [[sauvegarde]] toutes les 60 s"));
        assert!(!n.dir.join("rapports").join("r.md").exists());
        assert!(
            read_profile(&n.dir)
                .unwrap()
                .expectation
                .starts_with("Comme Léa")
        );
        // Unknown source.
        let mut h = Hire::like(&src.profile);
        h.clone_from = Some("personne".into());
        h.name = "X".into();
        h.expectation = "x".into();
        assert!(hire(&e, &h, "fr", false).is_err());
        assert!(!dir(&e, "x").exists());
    }

    #[test]
    fn rights_allow_ask_or_refuse() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let mut cfg = crate::config::Config::default();
        cfg.environments.push(e.clone());
        let l = lea(&e);
        let (allow, deny) = l.profile.permission_rules();
        assert!(allow.is_empty());
        assert!(deny.contains(&"mcp__rovibe__publish_saved".to_string()));
        assert!(deny.contains(&"mcp__rovibe__cloud_luau_run".to_string()));
        assert!(
            !deny.iter().any(|d| d.contains("lock_acquire")),
            "studio still asks"
        );
        assert!(check_right_of(&cfg, Some("lea"), "publish").is_err());
        assert!(
            check_right_of(&cfg, None, "publish").is_ok(),
            "not an employee"
        );
        assert!(
            update_profile(
                &e,
                "lea",
                &ProfileUpdate {
                    rights: Some(vec!["fly".into()]),
                    ..Default::default()
                },
                false
            )
            .is_err()
        );
        let l = update_profile(
            &e,
            "lea",
            &ProfileUpdate {
                rights: Some(vec!["publish_saved".into(), "studio".into()]),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(l.profile.rights, ["publish", "studio"]);
        let (allow, deny) = l.profile.permission_rules();
        assert!(allow.contains(&"mcp__rovibe__publish_saved".to_string()));
        assert!(allow.contains(&"mcp__rovibe__studio_switch".to_string()));
        assert!(!deny.iter().any(|d| d.contains("publish")));
        assert!(check_right_of(&cfg, Some("lea"), "publish").is_ok());
        assert!(check_right_of(&cfg, Some("lea"), "cloud").is_err());
    }

    #[test]
    fn hires_lists_fires_and_rehires() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let l = lea(&e);
        assert_eq!(l.profile.slug, "lea");
        assert_eq!(l.profile.learning, "auto");
        for f in [PROFILE_FILE, PLAYBOOK_FILE, INDEX_FILE] {
            assert!(l.dir.join(f).is_file(), "{f}");
        }
        assert!(l.dir.join("archives").is_dir());
        assert!(preferences_file(&e).is_file());
        assert!(
            hire(
                &e,
                &Hire {
                    name: "Lea".into(),
                    expectation: "x".into(),
                    ..Hire::default()
                },
                "fr",
                false
            )
            .is_err()
        );
        assert!(
            hire(
                &e,
                &Hire {
                    name: "Max".into(),
                    ..Hire::default()
                },
                "fr",
                false
            )
            .is_err()
        );
        assert_eq!(list(&e, false).unwrap().len(), 1);
        let p = read_profile(&l.dir).unwrap();
        assert_eq!(
            p.expectation,
            "Fais des systèmes propres et teste-les dans Studio."
        );
        assert_eq!(p.traits, vec!["calme"]);
        fire(&e, "lea", false).unwrap();
        assert!(list(&e, false).unwrap().is_empty());
        assert!(list(&e, true).unwrap()[0].former);
        assert!(current(&e, "lea").is_err());
        assert!(
            hire(
                &e,
                &Hire {
                    name: "Léa".into(),
                    expectation: "x".into(),
                    ..Hire::default()
                },
                "fr",
                false
            )
            .is_err()
        );
        rehire(&e, "lea", false).unwrap();
        let u = update_profile(
            &e,
            "lea",
            &ProfileUpdate {
                specialty: Some("UI".into()),
                learning: Some("ask".into()),
                ..ProfileUpdate::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(u.profile.specialty.as_deref(), Some("UI"));
        assert_eq!(u.profile.learning, "ask");
        assert!(check_slug("_commun").is_err());
    }

    #[test]
    fn playbook_changes_one_bullet_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let l = lea(&e);
        // A bullet the user typed by hand gets an id, and their text around stays.
        let f = l.dir.join(PLAYBOOK_FILE);
        let t = std::fs::read_to_string(&f).unwrap();
        std::fs::write(
            &f,
            format!("{t}- Toujours répondre en français\n\nNote libre.\n"),
        )
        .unwrap();
        let a = playbook_add(
            &e,
            "lea",
            "Tester  dans Studio\navant de dire fini",
            "session abc",
            false,
            2,
        )
        .unwrap();
        assert_eq!(a.bullet.id, "c2");
        assert_eq!(a.bullet.text, "Tester dans Studio avant de dire fini");
        assert!(!a.over_limit);
        let b = playbook(&e, "lea").unwrap();
        assert_eq!(b.len(), 2);
        assert_eq!(
            (b[0].id.as_str(), b[0].source.as_deref()),
            ("c1", Some("user"))
        );
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("Note libre."));
        assert!(text.contains("- Toujours répondre en français <!-- c1 · "));
        // Same text: no duplicate.
        assert_eq!(
            playbook_add(
                &e,
                "lea",
                "tester dans studio avant de dire fini",
                "x",
                false,
                2
            )
            .unwrap()
            .bullet
            .id,
            "c2"
        );
        playbook_vote(&e, "lea", "c2", true, false, 2).unwrap();
        playbook_vote(&e, "lea", "c2", false, false, 2).unwrap();
        let c = playbook_edit(&e, "lea", "c2", "Tester dans Studio", false, 2).unwrap();
        assert_eq!((c.bullet.useful, c.bullet.harmful), (1, 1));
        let over = playbook_add(&e, "lea", "Un troisième", "x", false, 2).unwrap();
        assert!(over.over_limit);
        playbook_remove(&e, "lea", "c1", false, 2).unwrap();
        let ids: Vec<String> = playbook(&e, "lea")
            .unwrap()
            .into_iter()
            .map(|b| b.id)
            .collect();
        assert_eq!(ids, vec!["c2", "c3"]);
        assert!(playbook_edit(&e, "lea", "c9", "x", false, 2).is_err());
        // learning: ask → the agent's lessons wait for the user's yes, the user's do not.
        update_profile(
            &e,
            "lea",
            &ProfileUpdate {
                learning: Some("ask".into()),
                ..ProfileUpdate::default()
            },
            false,
        )
        .unwrap();
        let p = playbook_add(&e, "lea", "Proposé", "coffee break", false, 9).unwrap();
        assert!(p.bullet.proposed);
        assert!(
            !playbook_add(&e, "lea", "Imposé", "user", false, 9)
                .unwrap()
                .bullet
                .proposed
        );
        let br = briefing(&e, Some("lea"), false, 4000).unwrap();
        assert!(br.contains("Tester dans Studio (c2)"));
        assert!(!br.contains("Proposé"));
        playbook_accept(&e, "lea", &p.bullet.id, false, 9).unwrap();
        assert!(
            briefing(&e, Some("lea"), false, 4000)
                .unwrap()
                .contains("Proposé")
        );
        assert_eq!(get(&e, "lea").unwrap().playbook, 4);
    }

    #[test]
    fn forgotten_lessons_are_not_learned_again() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        lea(&e);
        let a = playbook_add(
            &e,
            "lea",
            "Mettre des néons partout",
            "coffee break",
            false,
            9,
        )
        .unwrap();
        playbook_add(&e, "lea", "Tester dans Studio", "session x", false, 9).unwrap();
        let f = playbook_forget(&e, "lea", &a.bullet.id, false, 9).unwrap();
        assert_eq!(f.bullet.text, "Mettre des néons partout");
        assert_eq!(f.count, 1);
        assert_eq!(
            forgotten(&e, "lea").unwrap(),
            vec!["Mettre des néons partout"]
        );
        // Neither the employee nor the coffee break learns it again, even written a bit differently.
        let err = playbook_add(
            &e,
            "lea",
            "mettre des néons  partout.",
            "coffee break",
            false,
            9,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("do not learn it again"), "{err}");
        assert!(playbook_forget(&e, "lea", "c9", false, 9).is_err());
        // Forgetting twice keeps one line.
        playbook_add(&e, "lea", "Autre", "x", false, 9).unwrap();
        let o = playbook(&e, "lea").unwrap();
        let id = o.iter().find(|b| b.text == "Autre").unwrap().id.clone();
        playbook_forget(&e, "lea", &id, false, 9).unwrap();
        assert_eq!(forgotten(&e, "lea").unwrap().len(), 2);
        // The user allows it again: back in the playbook as theirs, out of the list.
        let u = playbook_unforget(&e, "lea", "Mettre des néons partout", false, 9).unwrap();
        assert_eq!(u.bullet.source.as_deref(), Some("user"));
        assert_eq!(forgotten(&e, "lea").unwrap(), vec!["Autre"]);
        assert!(playbook_unforget(&e, "lea", "Jamais vu", false, 9).is_err());
        // The user teaching it by hand also takes it out of the list.
        playbook_add(&e, "lea", "Autre", "user", false, 9).unwrap();
        assert!(forgotten(&e, "lea").unwrap().is_empty());
    }

    #[test]
    fn reports_and_missions() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        let l = lea(&e);
        let r = Report {
            day: "2026-12-27".into(),
            title: "Boutique".into(),
            game: Some("boat".into()),
            about: vec!["Boat: Race, v2".into()],
            from: "14:05".into(),
            to: "18:30".into(),
            body: "C'est fait.".into(),
        };
        // What older versions left there is no report.
        std::fs::write(l.dir.join("rapports/2026-12-26-abcdef12.md"), "x").unwrap();
        let f = write_report(&l.dir, &r).unwrap();
        let again = write_report(
            &l.dir,
            &Report {
                body: "Mieux.".into(),
                ..r.clone()
            },
        )
        .unwrap();
        assert_eq!(f, again);
        let rs = reports(&e, "lea").unwrap();
        assert_eq!(rs.len(), 1);
        assert!(!rs[0].read);
        assert_eq!(rs[0].day, "2026-12-27");
        assert_eq!(rs[0].about, ["Boat: Race, v2"]);
        assert_eq!(rs[0].from.as_deref(), Some("14:05"));
        mark_report_read(&e, "lea", &rs[0].file, true).unwrap();
        assert!(reports(&e, "lea").unwrap()[0].read);
        assert_eq!(get(&e, "lea").unwrap().unread_reports, 0);
        assert!(std::fs::read_to_string(&f).unwrap().contains("Mieux."));

        let m = create_mission(
            &e,
            "lea",
            &NewMission {
                title: "Shop v2".into(),
                game: Some("boat".into()),
                instruction: "Refais la boutique".into(),
                done_when: Some("testée".into()),
                checks: vec!["types".into(), "playtest".into()],
            },
            false,
        )
        .unwrap();
        assert!(m.id.ends_with("-shop-v2"));
        assert_eq!(m.state, "open");
        write_relay(&e, "lea", &m.id, "Il reste les prix.", false).unwrap();
        assert_eq!(
            read_relay(&e, "lea", &m.id).unwrap().as_deref(),
            Some("Il reste les prix.")
        );
        assert_eq!(
            set_mission_state(&e, "lea", &m.id, "done", false)
                .unwrap()
                .state,
            "done"
        );
        assert!(set_mission_state(&e, "lea", &m.id, "fini", false).is_err());
        assert!(missions(&e, "lea").unwrap()[0].has_relay);
        assert!(write_relay(&e, "lea", "../x", "", false).is_err());
    }

    #[test]
    fn the_tester_sees_the_others_finished_work() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        lea(&e);
        let m = create_mission(
            &e,
            "lea",
            &NewMission {
                title: "Shop v2".into(),
                game: Some("boat".into()),
                instruction: "Refais la boutique".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        set_mission_state(&e, "lea", &m.id, "done", false).unwrap();
        std::fs::write(
            mission_dir(&e, "lea", &m.id)
                .unwrap()
                .join("VERIFICATION.md"),
            "# Verification\n",
        )
        .unwrap();
        hire(
            &e,
            &Hire {
                name: "Tom".into(),
                cli: "claude".into(),
                specialty: Some("Testeur".into()),
                games: vec!["boat".into()],
                expectation: "Teste tout.".into(),
                ..Default::default()
            },
            "fr",
            false,
        )
        .unwrap();
        let b = briefing(&e, Some("tom"), false, 20_000).unwrap();
        assert!(b.contains("Your role: tester"), "{b}");
        assert!(b.contains("Léa: Shop v2 (boat"), "{b}");
        assert!(b.contains("has VERIFICATION.md"), "{b}");
        let b = briefing(&e, Some("lea"), false, 20_000).unwrap();
        assert!(!b.contains("Your role: tester"));
    }

    #[test]
    fn archives_sessions_and_finds_them() {
        let d = tempfile::tempdir().unwrap();
        let e = env(d.path());
        lea(&e);
        let conn = crate::db::open_in_memory().unwrap();
        let t = d.path().join("t.jsonl");
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"Ajoute un bouton de vente aux enchères"},"timestamp":"2026-12-16T10:00:00Z"}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"<system-reminder>x</system-reminder>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Je regarde le module Auction."},{"type":"tool_use","name":"Edit","input":{"file_path":"src/Auction.luau"}}]},"timestamp":"2026-12-16T10:00:05Z"}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"huge output"}]}}"#,
            r#"{"type":"summary","summary":"x"}"#,
        ];
        std::fs::write(&t, lines.join("\n")).unwrap();
        let text = transcript_text(&std::fs::read_to_string(&t).unwrap());
        assert!(text.starts_with("## user 2026-12-16 10:00\nAjoute un bouton"));
        assert!(text.contains("[Edit] src/Auction.luau"));
        assert!(!text.contains("huge output"));
        assert!(!text.contains("system-reminder"));
        let s = Session {
            id: "5f2c9e00-aaaa",
            game: Some("boat"),
            agent: Some("lea"),
            employee: Some("lea"),
        };
        let f = archive_session(&conn, &e, &s, &t).unwrap().unwrap();
        assert!(f.starts_with(dir(&e, "lea").join("archives")));
        // The same session again updates the same file.
        assert_eq!(archive_session(&conn, &e, &s, &t).unwrap().unwrap(), f);
        let hits = recall_archives(&conn, &e, "enchères", None, None, 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].employee.as_deref(), Some("lea"));
        assert_eq!(hits[0].game.as_deref(), Some("boat"));
        assert!(hits[0].snippet.contains("«enchères»"));
        assert!(
            recall_archives(&conn, &e, "enchères", Some("max"), None, 5)
                .unwrap()
                .is_empty()
        );
        // Without an employee, the common folder.
        let s2 = Session {
            id: "99",
            employee: None,
            ..Session::default()
        };
        let f2 = archive_session(&conn, &e, &s2, &t).unwrap().unwrap();
        assert!(f2.starts_with(dir(&e, COMMON)));
        assert_eq!(archives_since(&e, "lea", 0).len(), 1);
        std::fs::remove_file(&f).unwrap();
        sync_archives(&conn, &e).unwrap();
        assert_eq!(
            recall_archives(&conn, &e, "enchères", Some("lea"), None, 5)
                .unwrap()
                .len(),
            0
        );
    }
}
