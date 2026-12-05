import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://YoannDev90.github.io',
  base: '/etymon',
  trailingSlash: 'ignore',
  integrations: [
    starlight({
      title: 'etymon',
      description: 'Version control that understands your code.',
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/YoannDev90/etymon' },
      ],
      editLink: {
        baseUrl: 'https://github.com/YoannDev90/etymon/wiki/',
      },
      customCss: ['./src/styles/custom.css'],
      sidebar: [
        {
          label: 'Start here',
          items: [
            { label: 'What is etymon?', slug: 'index' },
            { label: 'Install', slug: 'start/install' },
            { label: 'Your first repository', slug: 'start/first-repository' },
            { label: 'Everyday workflow', slug: 'start/everyday-workflow' },
          ],
        },
        {
          label: 'Concepts',
          items: [
            { label: 'Objects and identity', slug: 'concepts/objects' },
            { label: 'The operation log', slug: 'concepts/log' },
            { label: 'Branches and refs', slug: 'concepts/refs' },
            { label: 'Workspaces', slug: 'concepts/workspaces' },
            { label: 'The semantic index', slug: 'concepts/semantic-index' },
          ],
        },
        {
          label: 'Guides',
          items: [
            { label: 'Import and export Git', slug: 'guides/git' },
            { label: 'Read the code map', slug: 'guides/code-map' },
            { label: 'Search and navigate the map', slug: 'guides/map-search' },
            { label: 'Review a change', slug: 'guides/review' },
            { label: 'Run the daemon', slug: 'guides/daemon' },
            { label: 'Content-addressed storage', slug: 'guides/cas' },
            { label: 'Backup, restore and verify', slug: 'guides/backup-restore' },
            { label: 'Garbage collection and repacking', slug: 'guides/gc-repack' },
          ],
        },
        {
          label: 'Command reference',
          items: [
            { label: 'Command overview', slug: 'reference/cli' },
            { label: 'Plumbing commands', slug: 'reference/plumbing' },
            { label: 'JSON output', slug: 'reference/json' },
            { label: 'Environment variables', slug: 'reference/environment' },
          ],
        },
        {
          label: 'Contributing',
          items: [
            { label: 'Build and test', slug: 'contributing/build-test' },
            { label: 'Release process', slug: 'contributing/release' },
            { label: 'Documentation and wiki', slug: 'contributing/docs-wiki' },
          ],
        },
      ],
    }),
  ],
});
