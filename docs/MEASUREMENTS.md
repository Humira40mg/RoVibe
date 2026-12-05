# Measurements

Reproduce with `scripts/measure.sh` (X11 session, `xdotool`). It starts the window, opens 0, 1 and 3 terminals
with Ctrl+Shift+T, prints RSS and PSS (`/proc/<pid>/smaps_rollup`), the idle CPU over 10 s, and the idle memory of
`rovibe mcp`. PSS splits shared libraries between the processes using them, so it is the fairer number.

```bash
cargo build --release
scripts/measure.sh                                            # RoVibe, default GTK renderer
GSK_RENDERER=cairo CLI_BIN=none scripts/measure.sh            # RoVibe, Cairo renderer
(cd proto/egui-term && cargo build --release)
CLI_BIN=none scripts/measure.sh proto/egui-term/target/release/egui-term egui-term
```

## Phase 1 — cloud container (2026-12-05)

Ubuntu 24.04, Xvfb, **software OpenGL (llvmpipe), no GPU**, GTK 4.14, libadwaita 1.5, VTE 0.76, release builds.
Software GL inflates the GL numbers; the numbers that matter are the ones from the target machine (below).

| | 0 terminals | 1 terminal | 3 terminals | idle CPU / 10 s | window shown |
|---|---|---|---|---|---|
| RoVibe, GTK default renderer (GL) | 174.5 MB PSS (196.9 RSS) | 183.5 (206.5) | 184.1 (207.1) | 20 ms | 252 ms |
| RoVibe, `GSK_RENDERER=cairo` | **99.1 MB PSS** (122.1 RSS) | 106.0 (131.0) | 106.1 (131.0) | 10 ms | < 100 ms |
| egui + egui_term prototype (glow) | 87.1 MB PSS (109.7 RSS) | 87.1 (109.7) | 89.8 (112.6) | 0 ms | 65 ms |
| `rovibe mcp`, idle | **4.0 MB PSS** (5.9 RSS) | | | | |

Binary sizes: `rovibe` 4.9 MB, `rovibe-app` 3.0 MB (stripped, LTO).
`ldd rovibe` shows no GUI library (checked by `crates/rovibe-cli/tests/no_gui_libs.rs`).

Reading:

- Each extra VTE terminal costs ~0.3 MB once the first one is loaded (~7–9 MB for the first: VTE's fonts and
  caches). Scrollback lives in VTE's compressed on-disk buffer, not in RAM.
- The egui prototype is ~10 MB lighter than RoVibe with Cairo, but its terminal widget is the weak point:
  `egui_term` 0.1.0 (April 2025, pinned to egui 0.31) says itself that it "does not provide full terminal features";
  there is no IME, no accessibility, limited selection and no search. VTE is the GNOME Terminal engine.
  The toolkit decision stays GTK4 + VTE (plan §2).
- On the cloud machine the GL renderer costs ~75 MB more than Cairo. If it is the same on the NVIDIA laptop,
  RoVibe will default to Cairo, which is plenty for a UI made of text and lists.

## Phase 1 — target machine

To do: Arch Linux, Qtile (X11), NVIDIA. Needs `sudo pacman -S vte4` first.
