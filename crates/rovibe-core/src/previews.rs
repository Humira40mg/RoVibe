//! Previews and metadata of library assets (plan §6.3): audio duration and waveform PNG (decoded in
//! Rust with symphonia), image size and downscaled PNG, 3D renders by Blender in the background with
//! the Workbench engine (CPU, so it never needs the `gpu` lock).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use image::{GenericImageView, Rgba, RgbaImage};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const WAVE_W: u32 = 480;
pub const WAVE_H: u32 = 96;
pub const THUMB: u32 = 256;

/// Decodes a whole audio file: duration and peak envelope (one value per 10 ms).
pub struct Audio {
    pub duration_ms: i64,
    pub sample_rate: u32,
    pub channels: usize,
    pub peaks: Vec<f32>,
}

pub fn decode_audio(path: &Path) -> anyhow::Result<Audio> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .with_context(|| format!("{}: unsupported audio format", path.display()))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .context("no audio track")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("no decoder for this codec")?;
    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(0);
    // The container's frame count (Ogg: last granule position) is exact; decoding may skip a bad packet.
    let declared_frames = track.codec_params.n_frames;
    let mut channels = track.codec_params.channels.map(|c| c.count()).unwrap_or(0);

    let mut frames: u64 = 0;
    let mut peaks = Vec::new();
    let mut block_peak = 0f32;
    let mut block_len = 0usize;
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(e).context("reading audio"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_)) => continue,
            Err(e) => return Err(e).context("decoding audio"),
        };
        let spec = *decoded.spec();
        sample_rate = spec.rate;
        channels = spec.channels.count().max(1);
        let cap = decoded.capacity() as u64;
        let sb = match &mut buf {
            Some(b) if b.capacity() as u64 >= cap * channels as u64 => b,
            _ => buf.insert(SampleBuffer::<f32>::new(cap, spec)),
        };
        sb.copy_interleaved_ref(decoded);
        let block = (sample_rate as usize / 100).max(1);
        for frame in sb.samples().chunks(channels) {
            let v = frame.iter().fold(0f32, |m, s| m.max(s.abs()));
            block_peak = block_peak.max(v);
            block_len += 1;
            if block_len == block {
                peaks.push(block_peak);
                block_peak = 0.0;
                block_len = 0;
            }
            frames += 1;
        }
    }
    if block_len > 0 {
        peaks.push(block_peak);
    }
    if sample_rate == 0 || frames == 0 {
        bail!("{}: no audio decoded", path.display());
    }
    let frames = declared_frames.filter(|n| *n > 0).unwrap_or(frames);
    Ok(Audio {
        duration_ms: (frames * 1000 / sample_rate as u64) as i64,
        sample_rate,
        channels,
        peaks,
    })
}

/// Draws the waveform of `peaks` as a transparent PNG.
pub fn waveform_png(peaks: &[f32], out: &Path) -> anyhow::Result<()> {
    let mut img = RgbaImage::new(WAVE_W, WAVE_H);
    let max = peaks.iter().fold(0f32, |m, p| m.max(*p)).max(1e-4);
    let mid = WAVE_H as f32 / 2.0;
    for x in 0..WAVE_W {
        let a = (x as usize * peaks.len()) / WAVE_W as usize;
        let b = (((x + 1) as usize * peaks.len()) / WAVE_W as usize).max(a + 1);
        let v = peaks
            .get(a..b.min(peaks.len()))
            .unwrap_or(&[])
            .iter()
            .fold(0f32, |m, p| m.max(*p))
            / max;
        let half = (v * (mid - 1.0)).max(0.5);
        let (y0, y1) = ((mid - half).floor() as u32, (mid + half).ceil() as u32);
        for y in y0..y1.min(WAVE_H) {
            img.put_pixel(x, y, Rgba([0x6c, 0x9e, 0xf8, 0xff]));
        }
    }
    save_png(&img, out)
}

/// Image size, and a downscaled PNG (at most `THUMB` pixels a side).
pub fn image_preview(path: &Path, out: Option<&Path>) -> anyhow::Result<(u32, u32)> {
    let img = image::ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("{}: unsupported image", path.display()))?;
    let (w, h) = img.dimensions();
    if let Some(out) = out {
        let t = if w > THUMB || h > THUMB {
            img.thumbnail(THUMB, THUMB)
        } else {
            img
        };
        save_png(&t.to_rgba8(), out)?;
    }
    Ok((w, h))
}

