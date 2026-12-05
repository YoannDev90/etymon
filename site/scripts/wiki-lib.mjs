import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { parse } from 'yaml';

export const docsRoot = new URL('../src/content/docs/', import.meta.url).pathname;
export const wikiRoot = new URL('../wiki/', import.meta.url).pathname;
export const siteUrl = 'https://YoannDev90.github.io/etymon/';
export const repoUrl = 'https://github.com/YoannDev90/etymon';

export function walk(dir) {
  const out = [];
  for (const name of readdirSync(dir).sort()) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) out.push(...walk(path));
    else if (name.endsWith('.mdx') || name.endsWith('.md')) out.push(path);
  }
  return out;
}

export function pageName(title) {
  return title
    .replace(/[^\p{L}\p{N}\s-]/gu, '')
    .trim()
    .replace(/\s+/g, '-');
}

const localeDirs = new Set(['fr', 'es', 'zh']);

export function readDocs() {
  return walk(docsRoot)
    .filter((path) => !localeDirs.has(relative(docsRoot, path).split(sep)[0]))
    .map((path) => {
      const raw = readFileSync(path, 'utf8');
      const match = raw.match(/^---\n([\s\S]*?)\n---\n?/);
      if (!match) throw new Error(`missing frontmatter: ${path}`);
      const data = parse(match[1]);
      const slug = relative(docsRoot, path).replace(/\\/g, '/').replace(/\.mdx?$/, '');
      const name = slug === 'index' ? 'Home' : pageName(data.title);
      return { path, slug, name, title: data.title, description: data.description ?? '', body: raw.slice(match[0].length).trim() + '\n' };
    });
}

export function bySlug(pages) {
  return new Map(pages.map((page) => [page.slug, page]));
}

export function wikiLinkTarget(slug) {
  if (slug === '' || slug === 'index') return 'Home';
  return pageName(slug.split('/').at(-1).replace(/-/g, ' '));
}
