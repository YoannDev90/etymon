import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import sidebar from './src/nav.mjs';

export default defineConfig({
  site: 'https://YoannDev90.github.io',
  base: '/etymon',
  trailingSlash: 'ignore',
  integrations: [
    starlight({
      title: 'etymon',
      description: 'Version control that understands your code.',
      locales: {
        root: { label: 'English', lang: 'en' },
        fr: { label: 'Français', lang: 'fr' },
        es: { label: 'Español', lang: 'es' },
        zh: { label: '中文', lang: 'zh-CN' },
      },
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/YoannDev90/etymon' },
      ],
      editLink: {
        baseUrl: 'https://github.com/YoannDev90/etymon/edit/main/site/src/content/docs/',
      },
      customCss: ['./src/styles/custom.css'],
      sidebar,
    }),
  ],
});
