import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { readDocs, wikiRoot, bySlug } from './wiki-lib.mjs';

const pages = readDocs();
const slugs = bySlug(pages);
const reverse = new Map(pages.map((page) => [page.name, page.slug]));
const docs = new Map(pages.map((page) => [page.slug, page]));

function toMdx(body) {
  return body
    .replace(/\]\(([A-Za-z0-9_-]+)\)/g, (all, name) => {
      if (!reverse.has(name)) return all;
      const slug = reverse.get(name);
      return `](/etymon/${slug === 'index' ? '' : slug + '/'})`;
    });
}

for (const page of pages) {
  const path = join(wikiRoot, `${page.name}.md`);
  let raw;
  try {
    raw = readFileSync(path, 'utf8');
  } catch {
    continue;
  }
  const marker = raw.match(/<!-- etymon-source: ([^\s]+) -->/);
  if (!marker) continue;
  const slug = marker[1].replace(/\.mdx$/, '');
  const doc = docs.get(slug);
  if (!doc) continue;
  let body = raw.slice(marker.index + marker[0].length);
  body = body.replace(/^\s*>\s*Generated from[^\n]*\n+/, '');
  body = body.replace(/\n---\n\n\[Documentation site\][\s\S]*$/, '').trim() + '\n';
  const front = readFileSync(doc.path, 'utf8').match(/^---\n[\s\S]*?\n---\n/)?.[0];
  if (!front) continue;
  writeFileSync(doc.path, front + '\n' + toMdx(body));
  console.log(`updated ${doc.path}`);
}
