//! An employee's look in the office: what they wear, their hair, their skin, their glasses.
//!
//! Drawn at random when they are hired and kept in `apparence.json` in their folder, so they look
//! the same from one day to the next (an employee hired before this file existed gets one the first
//! time the office shows them). The office draws it (rovibe-gtk `office.rs`); this module only
//! chooses, and keeps a shirt from melting into the wall behind it: [`shirt_on`] never gives a shirt
//! close to the colour it is drawn on.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file in the employee's folder.
pub const FILE: &str = "apparence.json";

/// Shirt colours (Rétro 70, plus a few calmer ones so a team of ten does not look like a uniform).
pub const SHIRTS: [u32; 16] = [
    0xe8622c, // orange
    0x2f7f7a, // teal
    0xf2b33d, // mustard
    0xc8341c, // red
    0x8f9a45, // olive
    0x5d8a8a, // sage
    0x2e3f5c, // navy
    0x7a3b5e, // plum
    0xd9798a, // pink
    0x7fb3c8, // sky
    0x3f5f3a, // forest
    0x7c2a2a, // burgundy
    0xa58bb5, // lilac
    0xf3e3c3, // cream
    0x6b3e22, // brown
    0x34302c, // charcoal
];

pub const SKINS: [u32; 7] = [
    0xffdbac, 0xf1c27d, 0xe0ac69, 0xc68642, 0xa86b3c, 0x8d5524, 0x5c3a21,
];

pub const HAIRS: [u32; 8] = [
    0x2a1a10, 0x6b3e22, 0xa0522d, 0xe8c07d, 0x8a8a8a, 0xc8341c, 0x1c1c2e, 0xf3e3c3,
];

/// What they wear on top.
pub const TOPS: [&str; 10] = [
    "tshirt",  // short sleeves
    "ringer",  // t-shirt with a collar and cuffs of the second colour
    "stripes", // sailor stripes
    "polo",    // collar and two buttons
    "graphic", // a sun on the chest
    "hoodie",  // hood behind the head, pocket, strings
    "turtleneck",
    "overalls",  // a bib in the shirt colour over a top of the second colour
    "shirt_tie", // shirt and tie
    "cardigan",  // open over a cream top
];

pub const HAIRSTYLES: [&str; 9] = [
    "short", "long", "bun", "afro", "bald", "mohawk", "ponytail", "curly", "fringe",
];

/// Glasses, a beard, a headband… or nothing (it comes up more often).
pub const EXTRAS: [&str; 9] = [
    "none",
    "none",
    "glasses",
    "round_glasses",
    "beard",
    "moustache",
    "headband",
    "freckles",
    "earrings",
];

/// Indices into the lists above (taken modulo their length, so an old file stays valid if a list
/// grows). `seed` moves what is not stored (the blink, the bob) and the interns' looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub top: usize,
    #[serde(default)]
    pub shirt: usize,
    /// Second colour: stripes, collar, tie, the top under the overalls.
    #[serde(default)]
    pub accent: usize,
    #[serde(default)]
    pub skin: usize,
    #[serde(default)]
    pub hair: usize,
    #[serde(default)]
    pub hairstyle: usize,
    #[serde(default)]
    pub extra: usize,
}

/// A small, good enough generator (splitmix64).
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A fresh random seed (the standard library's hasher keys are random per process).
fn random_seed() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.write_u32(std::process::id());
    h.finish()
}

impl Look {
    /// The look that `seed` gives: the same seed, the same look.
    pub fn from_seed(seed: u64) -> Look {
        let mut d = Dice(seed);
        let shirt = d.pick(SHIRTS.len());
        // A second colour that stands out from the first.
        let mut accent = d.pick(SHIRTS.len());
        for _ in 0..SHIRTS.len() {
            if distance(SHIRTS[accent], SHIRTS[shirt]) >= MIN_DISTANCE {
                break;
            }
            accent = (accent + 1) % SHIRTS.len();
        }
        Look {
            seed,
            top: d.pick(TOPS.len()),
            shirt,
            accent,
            skin: d.pick(SKINS.len()),
            hair: d.pick(HAIRS.len()),
            hairstyle: d.pick(HAIRSTYLES.len()),
            extra: d.pick(EXTRAS.len()),
        }
    }

