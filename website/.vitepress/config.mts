import { defineConfig } from 'vitepress'

const repo = 'https://github.com/amites/android-control'
const base = '/android-control/'
const siteUrl = `https://amites.github.io${base}`
const title = 'android-control'
const description =
  'Let AI agents use a real Android phone or tablet over USB: adb and MCP tools for Claude and other agents, nothing installed on the phone.'

// https://vitepress.dev/reference/site-config
export default defineConfig({
  // Published to GitHub Pages: https://amites.github.io/android-control/
  base,
  lang: 'en-US',
  title,
  description,
  lastUpdated: true,
  cleanUrls: true,

  // Links in `head` are not rewritten by VitePress, so they carry the base themselves
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: `${base}favicon.svg` }],
    ['link', { rel: 'icon', href: `${base}favicon.ico`, sizes: '32x32' }],
    ['link', { rel: 'apple-touch-icon', href: `${base}apple-touch-icon.png` }],
    ['link', { rel: 'manifest', href: `${base}site.webmanifest` }],
    ['meta', { name: 'theme-color', content: '#0b1f17' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:site_name', content: title }],
    ['meta', { property: 'og:title', content: `${title}: let AI agents use a real Android phone` }],
    ['meta', { property: 'og:description', content: description }],
    ['meta', { property: 'og:url', content: siteUrl }],
    ['meta', { property: 'og:image', content: `${siteUrl}og.png` }],
    ['meta', { property: 'og:image:width', content: '1200' }],
    ['meta', { property: 'og:image:height', content: '630' }],
    ['meta', { property: 'og:image:alt', content: 'android-control logo: a phone outline holding an element tree' }],
    ['meta', { name: 'twitter:card', content: 'summary_large_image' }],
    ['meta', { name: 'twitter:title', content: `${title}: let AI agents use a real Android phone` }],
    ['meta', { name: 'twitter:description', content: description }],
    ['meta', { name: 'twitter:image', content: `${siteUrl}og.png` }],
  ],

  themeConfig: {
    logo: { src: '/logo.svg', width: 24, height: 24 },

    nav: [
      { text: 'Home', link: '/' },
      { text: 'Guide', link: '/guide/what-is-android-control' },
      { text: 'Changelog', link: `${repo}/blob/main/CHANGELOG.md` },
    ],

    sidebar: [
      {
        text: 'Guide',
        items: [
          { text: 'What is android-control?', link: '/guide/what-is-android-control' },
          { text: 'Getting Started', link: '/guide/getting-started' },
          { text: 'Connect an AI Client', link: '/guide/mcp-clients' },
          { text: 'Tools', link: '/guide/tools' },
        ],
      },
      {
        text: 'Usage',
        items: [
          { text: 'Viewer and Remote Use', link: '/guide/remote' },
          { text: 'Configuration', link: '/guide/configuration' },
          { text: 'CLI', link: '/guide/cli' },
          { text: 'Several Devices', link: '/guide/multi-device' },
          { text: 'Several Devices at Once', link: '/guide/instances' },
          { text: 'Notifications', link: '/guide/notifications' },
          { text: 'Auto-unlock', link: '/guide/auto-unlock' },
          { text: 'Security and Privacy', link: '/guide/security' },
        ],
      },
      {
        text: 'Install',
        items: [
          { text: 'Build from Source', link: '/deploy/source' },
          { text: 'Data and Backups', link: '/deploy/backup' },
        ],
      },
      {
        text: 'Troubleshooting',
        items: [{ text: 'FAQ', link: '/troubleshoot/faq' }],
      },
      {
        text: 'Development',
        items: [
          { text: 'Contributing', link: `${repo}/blob/main/CONTRIBUTING.md` },
          { text: 'Architecture and Design', link: `${repo}/tree/main/docs` },
        ],
      },
    ],

    socialLinks: [{ icon: 'github', link: repo }],

    search: { provider: 'local' },

    editLink: { pattern: `${repo}/edit/main/website/:path`, text: 'Edit this page on GitHub' },

    footer: {
      message:
        'Released under the MIT License · Not affiliated with Google or the Android Open Source Project · Android is a trademark of Google LLC.',
      copyright: 'Copyright © 2026-present android-control contributors',
    },
  },
})
