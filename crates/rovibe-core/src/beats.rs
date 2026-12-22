//! The rhythm of a music: tempo, beats, bars, and where it gets loud. The video editor cuts on it
//! (video.rs).
//!
//! Onsets come from the spectral flux (how much each frequency band rises from one frame to the next), the
//! tempo from their autocorrelation, and the beats from dynamic programming over both (Ellis, "Beat tracking
//! by dynamic programming", 2007). Music made with a computer keeps one tempo: when a perfectly regular
//! grid explains the beats, that grid is used, so cuts never wobble.

use serde::{Deserialize, Serialize};

/// Sample rate the analysis works at (mono).
pub const RATE: u32 = 22_050;
const WIN: usize = 1024;
const HOP: usize = 256;
const BANDS: usize = 36;
/// Beats in a bar. Nearly every game music is in 4/4; another metre only moves the bar lines.
pub const BAR: usize = 4;

/// What the analysis found. Times are in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rhythm {
    pub bpm: f64,
    pub seconds: f64,
    pub beats: Vec<f64>,
    /// Index in `beats` of the first beat of the first whole bar.
    pub first_bar: usize,
    /// Loudness of each bar, 0 (silence) to 9 (the loudest).
    pub energy: Vec<u8>,
    /// Bars (from 1) where the music suddenly gets bigger: the best places for the strongest shots.
    pub drops: Vec<usize>,
    /// The beats are evenly spaced.
    pub steady: bool,
}

impl Rhythm {
    /// Bars that are whole, and how many.
    pub fn bars(&self) -> usize {
        self.beats.len().saturating_sub(self.first_bar) / BAR
    }

    /// Index in `beats` of the first beat of `bar` (from 1).
    pub fn bar_beat(&self, bar: usize) -> usize {
        self.first_bar + bar.saturating_sub(1) * BAR
    }

    /// Time of a beat; `at` may fall between two beats (0.5 = half a beat later) or after the last one.
    pub fn time(&self, at: f64) -> f64 {
        let n = self.beats.len();
        if n < 2 {
            return at.max(0.0) * 60.0 / self.bpm.max(1.0);
        }
        let i = (at.max(0.0).floor() as usize).min(n - 2);
        self.beats[i] + (at - i as f64) * (self.beats[i + 1] - self.beats[i])
    }

    /// The bar where a video of `seconds` should start: the loudest stretch that long, preferring one that
    /// begins on a phrase (every 4 bars).
    pub fn best_start(&self, seconds: f64) -> usize {
        let bars = self.energy.len();
        let need = ((seconds * self.bpm / 60.0 / BAR as f64).ceil() as usize).max(1);
        if bars <= need {
            return 1;
        }
        let score = |b: usize| {
            let e: f64 = self.energy[b..b + need].iter().map(|e| *e as f64).sum();
            let phrase = if b % 4 == 0 { 0.4 } else { 0.0 };
            // A drop on the very first bar opens the video with its best moment.
            let drop = if self.drops.contains(&(b + 1)) {
                0.6
            } else {
                0.0
            };
            e / need as f64 + phrase + drop
        };
        (0..=bars - need)
            .map(|b| (b, score(b)))
            .fold(
                (0, f64::MIN),
                |best, x| if x.1 > best.1 + 1e-9 { x } else { best },
            )
            .0
            + 1
    }
}

/// In-place radix-2 FFT (`re.len()` is a power of two).
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let a = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (a.cos(), a.sin());
        for s in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (i, j) = (s + k, s + k + len / 2);
                let tr = re[j] * cr - im[j] * ci;
                let ti = re[j] * ci + im[j] * cr;
                re[j] = re[i] - tr;
                im[j] = im[i] - ti;
                re[i] += tr;
                im[i] += ti;
                let r = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = r;
            }
        }
        len <<= 1;
    }
}

/// Onset strength per frame: over all bands, and in the bass alone (kicks tell where bars start).
pub struct Onsets {
    pub all: Vec<f32>,
    pub bass: Vec<f32>,
}

/// Time of frame `i` (its middle, where an attack weighs most).
pub fn frame_time(i: f64) -> f64 {
    (i * HOP as f64 + WIN as f64 / 2.0) / RATE as f64
}

