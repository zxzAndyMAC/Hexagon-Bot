import { test, expect } from '@playwright/test'
import { boot, snap, store, tr } from './helpers.ts'

/** R02 E14a: exercise the real Settings → SlotsSection search form in French.
 * The visual mock owns save/remove state; no host credentials or network are used. */
async function exerciseSlots(page: Parameters<typeof boot>[0], theme: 'light' | 'dark', names: { initial: string; custom: string; removed: string }) {
  await boot(page, { theme, lang: 'fr' })
  await store(page, 's.getState().closePendingDialog()')
  const settingsLabel = await tr(page, 'sidebar.settings')
  await page.locator(`button[aria-label^="${settingsLabel}"]`).first().click()
  await page.locator('[data-settings]').waitFor()
  const slotsLabel = await tr(page, 'settings.nav_slots')
  await page.locator('[data-settings] nav button, [data-settings] nav a').filter({ hasText: slotsLabel }).first().click()

  const section = page.locator('[aria-labelledby="search-backend-heading"]')
  await expect(section).toBeVisible()
  await expect(section.locator('h3')).toHaveText(await tr(page, 'providers.searchTitle'))
  await expect(section.getByRole('status')).toContainText(await tr(page, 'providers.searchState_configured'))
  await expect(section.locator('#search-backend-select')).toHaveValue('deepseek')
  await expect(section.locator('#search-backend-endpoint')).toHaveCount(0)
  await snap(page, names.initial)

  await section.locator('#search-backend-select').selectOption('custom')
  await expect(section.locator('#search-backend-endpoint')).toBeVisible()
  await section.locator('#search-backend-endpoint').fill('https://search.example.test/api')
  await section.getByRole('button', { name: await tr(page, 'providers.searchSave') }).click()
  await expect(section.getByRole('status')).toContainText(await tr(page, 'providers.searchState_configured'))
  await snap(page, names.custom)

  await section.getByRole('button', { name: await tr(page, 'providers.searchRemove') }).click()
  await expect(section.getByRole('status')).toContainText(await tr(page, 'providers.searchState_removed'))
  await expect(section.locator('#search-backend-select')).toBeFocused()
  await snap(page, names.removed)
}

test('R02 SlotsSection search settings in French light theme', async ({ page }) => {
  await exerciseSlots(page, 'light', {
    initial: 'settings-slots-fr',
    custom: 'settings-slots-custom-fr',
    removed: 'settings-slots-removed-fr',
  })
})

test('R02 SlotsSection search settings in French dark theme', async ({ page }) => {
  await exerciseSlots(page, 'dark', {
    initial: 'settings-slots-dark-fr',
    custom: 'settings-slots-dark-custom-fr',
    removed: 'settings-slots-dark-removed-fr',
  })
})
