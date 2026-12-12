# Languages

The window speaks English (default), French, Spanish, Brazilian Portuguese or German: menu › **Settings
(language)…** (Ctrl+,). Saving a new language offers to restart RoVibe at once, because texts already on screen
keep their language until then; agents keep running in the background, open shells are closed.

```toml
[ui]
language = "fr"   # en (default), fr, es, pt, de
```

The game design interview follows the same setting: its questions, the AI's proposals and reviews, and the
`GDD.md` it writes (`[gdd] language` can still pick another one). Agents, their briefings, the command line,
the MCP server and this documentation stay in English: agents read them, and one language keeps their
instructions exact.

## How it works

- Texts are written in English in the code, wrapped in `tr!("…")` (`crates/rovibe-core/src/i18n.rs`). Values go
  in by name: `tr!("{n} files", n)`, `tr!("Backup failed: {e}", e = format!("{err:#}"))`.
- Each other language has a catalog, `crates/rovibe-core/i18n/<code>.toml`: `"English text" = "translation"`.
  A text missing from a catalog shows in English. Translations keep every `{name}` of the English text.
- `const` texts use `tr_noop!("…")` and are translated where they are shown (`i18n::tr(TEXT)`).
- The interview's questions (`crates/rovibe-core/templates/gdd/questions.toml`) are written in English; their
  translations are in the same catalogs.

## Checks

`cargo test -p rovibe-gtk --test i18n` reads the code and fails when a wrapped text has no translation in a
catalog, or when a catalog keeps a text the code no longer has. `cargo test -p rovibe-core i18n` checks that
every translation keeps the placeholders of its English text.

## Adding a language

1. Copy `crates/rovibe-core/i18n/fr.toml` to `<code>.toml` and translate the right-hand sides.
2. Add it to `LANGUAGES` in `crates/rovibe-core/src/i18n.rs` (code, its own name, `include_str!` of the file).
3. Give its English name to the AI in `language_name` (`crates/rovibe-core/src/gdd.rs`).
4. Run the checks above.
