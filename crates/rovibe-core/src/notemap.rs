//! The map of a game's memory: its notes as points, their links as lines, and where each point goes
//! (the Memory page draws it). Points that share links end up close to each other; a group of notes
//! that nothing ties to the rest hangs from the game itself, so the map is always in one piece.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::config::Environment;
use crate::memory::{self, NoteRef, OUTDATED};

/// Kinds of notes about people and their work rather than about the game.
pub const TEAM_KINDS: [&str; 6] = [
    "profile",
    "playbook",
    "report",
    "mission",
    "relay",
    "preference",
];

/// The usual distance between two linked points; the layout's coordinates are in this unit × 100.
const STEP: f64 = 100.0;
/// Two points are never closer than this (a point and its name need the room).
const ROOM: f64 = 74.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    #[serde(flatten)]
    pub note: NoteRef,
    pub updated: Option<String>,
    /// Links with the other points of the map.
    pub degree: usize,
    /// The game itself (its index note).
    pub hub: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct NoteMap {
    pub points: Vec<Point>,
    /// Links between points, by index, each pair once.
    pub links: Vec<(usize, usize)>,
    /// Ties to the game of the groups nothing else ties to it: not links someone wrote.
    pub ties: Vec<(usize, usize)>,
    /// Notes left out because the map is full (the least linked ones).
    pub left_out: usize,
}

/// How many notes of each kind a game has (outdated ones aside), and its latest note.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Summary {
    pub kinds: BTreeMap<String, usize>,
    pub latest: Option<NoteRef>,
    pub latest_date: Option<String>,
}

impl Summary {
    /// Notes about the game (not the team's reports and missions, nor RoVibe's indexes).
    pub fn about_game(&self) -> usize {
        self.kinds
            .iter()
            .filter(|(k, _)| k.as_str() != "index" && !TEAM_KINDS.contains(&k.as_str()))
            .map(|(_, n)| n)
            .sum()
    }
}

/// What the memory holds on each game, by slug. The index must be up to date ([`memory::sync`]).
pub fn summaries(conn: &Connection, env: &Environment) -> anyhow::Result<HashMap<String, Summary>> {
    let mut st = conn.prepare(
        "SELECT path, title, game, coalesce(nullif(kind, ''), 'note'), updated FROM memory_note \
         WHERE environment = ?1 AND game IS NOT NULL AND coalesce(status, '') <> ?2 \
         ORDER BY coalesce(updated, '') DESC, mtime DESC",
    )?;
    let mut out: HashMap<String, Summary> = HashMap::new();
    let mut rows = st.query(params![env.name, OUTDATED])?;
    while let Some(r) = rows.next()? {
        let note = NoteRef {
            path: r.get(0)?,
            title: r.get(1)?,
            game: r.get(2)?,
            kind: Some(r.get(3)?),
        };
        let kind = note.kind.clone().unwrap_or_default();
        let s = out
            .entry(note.game.clone().unwrap_or_default())
            .or_default();
        *s.kinds.entry(kind.clone()).or_default() += 1;
        if s.latest.is_none() && kind != "index" && kind != "module" {
            s.latest_date = r.get(4)?;
            s.latest = Some(note);
        }
    }
    Ok(out)
}

