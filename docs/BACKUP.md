# Backups

RoVibe keeps three kinds of copies:

| What | Command | Where |
|---|---|---|
| Everything RoVibe owns: database, `config.toml`, the game memory of every environment, optionally the asset libraries | `rovibe backup now` | the backup folder (below) |
| The asset library alone (database + libraries) | `rovibe assets backup <file>` | the file you give |
| A game's world file | `rovibe world backup`, and automatically when Studio is released or before a publish | the game's `backups` folder |

Game code is not backed up by RoVibe: keep it in Git.

## `rovibe backup`

```bash
rovibe backup now                   # rovibe-<time>.tar.zst in the backup folder; old ones pruned
rovibe backup now --libraries       # also the asset libraries (can be several GB)
rovibe backup now --out ~/usb/rovibe.tar.zst   # a file of your choice, never pruned
rovibe backup list
rovibe backup timer install         # daily systemd user timer (catches up after the computer was off)
rovibe backup timer status | remove
```

From the window: menu › Back up now (or the command palette).

The archive is a `.tar.zst` holding a consistent database snapshot (`VACUUM INTO`, safe while agents run),
`config.toml`, each environment's memory vault (with its `.rovibe-history`), and the libraries when asked. API keys
are never in it: they live in the desktop keyring (or a `0600` file), and the live-publish key stays encrypted in
RoVibe's data folder.

Settings, in `config.toml`:

```toml
[backup]
dir = ""          # empty: ~/.local/share/rovibe/backups. Another disk is better.
keep = 14         # automatic archives kept; older rovibe-<time>.tar.zst are deleted after each new one
libraries = false # include the asset libraries in `backup now`
```

Only automatic archives (`rovibe-<time>.tar.zst`) are pruned. Archives you name yourself and the
`rovibe-before-restore-…` ones are never deleted.

## Restore

Close the window first (the database is replaced), then:

```bash
rovibe backup restore ~/.local/share/rovibe/backups/rovibe-20261206-090000.tar.zst --yes
```

1. What is there now is written first to `rovibe-before-restore-<time>.tar.zst` in the backup folder, so a
   restore can be undone by restoring that archive.
2. The database is replaced (the old file is also kept as `rovibe.db.before-restore-<time>`), and so is
   `config.toml` (kept as `config.toml.before-restore-<time>`).
3. Memory notes and library files are written back into the folders of the environments of the same name. Files
   that are not in the archive are left alone. Environments that no longer exist are reported and skipped.

The memory index is rebuilt from the notes on the next search or `rovibe memory sync`.
