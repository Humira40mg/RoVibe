//! roblox-ts projects: the starting project of a new TypeScript game, and its compiler (`rbxtsc`), which
//! the checks and the uploads run so that `out/`, what Rojo syncs, is always the current code.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::checks::{Finding, Severity};

/// The starting project, after the official template (`npm init roblox-ts`, "game"), without its settings
/// of Workspace, HttpService and SoundService: the world file decides those.
const PROJECT: [(&str, &str); 7] = [
    (
        "default.project.json",
        include_str!("../templates/roblox-ts/default.project.json"),
    ),
    (
        "package.json",
        include_str!("../templates/roblox-ts/package.json"),
    ),
    (
        "tsconfig.json",
        include_str!("../templates/roblox-ts/tsconfig.json"),
    ),
    (
        ".gitignore",
        include_str!("../templates/roblox-ts/gitignore"),
    ),
    (
        "src/server/main.server.ts",
        include_str!("../templates/roblox-ts/src/server/main.server.ts"),
    ),
    (
        "src/client/main.client.ts",
        include_str!("../templates/roblox-ts/src/client/main.client.ts"),
    ),
    (
        "src/shared/module.ts",
        include_str!("../templates/roblox-ts/src/shared/module.ts"),
    ),
];
/// The game's identifier, in the template's files.
const NAME: &str = "rovibe-game-name";

/// Whether the folder already holds a project or code, in any language.
pub fn has_code(code: &Path) -> bool {
    ["default.project.json", "package.json", "tsconfig.json"]
        .iter()
        .any(|f| code.join(f).exists())
        || std::fs::read_dir(code.join("src")).is_ok_and(|mut d| d.next().is_some())
}