/// The map of `game`: its notes except those of the kinds in `hidden`, the shared notes tied to them,
/// at most `max` points (the most linked ones). `hub` is the path of the game's index note. The index
/// must be up to date ([`memory::sync`]).
pub fn build(
    conn: &Connection,
    env: &Environment,
    game: &str,
    hub: &str,
    hidden: &BTreeSet<String>,
    max: usize,
) -> anyhow::Result<NoteMap> {
    struct Row {
        id: i64,
        point: Point,
    }
    let mut st = conn.prepare(
        "SELECT id, path, title, game, coalesce(nullif(kind, ''), 'note'), updated FROM memory_note \
         WHERE environment = ?1 AND coalesce(status, '') <> ?2 \
         AND (game = ?3 OR (game IS NULL AND path LIKE ?4)) ORDER BY path",
    )?;
    let mut rows: Vec<Row> = st
        .query_map(
            params![env.name, OUTDATED, game, format!("{}/%", memory::SHARED)],
            |r| {
                let path: String = r.get(1)?;
                Ok(Row {
                    id: r.get(0)?,
                    point: Point {
                        hub: path == hub,
                        note: NoteRef {
                            path,
                            title: r.get(2)?,
                            game: r.get(3)?,
                            kind: Some(r.get(4)?),
                        },
                        updated: r.get(5)?,
                        degree: 0,
                    },
                })
            },
        )?
        .collect::<Result<_, _>>()?;
    rows.retain(|r| {
        let kind = r.point.note.kind.as_deref().unwrap_or("note");
        // The other indexes (the list of modules) link to everything: they would hide the real links.
        r.point.hub || (kind != "index" && !hidden.contains(kind))
    });
    let mut at: HashMap<i64, usize> = rows.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let mut pairs: BTreeSet<(i64, i64)> = BTreeSet::new();
    let mut st = conn.prepare(
        "SELECT l.src, l.dst FROM memory_link l JOIN memory_note n ON n.id = l.src \
         WHERE n.environment = ?1 AND l.dst IS NOT NULL AND l.dst <> l.src",
    )?;
    let mut links = st.query([&env.name])?;
    while let Some(r) = links.next()? {
        let (a, b): (i64, i64) = (r.get(0)?, r.get(1)?);
        let (Some(i), Some(j)) = (at.get(&a), at.get(&b)) else {
            continue;
        };
        // The index lists every note of the game: its links say nothing.
        if !rows[*i].point.hub && !rows[*j].point.hub {
            pairs.insert((a.min(b), a.max(b)));
        }
    }
    for (a, b) in &pairs {
        rows[at[a]].point.degree += 1;
        rows[at[b]].point.degree += 1;
    }
    // Shared notes only come with what they are about.
    rows.retain(|r| r.point.hub || r.point.note.game.is_some() || r.point.degree > 0);
    let left_out = rows.len().saturating_sub(max.max(1));
    if left_out > 0 {
        let module = |r: &Row| r.point.note.kind.as_deref() == Some("module");
        rows.sort_by_key(|r| {
            (
                !r.point.hub,
                module(r),
                std::cmp::Reverse(r.point.degree),
                r.point.note.path.clone(),
            )
        });
        rows.truncate(max.max(1));
        rows.sort_by(|a, b| a.point.note.path.cmp(&b.point.note.path));
    }
    at = rows.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    let links: Vec<(usize, usize)> = pairs
        .iter()
        .filter_map(|(a, b)| Some((*at.get(a)?, *at.get(b)?)))
        .collect();
    let mut points: Vec<Point> = rows.into_iter().map(|r| r.point).collect();
    for p in &mut points {
        p.degree = 0;
    }
    for (a, b) in &links {
        points[*a].degree += 1;
        points[*b].degree += 1;
    }
    let ties = ties(&points, &links);
    Ok(NoteMap {
        points,
        links,
        ties,
        left_out,
    })
}

