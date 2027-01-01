# Roadmap

What is left, in the order it should be taken, with the issue that carries the
plan. This page is the entry point: each issue is self-contained, so a session can
pick one up without the conversation that produced it.

`docs/OPEN-QUESTIONS.md` holds the decisions; this page holds the sequence.
`CHANGELOG.md` holds what landed.

## The order, and why

| Issue | Work | Size | Blocked by |
|---|---|---|---|
| [#99](https://github.com/YoannDev90/etymon/issues/99) | the daemon refuses a `forbidden` or unapproved ref move on a protected ref | M/L | nothing |
| [#97](https://github.com/YoannDev90/etymon/issues/97) | `etymon undo`: put the refs back from the log | M | nothing |
| [#95](https://github.com/YoannDev90/etymon/issues/95) | symbol identity: a split or a merge is one change | XL | nothing to code, a decision to confirm |
| [#96](https://github.com/YoannDev90/etymon/issues/96) | audit: sign every entry, not only every checkpoint | M/L | a retention rule for the actor |
| [#98](https://github.com/YoannDev90/etymon/issues/98) | `clone --depth`, partial clone, sparse worktrees | XL | nothing to code, three format decisions |

Sequence, not importance: #99 first because it closes a promise the last three
issues made, and because it forces the extraction (`etymon-changes`,
`etymon-owners`) that #95 needs anyway. #97 next because it is small, it is
additive, and it removes the "the reflog is the only undo" hole. #95 is the
flagship and the longest; it wants a clear head and the extracted crates. #96
waits for a policy decision that is not mine. #98 can run beside anything, but its
format decisions have to be taken before the first line.

## Extractions that pay twice

- `etymon-changes` (from #99): the repository-side semantic plumbing the CLI
  currently owns — extracting a tree, module paths, `changes_between`. #95 needs
  the same functions on both sides of a comparison, and the daemon needs them
  without a worktree.
- `etymon-owners` (from #99): the policy, so the review queue, the CLI gate and
  the daemon cannot answer differently.

## Parked, on purpose

- **The name.** Another project holds `etymon`, so a rename is plausible, but no
  candidate is chosen and `agnate` is not decided. Nothing is renamed until it is.
  When it happens it is one issue with a checklist: two binaries, `.etymon` on
  disk, `etymon-workspace`, the gitignore templates directory, packaging (`deb`,
  Homebrew), `install.sh`, the systemd units, the completion names, `action/`,
  the site, the badges, and a migration for `.etymon/`.
- **A language server.** `etymon mcp` already gives an agent the symbol graph, and
  an LSP would duplicate it for editors before the semantic core has no holes.
- **Grammars loaded at run time.** 31 are compiled in; a plugin that needs an
  unknown language is rarer than a wrong lineage, which is #95.
- **Per-path authorization.** Scopes are `read`/`append`/`admin`. `OWNERS.toml` is
  a review policy, not an ACL, and pretending otherwise would need a principal
  model the daemon does not have yet.
