import { expect, test } from '@playwright/test'
import { boot, store } from './helpers.ts'

for (const key of ['Enter', 'F8']) {
  test(`R04 French timeline sources open only on activation with ${key}`, async ({ page, context }) => {
    if (key === 'F8') await page.addInitScript(() => localStorage.setItem('hexagon.key.openSearchSource', 'F8'))
    const visits: string[] = []
    await context.route(/https?:\/\/source\.example\.test\//, async route => {
      visits.push(route.request().url())
      await route.fulfill({ contentType: 'text/plain', body: 'Synthetic source' })
    })
    await boot(page, { query: 'mockcitations', lang: 'fr' })
    await store(page, 's.getState().closePendingDialog()')
    await page.evaluate(() => window.dispatchEvent(new CustomEvent('hexagon:timeline-jump', { detail: 301 })))
    const sources = page.getByRole('list', { name: 'Sources', exact: true })
    await expect(sources).toContainText('Source indisponible')
    const first = sources.getByRole('link', { name: 'Fixture A' })
    const second = sources.getByRole('link', { name: 'Fixture B' })
    await first.focus()
    await page.keyboard.press('Tab')
    await expect(second).toBeFocused()
    expect(visits).toEqual([])
    const popup = page.waitForEvent('popup')
    if (key === 'F8') await expect(second).toHaveAttribute('title', /Ouvrir la source.*F8/)
    await page.keyboard.press(key)
    const opened = await popup
    await opened.waitForLoadState()
    expect(visits).toEqual(['http://source.example.test/second'])
    await opened.close()
  })
}