/// One line from the game to the most linked point of each group.
fn ties(points: &[Point], links: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let Some(hub) = points.iter().position(|p| p.hub) else {
        return vec![];
    };
    let mut group: Vec<usize> = (0..points.len()).collect();
    fn root(g: &mut [usize], mut i: usize) -> usize {
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    for (a, b) in links {
        let (a, b) = (root(&mut group, *a), root(&mut group, *b));
        group[a] = b;
    }
    let mut best: BTreeMap<usize, usize> = BTreeMap::new();
    for i in (0..points.len()).filter(|i| *i != hub) {
        let r = root(&mut group, i);
        let b = best.entry(r).or_insert(i);
        if points[i].degree > points[*b].degree {
            *b = i;
        }
    }
    best.into_values().map(|i| (hub, i)).collect()
}

/// Where each point goes, the game at (0, 0). Always the same for the same map; points already placed
/// (`known`, by path) start from there, so a new note does not shuffle the others.
pub fn layout(map: &NoteMap, known: &HashMap<String, (f64, f64)>) -> Vec<(f64, f64)> {
    let n = map.points.len();
    let mut pos: Vec<(f64, f64)> = vec![(0.0, 0.0); n];
    // First guess: a sunflower, kind by kind, so that lone notes of a kind stay together.
    let mut order: Vec<usize> = (0..n).filter(|i| !map.points[*i].hub).collect();
    order.sort_by_key(|i| {
        let k = map.points[*i].note.kind.as_deref().unwrap_or("note");
        memory::KINDS.iter().position(|x| *x == k)
    });
    let mut placed = 0;
    for (rank, i) in order.iter().enumerate() {
        pos[*i] = match known.get(&map.points[*i].note.path) {
            Some(p) => {
                placed += 1;
                *p
            }
            None => {
                let r = STEP * 0.9 * (rank as f64 + 1.0).sqrt();
                let a = rank as f64 * 2.399_963;
                (r * a.cos(), r * a.sin())
            }
        };
    }
    if n < 2 || (placed == order.len() && placed > 0) {
        return pos;
    }
    // Fruchterman-Reingold: every point pushes the others away, links pull, a light pull to the centre
    // (stronger up and down: the page is wider than tall).
    let rounds = if n > 250 { 160 } else { 320 };
    let mut heat = STEP * if placed * 2 > n { 0.3 } else { 1.2 };
    let cool = (2.0 / heat).powf(1.0 / rounds as f64);
    for _ in 0..rounds {
        let mut push = vec![(0.0, 0.0); n];
        for i in 0..n {
            for j in i + 1..n {
                let (dx, dy) = apart(pos[i], pos[j], i);
                let d2 = (dx * dx + dy * dy).max(1.0);
                let f = STEP * STEP / d2;
                push[i].0 += dx * f;
                push[i].1 += dy * f;
                push[j].0 -= dx * f;
                push[j].1 -= dy * f;
            }
        }
        for (list, length) in [(&map.links, 1.25), (&map.ties, 1.8)] {
            for (a, b) in list {
                let (dx, dy) = apart(pos[*a], pos[*b], *a);
                let f = (dx * dx + dy * dy).sqrt() / (STEP * length);
                push[*a].0 -= dx * f;
                push[*a].1 -= dy * f;
                push[*b].0 += dx * f;
                push[*b].1 += dy * f;
            }
        }
        for i in 0..n {
            if map.points[i].hub {
                continue;
            }
            let (px, py) = (push[i].0 - pos[i].0 * 0.10, push[i].1 - pos[i].1 * 0.36);
            let len = (px * px + py * py).sqrt().max(0.01);
            let go = len.min(heat) / len;
            pos[i].0 += px * go;
            pos[i].1 += py * go;
        }
        heat *= cool;
    }
    // Then nobody sits on anybody.
    for _ in 0..40 {
        let mut moved = false;
        for i in 0..n {
            for j in i + 1..n {
                let room = if map.points[i].hub || map.points[j].hub {
                    ROOM * 1.4
                } else {
                    ROOM
                };
                let (dx, dy) = apart(pos[i], pos[j], i);
                let d = (dx * dx + dy * dy).sqrt();
                if d >= room {
                    continue;
                }
                moved = true;
                let (ux, uy) = (dx / d, dy / d);
                let gap = room - d + 0.5;
                let (gi, gj) = match (map.points[i].hub, map.points[j].hub) {
                    (true, _) => (0.0, gap),
                    (_, true) => (gap, 0.0),
                    _ => (gap / 2.0, gap / 2.0),
                };
                pos[i].0 += ux * gi;
                pos[i].1 += uy * gi;
                pos[j].0 -= ux * gj;
                pos[j].1 -= uy * gj;
            }
        }
        if !moved {
            break;
        }
    }
    pos
}

/// From `b` to `a`; two points at the same place are told apart by `seed`.
fn apart(a: (f64, f64), b: (f64, f64), seed: usize) -> (f64, f64) {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    if dx * dx + dy * dy < 0.01 {
        let t = seed as f64 * 1.7;
        return (t.cos(), t.sin());
    }
    (dx, dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, Connection, Environment) {
        let d = tempfile::tempdir().unwrap();
        let env = Environment::new("main", &d.path().to_string_lossy());
        std::fs::create_dir_all(env.memory_root()).unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let file = |path: &str, kind: &str, game: Option<&str>, body: &str| {
            let f = env.memory_root().join(format!("{path}.md"));
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            let game = game.map(|g| format!("game: {g}\n")).unwrap_or_default();
            std::fs::write(f, format!("---\n{game}kind: {kind}\n---\n\n{body}\n")).unwrap();
        };
        let g = Some("boat");
        file("boat/Boat", "index", g, "[[Shop]] [[Data]] [[Alone]]");
        file("boat/Modules", "index", g, "[[Data]]");
        file(
            "boat/Shop",
            "system",
            g,
            "Uses [[Data]] and [[Prices]]. See [[Rules]].",
        );
        file("boat/Prices", "decision", g, "Of the [[Shop]].");
        file("boat/Alone", "lesson", g, "Nothing.");
        file("boat/modules/Data", "module", g, "return {}");
        file("_shared/Rules", "lesson", None, "Everywhere.");
        file("_shared/Unrelated", "lesson", None, "Everywhere.");
        file("_equipe/lea/rapports/r1", "report", g, "[[Shop]] is done.");
        file("kart/Shop2", "system", Some("kart"), "[[boat/Shop]]");
        memory::sync(&conn, &env).unwrap();
        (d, conn, env)
    }

    fn names(m: &NoteMap) -> Vec<&str> {
        m.points.iter().map(|p| p.note.title.as_str()).collect()
    }

    #[test]
    fn a_game_and_its_links() {
        let (_d, conn, env) = vault();
        let hidden = BTreeSet::from(["report".to_string()]);
        let m = build(&conn, &env, "boat", "boat/Boat", &hidden, 100).unwrap();
        assert_eq!(
            names(&m),
            ["Rules", "Alone", "Boat", "Prices", "Shop", "Data"]
        );
        let linked: Vec<(&str, &str)> = m
            .links
            .iter()
            .map(|(a, b)| (names(&m)[*a], names(&m)[*b]))
            .collect();
        // Shop ↔ Prices is written twice and counts once; the index's links do not count.
        assert_eq!(linked.len(), 3, "{linked:?}");
        let shop = m.points.iter().find(|p| p.note.title == "Shop").unwrap();
        assert_eq!(shop.degree, 3);
        // Two groups hang from the game: the shop's (by the shop) and the lone lesson.
        let tied: BTreeSet<&str> = m.ties.iter().map(|(_, b)| names(&m)[*b]).collect();
        assert_eq!(tied, BTreeSet::from(["Shop", "Alone"]));
        assert!(m.ties.iter().all(|(a, _)| m.points[*a].hub));

        let all = build(&conn, &env, "boat", "boat/Boat", &BTreeSet::new(), 100).unwrap();
        assert!(names(&all).contains(&"r1"));
        let few = build(&conn, &env, "boat", "boat/Boat", &hidden, 3).unwrap();
        assert_eq!((few.points.len(), few.left_out), (3, 3));
        assert!(names(&few).contains(&"Boat") && names(&few).contains(&"Shop"));
    }

    #[test]
    fn points_have_room_and_stay_put() {
        let (_d, conn, env) = vault();
        let m = build(&conn, &env, "boat", "boat/Boat", &BTreeSet::new(), 100).unwrap();
        let p = layout(&m, &HashMap::new());
        assert_eq!(p, layout(&m, &HashMap::new()));
        let hub = m.points.iter().position(|x| x.hub).unwrap();
        assert_eq!(p[hub], (0.0, 0.0));
        for i in 0..p.len() {
            assert!(p[i].0.is_finite() && p[i].1.is_finite());
            for j in i + 1..p.len() {
                let d = ((p[i].0 - p[j].0).powi(2) + (p[i].1 - p[j].1).powi(2)).sqrt();
                assert!(d > ROOM * 0.9, "{i} and {j} are {d} apart");
            }
        }
        let known: HashMap<String, (f64, f64)> = m
            .points
            .iter()
            .zip(&p)
            .map(|(x, p)| (x.note.path.clone(), *p))
            .collect();
        assert_eq!(layout(&m, &known), p);
    }

    #[test]
    fn summaries_count_kinds() {
        let (_d, conn, env) = vault();
        let s = summaries(&conn, &env).unwrap();
        let boat = &s["boat"];
        assert_eq!(boat.kinds["index"], 2);
        assert_eq!(boat.about_game(), 4);
        assert!(boat.latest.is_some());
        assert_eq!(s["kart"].about_game(), 1);
    }
}
