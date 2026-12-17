# Ignore templates

`gitignore/` is a git submodule of <https://github.com/github/gitignore>
(CC0-1.0). The CLI embeds the templates it needs at build time with
`include_str!`, so initialize it before building:

```sh
git submodule update --init --recursive
```

The submodule pins a commit so a release is reproducible. The Release workflow
calls the `Update gitignore submodule` workflow after publishing; that workflow
advances the pin to upstream `main`. `workflow_dispatch` runs the same update
by hand; run it before cutting a release when you want that release to carry
the latest templates. The workflow verifies the files the CLI names before it commits.