/// Writes the starting project into an empty code folder. A folder that has code is left as it is
/// (nothing written).
pub fn scaffold(code: &Path, name: &str) -> anyhow::Result<Vec<PathBuf>> {
    if has_code(code) {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for (file, text) in PROJECT {
        let p = code.join(file);
        if p.exists() {
            continue;
        }
        crate::util::write_atomic(&p, text.replace(NAME, name).as_bytes())
            .with_context(|| format!("writing {}", p.display()))?;
        out.push(p);
    }
    Ok(out)
}

/// Whether the project in `root` is compiled by roblox-ts.
pub fn is_project(root: &Path) -> bool {
    root.join("tsconfig.json").is_file()
        && std::fs::read_to_string(root.join("package.json"))
            .is_ok_and(|p| p.contains("\"roblox-ts\"") || p.contains("\"@rbxts/"))
}

/// A TypeScript source file (type declarations left out).
pub fn is_ts(p: &Path) -> bool {
    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    (n.ends_with(".ts") || n.ends_with(".tsx")) && !n.ends_with(".d.ts")
}

/// The project's own compiler, installed by `npm install`.
pub fn compiler(root: &Path) -> Option<PathBuf> {
    Some(root.join("node_modules/.bin/rbxtsc")).filter(|p| p.is_file())
}

/// Compiles the project into `out/`. Returns the errors that stopped it (none: `out/` is up to date); an
/// `Err` when the compiler could not run.
pub fn compile(root: &Path) -> anyhow::Result<Vec<Finding>> {
    let Some(rbxtsc) = compiler(root) else {
        bail!(
            "the roblox-ts compiler is not installed in {}: run `npm install` there",
            root.display()
        );
    };
    let mut c = Command::new(rbxtsc);
    c.current_dir(root);
    let (ok, out, err) = crate::checks::run_tool(c).context("rbxtsc")?;
    if ok {
        return Ok(vec![]);
    }
    let text = strip_ansi(&format!("{out}\n{err}"));
    let found = parse(&text);
    if !found.is_empty() {
        return Ok(found);
    }
    let why = crate::checks::first_lines(&text, 4);
    if why.contains("node") && why.contains("No such file") {
        bail!("rbxtsc needs Node.js, which is not on the PATH");
    }
    // No file to blame: the project itself (its tsconfig.json, its Rojo tree…).
    Ok(vec![Finding {
        check: "types".into(),
        severity: Severity::Error,
        file: None,
        line: None,
        col: None,
        code: "rbxtsc".into(),
        message: why,
    }])
}

/// Parses rbxtsc's errors: `src/shared/a.ts:4:7 - error TS2322: Type 'string' is not assignable…`.
pub fn parse(text: &str) -> Vec<Finding> {
    let mut v: Vec<Finding> = vec![];
    for line in text.lines() {
        let Some((at, rest)) = line.split_once(" - error ") else {
            continue;
        };
        let mut it = at.trim().rsplitn(3, ':');
        let (col, l, file) = (it.next(), it.next(), it.next());
        let (Some(Ok(col)), Some(Ok(l)), Some(file)) =
            (col.map(str::parse), l.map(str::parse), file)
        else {
            continue;
        };
        let (code, msg) = rest.split_once(": ").unwrap_or(("error", rest));
        v.push(Finding {
            check: "types".into(),
            severity: Severity::Error,
            file: Some(file.replace('\\', "/")),
            line: Some(l),
            col: Some(col),
            code: code.trim().to_string(),
            message: msg.trim().to_string(),
        });
    }
    v
}

/// Text without its terminal colours (`ESC [ … letter`): rbxtsc writes them even into a pipe.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            for c in it.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_project_never_replaces_code() {
        let d = tempfile::tempdir().unwrap();
        let code = d.path().join("code");
        let files = scaffold(&code, "boat-race").unwrap();
        assert_eq!(files.len(), PROJECT.len());
        assert!(is_project(&code) && has_code(&code));
        let read = |f: &str| std::fs::read_to_string(code.join(f)).unwrap();
        for f in ["package.json", "default.project.json"] {
            let v: serde_json::Value = serde_json::from_str(&read(f)).unwrap();
            assert_eq!(v["name"], "boat-race");
        }
        std::fs::write(code.join("src/shared/module.ts"), "// mine\n").unwrap();
        assert!(scaffold(&code, "boat-race").unwrap().is_empty());
        assert_eq!(read("src/shared/module.ts"), "// mine\n");

        // A Luau game's folder stays a Luau game's.
        let luau = d.path().join("luau");
        std::fs::create_dir_all(luau.join("src")).unwrap();
        std::fs::write(luau.join("src/Main.server.luau"), "print(1)\n").unwrap();
        assert!(scaffold(&luau, "x").unwrap().is_empty());
        assert!(!luau.join("package.json").exists() && !is_project(&luau));
    }

    #[test]
    fn compiler_errors_become_findings() {
        // rbxtsc 3.0.0's own output.
        let out = "\u{1b}[96msrc/shared/module.ts\u{1b}[0m:\u{1b}[93m4\u{1b}[0m:\u{1b}[93m7\u{1b}[0m - \
                   \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2322: \u{1b}[0mType 'string' is not assignable to type 'number'.\n\n\
                   \u{1b}[7m4\u{1b}[0m const x: number = \"a\";\n\u{1b}[7m \u{1b}[0m \u{1b}[91m      ~\u{1b}[0m\n";
        let f = parse(&strip_ansi(out));
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(
            (f[0].file.as_deref(), f[0].line, f[0].col),
            (Some("src/shared/module.ts"), Some(4), Some(7))
        );
        assert_eq!(f[0].code, "TS2322");
        assert_eq!(
            f[0].message,
            "Type 'string' is not assignable to type 'number'."
        );
    }

    #[test]
    fn typescript_files() {
        for (f, yes) in [
            ("src/a.ts", true),
            ("src/ui/App.tsx", true),
            ("src/types.d.ts", false),
            ("src/a.luau", false),
        ] {
            assert_eq!(is_ts(Path::new(f)), yes, "{f}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn compiling_reports_what_stopped_it() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        scaffold(d.path(), "x").unwrap();
        assert!(
            compile(d.path())
                .unwrap_err()
                .to_string()
                .contains("npm install")
        );
        let bin = d.path().join("node_modules/.bin/rbxtsc");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        let fake = |body: &str| {
            std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        fake("exit 0");
        assert!(compile(d.path()).unwrap().is_empty());
        fake("echo 'src/a.ts:2:3 - error TS1: boom'; exit 1");
        assert_eq!(compile(d.path()).unwrap()[0].line, Some(2));
        fake("echo 'Unable to find tsconfig.json!'; exit 1");
        let f = compile(d.path()).unwrap();
        assert!(f[0].file.is_none() && f[0].message.contains("tsconfig"));
        fake("echo \"/usr/bin/env: 'node': No such file or directory\" >&2; exit 127");
        assert!(compile(d.path()).is_err());
    }
}