/// Onset strength of mono samples at [`RATE`].
pub fn onsets(x: &[f32]) -> Onsets {
    let hann: Vec<f32> = (0..WIN)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / WIN as f32).cos())
        .collect();
    // Band edges, evenly spaced to the ear between 40 Hz and 10 kHz.
    let bin = RATE as f32 / WIN as f32;
    let edges: Vec<usize> = (0..=BANDS)
        .map(|b| {
            let f = 40.0 * (10_000.0f32 / 40.0).powf(b as f32 / BANDS as f32);
            ((f / bin).round() as usize).clamp(1, WIN / 2)
        })
        .collect();
    let frames = x.len().saturating_sub(WIN) / HOP + usize::from(x.len() >= WIN);
    let mut out = Onsets {
        all: Vec::with_capacity(frames),
        bass: Vec::with_capacity(frames),
    };
    let mut prev = [0f32; BANDS];
    let (mut re, mut im) = (vec![0f32; WIN], vec![0f32; WIN]);
    for f in 0..frames {
        let s = &x[f * HOP..f * HOP + WIN];
        for i in 0..WIN {
            re[i] = s[i] * hann[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let (mut all, mut bass) = (0f32, 0f32);
        for b in 0..BANDS {
            let (lo, hi) = (edges[b], edges[b + 1].max(edges[b] + 1).min(WIN / 2 + 1));
            let e: f32 = (lo..hi).map(|k| re[k] * re[k] + im[k] * im[k]).sum();
            let v = (1.0 + 10.0 * e.sqrt()).ln();
            let up = if f == 0 { 0.0 } else { (v - prev[b]).max(0.0) };
            prev[b] = v;
            all += up;
            if edges[b] as f32 * bin < 160.0 {
                bass += up;
            }
        }
        out.all.push(all);
        out.bass.push(bass);
    }
    for v in [&mut out.all, &mut out.bass] {
        level(v);
    }
    out
}

/// Takes the local average off and scales to a deviation of 1.
fn level(v: &mut [f32]) {
    let half = (0.4 * RATE as f32 / HOP as f32) as usize;
    let mut sum = vec![0f64; v.len() + 1];
    for (i, x) in v.iter().enumerate() {
        sum[i + 1] = sum[i] + *x as f64;
    }
    let n = v.len();
    let mean: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(half), (i + half + 1).min(n));
            ((sum[b] - sum[a]) / (b - a) as f64) as f32
        })
        .collect();
    for (x, m) in v.iter_mut().zip(mean) {
        *x = (*x - m).max(0.0);
    }
    let sd = (v.iter().map(|x| (x * x) as f64).sum::<f64>() / n.max(1) as f64).sqrt() as f32;
    if sd > 1e-6 {
        v.iter_mut().for_each(|x| *x /= sd);
    }
}