    /// A new look, at random.
    pub fn random() -> Look {
        Look::from_seed(random_seed())
    }

    pub fn top(&self) -> &'static str {
        TOPS[self.top % TOPS.len()]
    }
    pub fn hairstyle(&self) -> &'static str {
        HAIRSTYLES[self.hairstyle % HAIRSTYLES.len()]
    }
    pub fn extra(&self) -> &'static str {
        EXTRAS[self.extra % EXTRAS.len()]
    }
    pub fn skin_rgb(&self) -> u32 {
        SKINS[self.skin % SKINS.len()]
    }
    pub fn hair_rgb(&self) -> u32 {
        HAIRS[self.hair % HAIRS.len()]
    }

    /// Their shirt colour when drawn in front of `behind` (the wall of their office, the sofa…):
    /// theirs if it stands out from all of them, otherwise the next colour of the list that does.
    pub fn shirt_on(&self, behind: &[u32]) -> u32 {
        shirt_on(self.shirt, behind)
    }

    /// The second colour, kept away from the shirt and from what is behind.
    pub fn accent_on(&self, behind: &[u32]) -> u32 {
        let shirt = self.shirt_on(behind);
        let mut avoid = behind.to_vec();
        avoid.push(shirt);
        shirt_on(self.accent, &avoid)
    }

    /// An intern of this employee: their own face and hair, the same colours as their boss.
    pub fn intern(&self, k: usize) -> Look {
        let mut l = Look::from_seed(self.seed ^ (0x5151_u64.wrapping_mul(k as u64 + 1)));
        l.shirt = self.shirt;
        l.accent = self.accent;
        l
    }
}

/// Colours closer than this (CIE76 ΔE in Lab) read as the same at a glance on the office's walls.
pub const MIN_DISTANCE: f64 = 35.0;

/// The colour of `SHIRTS[index]`, or of the first one after it that stands out from every colour
/// in `behind`. When none does (it cannot happen with the office's walls), the one that stands out
/// the most.
pub fn shirt_on(index: usize, behind: &[u32]) -> u32 {
    let n = SHIRTS.len();
    let far = |c: u32| {
        behind
            .iter()
            .map(|b| distance(c, *b))
            .fold(f64::INFINITY, f64::min)
    };
    for k in 0..n {
        let c = SHIRTS[(index + k) % n];
        if far(c) >= MIN_DISTANCE {
            return c;
        }
    }
    SHIRTS
        .iter()
        .copied()
        .max_by(|a, b| far(*a).total_cmp(&far(*b)))
        .unwrap_or(SHIRTS[0])
}

fn lab(c: u32) -> (f64, f64, f64) {
    let lin = |v: u32| {
        let v = v as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin((c >> 16) & 0xff), lin((c >> 8) & 0xff), lin(c & 0xff));
    let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
    let f = |t: f64| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
}

/// How different two colours look (CIE76 ΔE).
pub fn distance(a: u32, b: u32) -> f64 {
    let (l1, a1, b1) = lab(a);
    let (l2, a2, b2) = lab(b);
    ((l1 - l2).powi(2) + (a1 - a2).powi(2) + (b1 - b2).powi(2)).sqrt()
}

