<!-- etymon-source: contributing/docs-wiki.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

The documentation has one source of truth: the MDX files under
`site/src/content/docs/`. The site is built from them, and the GitHub wiki is
generated from them. The wiki is a publication target, not a second place to
write.

## Layout

```text
site/
  astro.config.mjs        Starlight config, locale list, site URL
  src/nav.mjs             sidebar groups and their translations
  package.json            build, wiki:export, wiki:import, wiki:publish
  src/content/docs/       the source: English at the root
    index.mdx
    start/
    concepts/
    guides/
    reference/
    contributing/
    fr/ es/ zh/           translated copies, same slugs
  src/styles/custom.css
  scripts/
    wiki-lib.mjs          shared frontmatter and page-name helpers
    wiki-export.mjs       MDX -> wiki Markdown
    wiki-import.mjs       wiki Markdown -> MDX
    publish-wiki.sh       clone, copy, commit, push
  wiki/                   generated wiki pages, checked in
```

## Write a page

Every page starts with frontmatter:

```mdx
---
title: Read the code map
description: Export modules, files, symbols, imports and calls for one revision.
---

The body starts here.
```

The `title` becomes the page title and the wiki page name. The `description`
becomes the meta description and the sidebar summary. Quote a description that
contains a colon:

```yaml
description: "Use the map: search, filters and details."
```

The `slug` is the path under `src/content/docs/` without the extension:
`guides/code-map.mdx` is `guides/code-map`. `index.mdx` is the home page.

## Add a page

1. Create the MDX file in the right directory.
2. Add it to the `GROUPS` array in `site/src/nav.mjs`, with its translations:

```js
{ label: 'Search and navigate the map',
  translations: { fr: 'Rechercher et naviguer dans la carte',
                  es: 'Buscar y navegar por el mapa',
                  zh: '搜索和导航代码图' },
  slug: 'guides/map-search' },
```

3. Run the build:

```sh
npm --prefix site run build
```

4. Regenerate the wiki and commit both:

```sh
npm --prefix site run wiki:export
git add site/src/content/docs site/wiki site/src/nav.mjs
```

A missing sidebar slug is a build error, not a warning. That is deliberate: a
page that is not reachable from the sidebar is a page nobody will find.

## Build the site

```sh
npm --prefix site install
npm --prefix site run build
npm --prefix site run preview
```

`build` writes `site/dist/`. `preview` serves that directory locally. `dev` starts
a hot-reloading server for writing.

The site URL is configured as:

```js
site: 'https://YoannDev90.github.io',
base: '/etymon',
```

Every internal link uses the base explicitly:

```md
[Read the code map](Read-the-code-map)
```

That is what makes the same content work at `YoannDev90.github.io/etymon/` and
under a custom domain later.

## Translations

English is the default locale and lives at the root of `src/content/docs/`.
French, Spanish and Chinese live under `fr/`, `es/` and `zh/`, with the same slug.
Starlight serves them at `/etymon/fr/`, `/etymon/es/` and `/etymon/zh/`.

Declare the locales in `site/astro.config.mjs`:

```js
locales: {
  root: { label: 'English', lang: 'en' },
  fr: { label: 'Français', lang: 'fr' },
  es: { label: 'Español', lang: 'es' },
  zh: { label: '中文', lang: 'zh-CN' },
},
```

Each translated page has its own frontmatter, and internal links carry the
locale prefix:

```md
[Lire la carte du code](/etymon/fr/guides/code-map/)
```

Sidebar labels live in `site/src/nav.mjs`; every group and item has a
`translations` map. The wiki export reads only the English root, so the wiki
stays a single-language mirror while the site carries every translation.

## Publish the site

`.github/workflows/pages.yml` builds `site/` and deploys `site/dist/` to GitHub
Pages on every push to `main` that touches `site/`.

The first time, enable Pages in the repository settings and choose **GitHub
Actions** as the source. The workflow needs `pages: write` and `id-token: write`;
both are declared in the file.

The published URL is:

```text
https://YoannDev90.github.io/etymon/
```

## Generate the wiki

```sh
npm --prefix site run wiki:export
```

The export:

- reads every MDX file under the English root and its frontmatter;
- derives the wiki page name from the title (`What is etymon?` becomes
  `What-is-etymon`, `index.mdx` becomes `Home`);
- converts `/etymon/<slug>/` links to wiki page links;
- writes `site/wiki/<Page-Name>.md`;
- writes `_Sidebar.md` and `_Footer.md`;
- adds a hidden `<!-- etymon-source: <slug>.mdx -->` marker to every page.

The marker is how the import knows which MDX file a wiki page belongs to.

## Publish the wiki

The wiki is a separate Git repository:

```text
https://github.com/YoannDev90/etymon.wiki.git
```

It exists only after the wiki is enabled and at least one page exists. Enable it
under **Settings → Features → Wikis**, or with the API:

```sh
gh api -X PATCH repos/YoannDev90/etymon -F has_wiki=true
```

Create one page in the web UI so GitHub initialises the repository, then:

```sh
npm --prefix site run wiki:publish
```

The script exports the pages, clones the wiki into a temporary directory, copies
`site/wiki/*.md`, commits, and pushes. It uses the ambient Git credentials. Set
`ETYMON_WIKI_REMOTE` to use a different remote, or `ETYMON_REPO` to change the
`owner/repo` used to build the default URL.

## Import edits made on the wiki

A wiki edit is sometimes faster for a typo or a screenshot. The import brings it
back into MDX:

```sh
git clone https://github.com/YoannDev90/etymon.wiki.git /tmp/etymon-wiki
cp /tmp/etymon-wiki/*.md site/wiki/
npm --prefix site run wiki:import
```

The import:

- reads `site/wiki/*.md`;
- finds the `<!-- etymon-source: ... -->` marker;
- strips the generated header and footer;
- converts wiki page links back to `/etymon/<slug>/`;
- replaces the body of the matching MDX file, preserving its frontmatter.

Review the diff. The import never changes a title, a sidebar entry or a page that
has no marker.

## The conflict rule

Do not edit the same page in both places at once.

The safe order is:

1. import any wiki edits;
2. edit the MDX;
3. export and publish the wiki.

If both sides changed, the import overwrites the MDX body with the wiki body. That
is intentional: the wiki is the place a quick edit happens, and the MDX is where
it is kept. If the wiki edit is wrong, discard it with `git checkout -- site/src`.

## What the wiki cannot carry

- MDX components and imports: the source uses none, and the export does not
  translate them.
- Starlight-specific frontmatter beyond `title` and `description`.
- The site's search index, theme and navigation: the wiki has its own sidebar.
- Relative links between MDX files: use `/etymon/<slug>/` so the export can
  convert them.

## What the wiki adds

- A page history separate from the repository.
- Editing without a checkout.
- A second URL for the same content.

The trade-off is that the wiki is not reviewed by CI. The MDX build is. Keep the
source authoritative and treat the wiki as a mirror.

## Checklist

```sh
npm --prefix site run build
npm --prefix site run wiki:export
git status --short site
git add site/src/content/docs site/wiki site/src/nav.mjs
git commit -m "docs: ..."
git push
npm --prefix site run wiki:publish
```

If `wiki:publish` cannot clone, the wiki is not enabled or has no first page.
Enable it, create a page, and run the command again.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
