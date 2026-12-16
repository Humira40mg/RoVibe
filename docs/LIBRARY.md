# The library: skills as books

An agent *skill* is a folder with a `SKILL.md` (a name, a description, rules) and sometimes scripts or references.
The agent reads the description of every skill it has, and opens one when the task fits. The **Library** page (third
tab) shows every skill your employees can read as a book on a shelf, says who borrows which, and lets an employee
retouch or write one while you keep the last word.

## The shelves

| Shelf | What is on it | Where it lives |
|---|---|---|
| **RoVibe's books** | the skills shipped with RoVibe (VFX and animation, maps, 3D objects, Blender) | `~/.local/share/rovibe/bibliotheque/<book>/` |
| **Added** | books you added from GitHub or a folder, and employees' books you accepted | same folder |
| **Automatic** | `luau-rojo` or `roblox-ts`, and `rovibe-stats`: RoVibe puts them in each game (by its language). Padlock: they follow the game, every employee working on it reads them | `<game>/code/.claude/skills` and `<game>/code/.agents/skills` |
| **Your books** | your own skills, shown where they are and never moved | `~/.claude/skills` (`synced/`, the claude.ai copies, is left out) |
| **Waiting for you** | books an employee wrote, not lent until you put them on the shelves | `bibliotheque/.propositions/` |
| **Attic** | books you put away: restore them or delete them for good | `bibliotheque/.grenier/` |

The library folder is a git repository: every change (a retouch accepted, a book added, put away, restored) is a
commit, shown by **History** on the book's card, and **Undo** puts the previous version back
(`rovibe skills history`, `rovibe skills undo`).

A new RoVibe version updates its books, except those you had retouched: the card then says a new edition exists and
**Take RoVibe's edition** switches to it (yours stays in the history).

## Who borrows what

Every book is lent to every employee by default, including employees hired later and books added later. On a
book's card, one switch per employee takes it back (or lends it again). The employee's `PROFIL.md` keeps the list
of books taken back (`books_off`). **Off the shelves** takes a book back from everyone without deleting it.

Few, targeted books work better than many: past ten or so, agents pick the wrong one more often, and the
"Who borrows what" cards warn you.

How each CLI gets its books, at the start of every session:

- **Claude Code**: the session gets its own copy of the lent library books as the plugin `rovibe-skills`
  (`--plugin-dir`), and the books taken back from your own skills are switched off with `skillOverrides`.
- **Codex**: your skills and the library's are linked in `~/.agents/skills` (RoVibe only manages its own links), and
  the books taken back are disabled with `-c skills.config=[…]`.
- **OpenCode**: same links, and the books taken back are denied in the session's config.
- **Antigravity**: same links, but it has no way to hide a book from one session: it sees every book.

## Retouches

**Give a retouch…** on a card: say what should change and who does it. The employee works on a copy of the book
(`bibliotheque/.retouches/<id>/livre`) in a mission; nothing changes for the others. When they are done, the
retouch shows on top of the page: **Read the changes** shows the differences and the checks (front matter, name,
description length, no key or password, size). Then **Accept** (the next sessions read the new version),
**Refuse**, or **Ask again…** with what is still wrong. A retouched skill of yours keeps its old version in
`bibliotheque/.anciennes-versions/`.

**Write a book with an employee…** works the same way for a new book: it lands on *Waiting for you*.

Never lend a book you have not read: a skill can hold scripts the agent runs.

## On the command line

```bash
rovibe skills list [--shelf rovibe|added|auto|personal|proposed|attic]
rovibe skills show building-maps
rovibe skills lend blender-core --to nova --back      # take it back from Nova (without --back: lend it again)
rovibe skills off building-maps [--back]               # off the shelves for everyone / back on them
rovibe skills add https://github.com/owner/repo [--only a,b]   # or a folder
rovibe skills retouch building-maps "Always anchor the parts" --employee basile [--game scrape-boats]
rovibe skills write ui-retro "Roblox interfaces in a 70s style" --employee mira
rovibe skills retouches            # waiting for you; `rovibe skills retouches <id>` shows the changes
rovibe skills accept <id|book>     # a retouch (its id) or a proposed book (its name); `refuse` the same way
rovibe skills attic <book> | restore <book> | delete <book>
rovibe skills new-edition <book>   # take RoVibe's new edition of a book you retouched
rovibe skills history <book>      # then `rovibe skills undo <id>`
```

Reads are counted from Claude Code's `Skill` tool (hook `PostToolUse`), so the card can say how often and by whom a
book was opened.