/// Reads the look kept in the employee's folder `dir`.
pub fn read(dir: &Path) -> Option<Look> {
    let text = std::fs::read_to_string(dir.join(FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Writes `look` in the employee's folder `dir`.
pub fn write(dir: &Path, look: &Look) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(look).map_err(std::io::Error::other)?;
    crate::util::write_atomic(&dir.join(FILE), format!("{text}\n").as_bytes())
}

/// The employee's look: the one kept in their folder, or a new one drawn at random and kept (when
/// the folder can be written; otherwise one that stays the same for this folder).
pub fn get(dir: &Path) -> Look {
    if let Some(l) = read(dir) {
        return l;
    }
    if !dir.is_dir() {
        return Look::from_seed(path_seed(dir));
    }
    let l = Look::random();
    match write(dir, &l) {
        Ok(()) => l,
        Err(_) => Look::from_seed(path_seed(dir)),
    }
}

/// Draws a new look for the employee in `dir` and keeps it.
pub fn reroll(dir: &Path) -> std::io::Result<Look> {
    let mut l = Look::random();
    // Not the same clothes again.
    if let Some(old) = read(dir) {
        while l.top == old.top && l.shirt == old.shirt {
            l = Look::random();
        }
    }
    write(dir, &l)?;
    Ok(l)
}

fn path_seed(dir: &Path) -> u64 {
    dir.to_string_lossy()
        .bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The office's backgrounds (rovibe-gtk office.rs: WALLS, the break room and its sofa).
    const BACKGROUNDS: [u32; 5] = [0xe8a23a, 0xd9643a, 0x8f9a45, 0x5d8a8a, 0xe8622c];

    #[test]
    fn a_shirt_never_melts_into_its_wall() {
        for bg in BACKGROUNDS {
            for i in 0..SHIRTS.len() * 2 {
                let c = shirt_on(i, &[bg]);
                assert!(
                    distance(c, bg) >= MIN_DISTANCE,
                    "shirt {c:06x} on {bg:06x}: {}",
                    distance(c, bg)
                );
            }
        }
        // The same colour as the wall is the worst case.
        assert_ne!(shirt_on(4, &[0x8f9a45]), 0x8f9a45);
        // A shirt that stands out keeps its colour.
        assert_eq!(shirt_on(6, &[0xe8a23a]), SHIRTS[6]);
    }

    #[test]
    fn accent_stands_out_from_shirt_and_wall() {
        for seed in 0..500u64 {
            let l = Look::from_seed(seed);
            for bg in BACKGROUNDS {
                let s = l.shirt_on(&[bg]);
                let a = l.accent_on(&[bg]);
                assert!(distance(a, s) >= MIN_DISTANCE);
                assert!(distance(a, bg) >= MIN_DISTANCE);
            }
        }
    }

    #[test]
    fn looks_vary() {
        let looks: Vec<Look> = (0..60).map(|_| Look::random()).collect();
        let tops: std::collections::HashSet<_> = looks.iter().map(|l| l.top).collect();
        let shirts: std::collections::HashSet<_> = looks.iter().map(|l| l.shirt).collect();
        let hair: std::collections::HashSet<_> = looks.iter().map(|l| l.hairstyle).collect();
        assert!(tops.len() >= 6, "{tops:?}");
        assert!(shirts.len() >= 8, "{shirts:?}");
        assert!(hair.len() >= 5, "{hair:?}");
        assert_eq!(Look::from_seed(42), Look::from_seed(42));
    }

    #[test]
    fn kept_in_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let first = get(d.path());
        assert!(d.path().join(FILE).is_file());
        assert_eq!(get(d.path()), first);
        let again = reroll(d.path()).unwrap();
        assert!(again.top != first.top || again.shirt != first.shirt);
        assert_eq!(get(d.path()), again);
        // An old or partial file still reads.
        std::fs::write(d.path().join(FILE), r#"{"top": 3, "shirt": 99}"#).unwrap();
        let l = get(d.path());
        assert_eq!(l.top(), "polo");
        assert!(SHIRTS.contains(&l.shirt_on(&[])));
    }

    #[test]
    fn interns_wear_the_boss_colours() {
        let boss = Look::from_seed(9);
        let i = boss.intern(0);
        assert_eq!((i.shirt, i.accent), (boss.shirt, boss.accent));
        assert_ne!(boss.intern(0), boss.intern(1));
    }
}