fn save_png(img: &RgbaImage, out: &Path) -> anyhow::Result<()> {
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = out.with_extension("png.tmp");
    img.save_with_format(&tmp, image::ImageFormat::Png)
        .with_context(|| format!("writing {}", out.display()))?;
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// Model formats Blender can import here.
pub const BLENDER_FORMATS: [&str; 7] = ["fbx", "obj", "glb", "gltf", "stl", "dae", "blend"];

const BLENDER_SCRIPT: &str = r#"
import bpy, sys, math
from mathutils import Vector
argv = sys.argv[sys.argv.index("--") + 1:]
src, prefix = argv[0], argv[1]
ext = src.lower().rsplit(".", 1)[-1]
if ext != "blend":
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if ext == "fbx":
        bpy.ops.import_scene.fbx(filepath=src)
    elif ext == "obj":
        bpy.ops.wm.obj_import(filepath=src)
    elif ext in ("glb", "gltf"):
        bpy.ops.import_scene.gltf(filepath=src)
    elif ext == "stl":
        try:
            bpy.ops.wm.stl_import(filepath=src)
        except AttributeError:
            bpy.ops.import_mesh.stl(filepath=src)
    elif ext == "dae":
        bpy.ops.wm.collada_import(filepath=src)
scene = bpy.context.scene
meshes = [o for o in scene.objects if o.type == "MESH" and not o.hide_render]
if not meshes:
    print("ROVIBE_ERROR=no mesh")
    sys.exit(0)
dg = bpy.context.evaluated_depsgraph_get()
polys = 0
lo = Vector((1e30, 1e30, 1e30)); hi = Vector((-1e30, -1e30, -1e30))
for o in meshes:
    polys += len(o.evaluated_get(dg).data.polygons)
    for c in o.bound_box:
        w = o.matrix_world @ Vector(c)
        lo = Vector((min(lo[i], w[i]) for i in range(3)))
        hi = Vector((max(hi[i], w[i]) for i in range(3)))
print("ROVIBE_POLYCOUNT=%d" % polys)
corners = [o.matrix_world @ Vector(c) for o in meshes for c in o.bound_box]
center = (lo + hi) / 2
radius = max((hi - lo).length / 2, 1e-3)
cam_data = bpy.data.cameras.new("rovibe_cam")
cam_data.sensor_fit = "HORIZONTAL"
cam = bpy.data.objects.new("rovibe_cam", cam_data)
scene.collection.objects.link(cam)
scene.camera = cam
cam_data.clip_start = radius / 1000
cam_data.clip_end = radius * 100
scene.render.engine = "BLENDER_WORKBENCH"
scene.display.shading.light = "STUDIO"
scene.display.shading.color_type = "TEXTURE"
scene.render.film_transparent = True
scene.render.resolution_x = scene.render.resolution_y = 256
scene.render.resolution_percentage = 100
scene.render.image_settings.file_format = "PNG"
# Square image: the same field of view both ways. Keep 8 % of margin on each side.
t = math.tan(cam_data.angle / 2) * 0.84
for i, az in enumerate((45, 135, 225, 315)):
    a, e = math.radians(az), math.radians(25)
    d = Vector((math.cos(a) * math.cos(e), math.sin(a) * math.cos(e), math.sin(e)))
    fwd = -d
    right = fwd.cross(Vector((0, 0, 1))).normalized()
    up = right.cross(fwd)
    # Closest distance at which every bounding-box corner is inside the frame for this view.
    dist = radius * 0.1
    for c in corners:
        v = c - center
        z = v.dot(d)
        dist = max(dist, abs(v.dot(right)) / t + z, abs(v.dot(up)) / t + z)
    cam.location = center + d * dist
    cam.rotation_euler = fwd.to_track_quat("-Z", "Y").to_euler()
    scene.render.filepath = "%s_%d.png" % (prefix, i)
    bpy.ops.render.render(write_still=True)
print("ROVIBE_DONE")
"#;

/// Renders a model from 4 angles into one 2×2 PNG. Returns the polygon count.
pub fn model_preview(blender: &Path, src: &Path, out: &Path) -> anyhow::Result<Option<i64>> {
    let work = tempdir_in(out.parent().unwrap_or(Path::new("/tmp")))?;
    let script = work.join("render.py");
    std::fs::write(&script, BLENDER_SCRIPT)?;
    let prefix = work.join("view");
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut cmd = Command::new(blender);
    cmd.args(["-b", "--factory-startup"]);
    if ext == "blend" {
        cmd.arg(src);
    }
    cmd.arg("-P")
        .arg(&script)
        .arg("--")
        .arg(src)
        .arg(&prefix)
        .stdin(std::process::Stdio::null());
    let res = cmd.output();
    let cleanup = || {
        let _ = std::fs::remove_dir_all(&work);
    };
    let o = match res {
        Ok(o) => o,
        Err(e) => {
            cleanup();
            return Err(e).with_context(|| format!("running {}", blender.display()));
        }
    };
    let stdout = String::from_utf8_lossy(&o.stdout);
    let polys = stdout
        .lines()
        .find_map(|l| l.strip_prefix("ROVIBE_POLYCOUNT="))
        .and_then(|v| v.trim().parse().ok());
    if let Some(err) = stdout.lines().find_map(|l| l.strip_prefix("ROVIBE_ERROR=")) {
        cleanup();
        bail!("{}: {err}", src.display());
    }
    let mut sheet = RgbaImage::new(512, 512);
    let mut any = false;
    for i in 0..4u32 {
        let f = work.join(format!("view_{i}.png"));
        if let Ok(img) = image::open(&f) {
            image::imageops::overlay(
                &mut sheet,
                &img.to_rgba8(),
                (i % 2 * 256) as i64,
                (i / 2 * 256) as i64,
            );
            any = true;
        }
    }
    cleanup();
    if !any {
        let tail: String = String::from_utf8_lossy(&o.stderr)
            .lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .join(" | ");
        bail!("{}: Blender rendered nothing ({tail})", src.display());
    }
    save_png(&sheet, out)?;
    Ok(polys)
}

fn tempdir_in(parent: &Path) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    for n in 0..1000 {
        let d = parent.join(format!(".render-{}-{n}", std::process::id()));
        if std::fs::create_dir(&d).is_ok() {
            return Ok(d);
        }
    }
    bail!("cannot create a work folder in {}", parent.display())
}

