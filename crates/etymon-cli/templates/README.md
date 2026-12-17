# Ignore templates

`gitignore/` is a git submodule of <https://github.com/github/gitignore>
(CC0-1.0). The CLI embeds the templates it needs at build time with
`include_str!`, so initialize it before building:

```sh
git submodule update --init --recursive
```

The submodule pins a commit so a release is reproducible. Run the
`Update gitignore submodule` workflow before tagging; it advances the pin to
upstream `main`. The Release `preflight` job fails when the tag does not carry
the latest pin, so a release cannot silently ship stale templates. The update
workflow verifies the files the CLI names before it commits.
