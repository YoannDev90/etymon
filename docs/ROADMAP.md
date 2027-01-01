# Roadmap

What is left, in the order it should be taken, with the issue that carries the
plan. This page is the entry point: each issue is self-contained, so a session can
pick one up without the conversation that produced it.

`docs/OPEN-QUESTIONS.md` holds the decisions; this page holds the sequence.
`CHANGELOG.md` holds what landed.

## The order, and why

| Issue | Work | Size | Blocked by |
|---|---|---|---|
| [#96](https://github.com/YoannDev90/etymon/issues/96) | audit: sign every entry, not only every checkpoint | M/L | a retention rule for the actor |
| [#98](https://github.com/YoannDev90/etymon/issues/98) | `clone --depth`, partial clone, sparse worktrees | XL | nothing to code, three format decisions |

Sequence, not importance: #96 waits for a policy decision that is not mine. #98 can
run beside anything, but its format decisions have to be taken before the first
line.

## Landed

- [#95](https://github.com/YoannDev90/etymon/issues/95) — a split or a join is one
  change: `Change::Split` and `Change::Joined`, detected from sketch coverage at
  diff time, with the identity option rejected in `docs/SEMANTIC.md` and the reason
  recorded. `semantic-diff`, `history`, `affected-tests`, `conflicts`, the review
  screen and the ownership evaluator all follow the parts, and the corpus carries a
  labelled split.
- [#97](https://github.com/YoannDev90/etymon/issues/97) — `etymon undo`: the refs
  back from the log, as one entry that names what it reverses. It closes the "the
  reflog is the only undo" hole without rewriting anything.
- [#99](https://github.com/YoannDev90/etymon/issues/99) — the daemon refuses a
  `forbidden` or unapproved ref move on a protected ref. It landed with the two
  extractions it needed, `etymon-changes` and `etymon-owners`, which #95 consumes:
  the semantic plumbing the CLI owned (extract a tree, module paths,
  `changes_between`) and the policy, now one implementation for the review queue,
  the CLI gate, `integrate` and the daemon.
- [#100](https://github.com/YoannDev90/etymon/issues/100) — the register of the
  grammars that are not compiled in. The facts live in `docs/grammars.toml` and the
  page is rendered from it, so a count cannot drift from what it counts; three tests
  hold it together. The same sweep replaced nine entries with a maintained grammar
  that does link tree-sitter 0.25, and checked every "declarations by hand" entry
  for a `tags.scm` upstream — none has one.
- [#101](https://github.com/YoannDev90/etymon/issues/101) — WGSL, as the 32nd
  compiled-in grammar, through `tree-sitter-wgsl-bevy`. `tree-sitter-wgsl` itself is
  CC0-1.0 and pins tree-sitter 0.20, so it could never be linked; the tags query is
  written here, and the walk learned WGSL's call node for every language.

## Parked, on purpose

- **The name.** Another project holds `etymon`, so a rename is plausible, but no
  candidate is chosen and `agnate` is not decided. Nothing is renamed until it is.
  When it happens it is one issue with a checklist: two binaries, `.etymon` on
  disk, `etymon-workspace`, the gitignore templates directory, packaging (`deb`,
  Homebrew), `install.sh`, the systemd units, the completion names, `action/`,
  the site, the badges, and a migration for `.etymon/`.
- **A language server.** `etymon mcp` already gives an agent the symbol graph, and
  an LSP would duplicate it for editors before the semantic core has no holes.
- **Grammars loaded at run time.** 32 are compiled in; a plugin that needs an
  unknown language is rarer than a wrong lineage. `docs/GRAMMARS.md` holds the
  register of what is not compiled in — 73 languages, 16 of them addable as they
  stand — and how to add one.
- **Per-path authorization.** Scopes are `read`/`append`/`admin`. `OWNERS.toml` is
  a review policy, not an ACL, and pretending otherwise would need a principal
  model the daemon does not have yet.