#[cfg(test)]
pub(crate) mod testdata {
    use std::path::Path;

    /// A mono 16-bit WAV of `ms` milliseconds (a 440 Hz sine).
    pub fn wav(path: &Path, ms: u32) {
        let rate = 22050u32;
        let n = rate * ms / 1000;
        let mut data = Vec::with_capacity(n as usize * 2);
        for i in 0..n {
            let s =
                ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16;
            data.extend_from_slice(&s.to_le_bytes());
        }
        let mut f = Vec::new();
        f.extend_from_slice(b"RIFF");
        f.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes()); // PCM
        f.extend_from_slice(&1u16.to_le_bytes()); // mono
        f.extend_from_slice(&rate.to_le_bytes());
        f.extend_from_slice(&(rate * 2).to_le_bytes());
        f.extend_from_slice(&2u16.to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        std::fs::write(path, f).unwrap();
    }

    pub fn png(path: &Path, w: u32, h: u32, seed: u8) {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x as u8).wrapping_add(seed), y as u8, seed, 255])
        });
        img.save(path).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_duration_and_waveform() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("beep.wav");
        testdata::wav(&f, 1500);
        let a = decode_audio(&f).unwrap();
        assert!((a.duration_ms - 1500).abs() <= 1, "{}", a.duration_ms);
        assert!((150..=151).contains(&a.peaks.len()));
        let out = dir.path().join("p/w.png");
        waveform_png(&a.peaks, &out).unwrap();
        let img = image::open(&out).unwrap();
        assert_eq!(img.dimensions(), (WAVE_W, WAVE_H));
    }

    #[test]
    fn image_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("big.png");
        testdata::png(&f, 1024, 512, 3);
        let out = dir.path().join("t.png");
        assert_eq!(image_preview(&f, Some(&out)).unwrap(), (1024, 512));
        assert_eq!(image::open(&out).unwrap().dimensions(), (256, 128));
    }
}