/// Frames between two beats, from the autocorrelation of the onsets (its multiples count too), with a
/// preference for tempos near 120.
fn period(o: &[f32]) -> f64 {
    let fps = RATE as f64 / HOP as f64;
    // Attacks last a frame or two while a beat rarely lasts a whole number of frames: blurred a little,
    // they meet anyway.
    let at = |i: isize| o.get(i.max(0) as usize).copied().unwrap_or(0.0);
    let o: Vec<f32> = (0..o.len() as isize)
        .map(|i| (at(i - 2) + at(i + 2)) / 9.0 + (at(i - 1) + at(i + 1)) * 2.0 / 9.0 + at(i) / 3.0)
        .collect();
    let ac = |lag: usize| -> f64 {
        if lag >= o.len() {
            return 0.0;
        }
        let n = o.len() - lag;
        (0..n).map(|i| (o[i] * o[i + lag]) as f64).sum::<f64>() / n as f64
    };
    let (lo, hi) = (
        (fps * 60.0 / 200.0) as usize,
        (fps * 60.0 / 60.0).ceil() as usize,
    );
    let table: Vec<f64> = (0..=hi * 4 + 4).map(ac).collect();
    // The peak near a (fractional) lag: beats rarely last a whole number of frames.
    let near = |lag: f64| {
        let i = lag.round() as usize;
        (i.saturating_sub(1)..=i + 1)
            .filter_map(|k| table.get(k))
            .fold(0f64, |m, v| m.max(*v))
    };
    let plain = |l: f64| near(l) + 0.5 * near(2.0 * l) + 0.25 * near(4.0 * l);
    let mut best = (lo as f64, f64::MIN);
    for lag in lo..=hi {
        let bpm = 60.0 * fps / lag as f64;
        let w = (-0.5 * ((bpm / 120.0).log2() / 0.8).powi(2)).exp();
        let l = lag as f64;
        let s = w * plain(l);
        if s > best.1 {
            best = (l, s);
        }
    }
    // The preference settles between a tempo and its double, never between 116 and 174: a beat and a half
    // repeats too, but less well than the beat.
    let coarse = [2.0 / 3.0, 1.5, 0.75, 4.0 / 3.0]
        .iter()
        .map(|r| best.0 * r)
        .filter(|l| (lo as f64..=hi as f64).contains(l))
        .fold(
            best.0,
            |m, l| if plain(l) > plain(m) * 1.03 { l } else { m },
        );
    // Four beats further the same error is four times smaller.
    let c4 = (coarse * 4.0) as usize;
    let fine = (c4.saturating_sub(3)..=c4 + 3)
        .filter(|k| *k > 0 && *k + 1 < table.len())
        .max_by(|a, b| table[*a].total_cmp(&table[*b]))
        .unwrap_or(c4.max(1));
    let (a, b, c) = (table[fine - 1], table[fine], table[fine + 1]);
    let bend = a - 2.0 * b + c;
    let shift = if bend < 0.0 {
        (0.5 * (a - c) / bend).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (fine as f64 + shift) / 4.0
}

/// The frames of the beats: the path through the onsets whose steps stay close to `period`.
fn track(o: &[f32], period: f64) -> Vec<usize> {
    let n = o.len();
    const TIGHT: f64 = 100.0;
    let mut score = vec![0f64; n];
    let mut from = vec![usize::MAX; n];
    let (a, b) = (
        (period / 2.0).round().max(1.0) as usize,
        (period * 2.0).round() as usize,
    );
    for i in 0..n {
        let mut best = (0f64, usize::MAX);
        for d in a..=b.min(i) {
            let p = -TIGHT * ((d as f64 / period).ln()).powi(2) + score[i - d];
            if p > best.0 {
                best = (p, i - d);
            }
        }
        score[i] = o[i] as f64 + best.0;
        from[i] = best.1;
    }
    let tail = n.saturating_sub((period * 1.5) as usize);
    let Some(mut i) = (tail..n).max_by(|a, b| score[*a].total_cmp(&score[*b])) else {
        return vec![];
    };
    let mut out = vec![i];
    while from[i] != usize::MAX {
        i = from[i];
        out.push(i);
    }
    out.reverse();
    out
}

/// The regular grid (first beat, step, in frames) closest to the beats, and how far they are from it
/// (median, in frames). Beats of a silent stretch are free to drift: they do not count for much.
fn grid(beats: &[usize], o: &[f32], period: f64) -> (f64, f64, f64) {
    // Number each beat by the steps since the one before (a missed beat counts for two).
    let mut k = vec![0f64; beats.len()];
    for i in 1..beats.len() {
        k[i] = k[i - 1] + ((beats[i] - beats[i - 1]) as f64 / period).round().max(1.0);
    }
    let w: Vec<f64> = beats.iter().map(|b| o[*b] as f64 + 0.05).collect();
    let (mut start, mut step) = (beats[0] as f64, period);
    let mut keep = vec![true; beats.len()];
    for _ in 0..4 {
        let (mut s, mut sx, mut sy, mut sxx, mut sxy) = (0f64, 0f64, 0f64, 0f64, 0f64);
        for i in (0..beats.len()).filter(|i| keep[*i]) {
            let (x, y) = (k[i], beats[i] as f64);
            s += w[i];
            sx += w[i] * x;
            sy += w[i] * y;
            sxx += w[i] * x * x;
            sxy += w[i] * x * y;
        }
        let d = s * sxx - sx * sx;
        if d.abs() < 1e-9 {
            break;
        }
        step = (s * sxy - sx * sy) / d;
        start = (sy - step * sx) / s;
        for i in 0..beats.len() {
            keep[i] = (beats[i] as f64 - start - step * k[i]).abs() < 4.0;
        }
        if keep.iter().filter(|x| **x).count() * 2 < beats.len() {
            break;
        }
    }
    let mut off: Vec<f64> = (0..beats.len())
        .map(|i| (beats[i] as f64 - start - step * k[i]).abs())
        .collect();
    off.sort_by(f64::total_cmp);
    (start, step, off[off.len() / 2])
}

/// Rhythm of mono samples at [`RATE`]. `None` when there is too little to hear (under 4 s, or silence).
pub fn analyse(x: &[f32]) -> Option<Rhythm> {
    let seconds = x.len() as f64 / RATE as f64;
    if seconds < 4.0 {
        return None;
    }
    let o = onsets(x);
    if o.all.iter().all(|v| *v <= 0.0) {
        return None;
    }
    let p = period(&o.all);
    let raw = track(&o.all, p);
    if raw.len() < 8 {
        return None;
    }
    let (start, step, off) = grid(&raw, &o.all, p);
    let steady = off <= 2.0;
    let mut frames: Vec<f64> = if steady {
        // From the first beat that fits in the music to its end.
        // (a beat at the very start is heard in the first frame, a little late).
        let slack = WIN as f64 / 2.0 / HOP as f64 + 1.0;
        let first = start - ((start + slack) / step).floor() * step;
        (0..)
            .map(|i| first + i as f64 * step)
            .take_while(|f| frame_time(*f) < seconds)
            .collect()
    } else {
        raw.iter().map(|f| *f as f64).collect()
    };
    let step = if steady { step } else { p };
    if !steady {
        // Back to the start of the music (an intro without drums has no onsets to follow).
        while frames[0] - step > 0.0 {
            frames.insert(0, frames[0] - step);
        }
    }
    let at = |v: &[f32], f: f64| {
        let i = f.round() as usize;
        v[i.saturating_sub(1).min(v.len() - 1)..(i + 2).min(v.len())]
            .iter()
            .fold(0f32, |m, x| m.max(*x)) as f64
    };
    // The first beat of a bar carries the kick and the changes.
    let first_bar = (0..BAR)
        .map(|b| {
            let s: f64 = frames
                .iter()
                .skip(b)
                .step_by(BAR)
                .map(|f| 1.5 * at(&o.bass, *f) + at(&o.all, *f))
                .sum();
            (
                b,
                s / frames.iter().skip(b).step_by(BAR).count().max(1) as f64,
            )
        })
        .fold((0, f64::MIN), |m, x| if x.1 > m.1 * 1.02 { x } else { m })
        .0;
    let beats: Vec<f64> = frames.iter().map(|f| frame_time(*f).max(0.0)).collect();

    // Loudness per bar, in dB under the loudest one.
    let rms: Vec<f64> = beats[first_bar..]
        .chunks_exact(BAR)
        .map(|b| {
            let a = (b[0] * RATE as f64) as usize;
            let z = ((b[BAR - 1] + step * HOP as f64 / RATE as f64) * RATE as f64) as usize;
            let s = &x[a.min(x.len())..z.min(x.len())];
            (s.iter().map(|v| (*v * *v) as f64).sum::<f64>() / s.len().max(1) as f64).sqrt()
        })
        .collect();
    let max = rms.iter().fold(1e-9f64, |m, v| m.max(*v));
    let db: Vec<f64> = rms
        .iter()
        .map(|v| 20.0 * (v.max(1e-9) / max).log10())
        .collect();
    let energy: Vec<u8> = db
        .iter()
        .map(|d| (9.0 + d / 3.0).round().clamp(0.0, 9.0) as u8)
        .collect();
    // A drop: the next two bars are clearly louder than the two before, and nothing near rises more.
    let rise = |i: usize| {
        if i < 1 || i + 1 >= db.len() {
            return 0.0;
        }
        let before = (db[i - 1] + db[i.saturating_sub(2)]) / 2.0;
        ((db[i] + db[i + 1]) / 2.0).max(-40.0) - before.max(-40.0)
    };
    let drops = (0..db.len())
        .filter(|i| {
            let r = rise(*i);
            r >= 2.5
                && db[*i] > -6.0
                && (i.saturating_sub(3)..(i + 4).min(db.len())).all(|j| j == *i || rise(j) < r)
        })
        .map(|i| i + 1)
        .collect();
    Some(Rhythm {
        bpm: 60.0 * RATE as f64 / HOP as f64 / step,
        seconds,
        beats,
        first_bar,
        energy,
        drops,
        steady,
    })
}

/// The strongest moments of a recording (hits, explosions, coins…), in seconds, strongest first, at least
/// `gap` seconds apart.
pub fn hits(x: &[f32], max: usize, gap: f64) -> Vec<f64> {
    let o = onsets(x).all;
    let mut order: Vec<usize> = (1..o.len().saturating_sub(1))
        .filter(|i| o[*i] > 1.5 && o[*i] >= o[*i - 1] && o[*i] >= o[*i + 1])
        .collect();
    order.sort_by(|a, b| o[*b].total_cmp(&o[*a]));
    let mut out: Vec<f64> = vec![];
    for i in order {
        let t = frame_time(i as f64);
        if out.iter().all(|u| (u - t).abs() >= gap) {
            out.push(t);
            if out.len() == max {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod testmusic {
    use super::RATE;

    /// Drums at `bpm` for `seconds`: a kick on each beat (stronger on the first of the bar), a hat
    /// between, a chord that changes each bar. The first beat falls at `offset`; bars before `quiet` have no drums.
    pub fn drums(bpm: f64, seconds: f64, offset: f64, quiet: usize) -> Vec<f32> {
        let n = (seconds * RATE as f64) as usize;
        let mut x = vec![0f32; n];
        let beat = 60.0 / bpm;
        let mut noise = 12345u32;
        let mut k = 0;
        loop {
            let t = offset + k as f64 * beat / 2.0;
            let s = (t * RATE as f64) as usize;
            if s >= n {
                break;
            }
            let bar = k / 8;
            let loud = if bar >= quiet { 1.0 } else { 0.0 };
            if k % 2 == 0 {
                let g = if k % 8 == 0 { 0.9 } else { 0.45 } * loud;
                for i in 0..(0.12 * RATE as f64) as usize {
                    if s + i < n {
                        let u = i as f32 / RATE as f32;
                        x[s + i] += g
                            * (-u * 30.0).exp()
                            * (2.0 * std::f32::consts::PI * (55.0 + 60.0 * (-u * 40.0).exp()) * u)
                                .sin();
                    }
                }
            }
            for i in 0..(0.03 * RATE as f64) as usize {
                if s + i < n {
                    noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                    x[s + i] += 0.12
                        * loud
                        * ((noise >> 16) as f32 / 32768.0 - 1.0)
                        * (-(i as f32) / 120.0).exp();
                }
            }
            if k % 8 == 0 {
                let f = [220.0f32, 174.6, 261.6, 196.0][bar % 4];
                for i in 0..(beat * 4.0 * RATE as f64) as usize {
                    if s + i < n {
                        let u = i as f32 / RATE as f32;
                        x[s + i] += 0.05 * (2.0 * std::f32::consts::PI * f * u).sin();
                    }
                }
            }
            k += 1;
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tempo_beats_and_bars() {
        for (bpm, offset) in [
            (120.0, 0.5),
            (128.0, 0.21),
            (97.0, 0.8),
            (150.0, 0.0),
            (174.0, 0.3),
        ] {
            let r = analyse(&testmusic::drums(bpm, 40.0, offset, 0)).unwrap();
            assert!((r.bpm - bpm).abs() < 0.15, "{bpm}: found {}", r.bpm);
            assert!(r.steady);
            // Every true beat has one of ours within 20 ms, up to the end (no drift).
            let mut t = offset;
            while t < 39.0 {
                let near = r.beats.iter().fold(9f64, |m, b| m.min((b - t).abs()));
                assert!(near < 0.020, "{bpm}: beat at {t:.3} missed by {near:.3}");
                t += 60.0 / bpm;
            }
            // Bars start on the strong kick.
            let bar = 240.0 / bpm;
            let d = (r.beats[r.first_bar] - offset).rem_euclid(bar);
            assert!(d.min(bar - d) < 0.03, "{bpm}: bar off by {d:.3}");
        }
    }

    #[test]
    fn hears_where_the_music_drops() {
        let r = analyse(&testmusic::drums(120.0, 48.0, 0.0, 8)).unwrap();
        assert_eq!(r.drops, vec![9], "{:?}", r.energy);
        assert!(r.energy[2] < r.energy[12]);
        // 20 s from the drop.
        assert_eq!(r.best_start(20.0), 9);
        assert!((r.time(r.bar_beat(9) as f64) - 16.0).abs() < 0.03);
        assert!((r.time(r.bar_beat(9) as f64 + 0.5) - 16.25).abs() < 0.03);
    }

    #[test]
    fn silence_has_no_rhythm() {
        assert_eq!(analyse(&vec![0.0; RATE as usize * 10]), None);
        assert_eq!(analyse(&testmusic::drums(120.0, 2.0, 0.0, 0)), None);
    }

    #[test]
    fn hits_are_where_things_happen() {
        let mut x = vec![0f32; RATE as usize * 6];
        for t in [1.0f64, 3.5] {
            let s = (t * RATE as f64) as usize;
            for i in 0..2000 {
                x[s + i] = 0.8 * (i as f32 * 0.3).sin() * (-(i as f32) / 500.0).exp();
            }
        }
        let mut h = hits(&x, 4, 0.3);
        h.sort_by(f64::total_cmp);
        assert_eq!(h.len(), 2, "{h:?}");
        assert!(
            (h[0] - 1.0).abs() < 0.03 && (h[1] - 3.5).abs() < 0.03,
            "{h:?}"
        );
    }
}
