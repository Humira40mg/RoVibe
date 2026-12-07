//! Lists the files of `templates/plugin` (RoVibe's bundled agent skills) for `skillpack.rs`, so that adding a
//! file there needs no code change.

use std::path::Path;

fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            walk(&p, base, out);
        } else {
            let rel = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest).join("templates/plugin");
    println!("cargo:rerun-if-changed=templates/plugin");
    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    let mut src = String::from(
        "/// Files of RoVibe's bundled skills plugin: path inside the plugin, contents.\n",
    );
    src.push_str("pub const FILES: &[(&str, &[u8])] = &[\n");
    for f in &files {
        let abs = root.join(f);
        src.push_str(&format!(
            "    ({f:?}, include_bytes!({:?})),\n",
            abs.to_string_lossy()
        ));
    }
    src.push_str("];\n");
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("skillpack_files.rs");
    std::fs::write(out, src).unwrap();
}
