import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { readDocs, wikiRoot, siteUrl, repoUrl } from './wiki-lib.mjs';

const pages = readDocs();
const names = new Map(pages.map((page) => [page.slug, page.name]));

function resolveLink(target) {
  let slug = target.replace(/^\/etymon\/?/, '').replace(/^\/+|\/+$/g, '');
  if (slug === '') return 'Home';
  return names.get(slug) ?? null;
}

function toWiki(body) {
  return body
    .replace(/\]\(\/etymon\/([^)\s]*)\)/g, (all, target) => {
      const page = resolveLink(target);
      return page ? `](${page})` : all;
    })
    .replace(/\]\(\/etymon\)/g, '](Home)');
}

rmSync(wikiRoot, { recursive: true, force: true });
mkdirSync(wikiRoot, { recursive: true });

for (const page of pages) {
  const header = `<!-- etymon-source: ${page.slug}.mdx -->\n\n> Generated from the [etymon documentation](${siteUrl}). Edit the source page, not this copy.\n\n`;
  const footer = `\n\n---\n\n[Documentation site](${siteUrl}) · [Repository](${repoUrl}) · [All pages](Home)\n`;
  writeFileSync(join(wikiRoot, `${page.name}.md`), header + toWiki(page.body).trim() + footer);
}

const pageOrder = [
  'index',
  'start/install',
  'start/first-repository',
  'start/everyday-workflow',
  'concepts/objects',
  'concepts/log',
  'concepts/refs',
  'concepts/workspaces',
  'concepts/semantic-index',
  'guides/git',
  'guides/code-map',
  'guides/mcp',
  'guides/map-search',
  'guides/review',
  'guides/daemon',
  'guides/cas',
  'guides/backup-restore',
  'guides/gc-repack',
  'reference/cli',
  'reference/plumbing',
  'reference/json',
  'reference/environment',
  'contributing/build-test',
  'contributing/release',
  'contributing/docs-wiki',
];
const rank = new Map(pageOrder.map((slug, index) => [slug, index]));
const groups = new Map();
for (const page of [...pages].sort((a, b) => (rank.get(a.slug) ?? 999) - (rank.get(b.slug) ?? 999))) {
  const group = page.slug === 'index' ? 'start' : page.slug.split('/')[0];
  if (!groups.has(group)) groups.set(group, []);
  groups.get(group).push(page);
}

const labels = {
  index: 'Start here',
  start: 'Start here',
  concepts: 'Concepts',
  guides: 'Guides',
  reference: 'Reference',
  contributing: 'Contributing',
};

let sidebar = '# etymon\n\n';
const order = ['start', 'concepts', 'guides', 'reference', 'contributing'];
for (const group of order) {
  const items = groups.get(group);
  if (!items) continue;
  sidebar += `## ${labels[group] ?? group}\n\n`;
  for (const page of items) sidebar += `- [${page.title}](${page.name})\n`;
  sidebar += '\n';
}
sidebar += `---\n\n[Documentation site](${siteUrl})\n`;
writeFileSync(join(wikiRoot, '_Sidebar.md'), sidebar);
writeFileSync(join(wikiRoot, '_Footer.md'), `[Documentation site](${siteUrl}) · [Repository](${repoUrl})\n`);

console.log(`wrote ${pages.length} wiki pages to ${wikiRoot}`);
