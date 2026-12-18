import { defineConfig } from 'vitepress'

export default defineConfig({
  base: process.env.DOCS_BASE || '/',
  title: 'BackMyStack',
  description: 'Unified backup CLI and web view (bms)',
  head: [['link', { rel: 'icon', type: 'image/svg+xml', href: '/bms-logo.svg' }]],
  themeConfig: {
    logo: '/bms-logo.svg',
    socialLinks: [
      { icon: 'github', link: 'https://github.com/BackMyStack/backmystack', ariaLabel: 'BackMyStack on GitHub' }
    ],
    nav: [
      { text: 'Guide', link: '/' },
      { text: 'CLI Reference', link: '/cli' },
      { text: 'Action Reference', link: '/reference/actions/' }
    ],
    sidebar: [
      {
        text: 'Guide',
        items: [
          { text: 'Home', link: '/' },
          { text: 'CLI Reference', link: '/cli' }
        ]
      },
      {
        text: 'Actions',
        items: [
          { text: 'Overview', link: '/reference/actions/' },
          { text: 'backup.run', link: '/reference/actions/backup-run' },
          { text: 'restore.app', link: '/reference/actions/restore-app' },
          { text: 'discover.scan', link: '/reference/actions/discover-scan' },
          { text: 'plugin.lint', link: '/reference/actions/plugin-lint' },
          { text: 'plugin.list', link: '/reference/actions/plugin-list' },
          { text: 'snapshots.list', link: '/reference/actions/snapshots-list' },
          { text: 'run.abort', link: '/reference/actions/run-abort' },
          { text: 'docs.export', link: '/reference/actions/docs-export' }
        ]
      }
    ]
  }
})
