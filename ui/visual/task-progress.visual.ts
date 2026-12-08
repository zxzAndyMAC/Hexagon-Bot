import { test, expect } from '@playwright/test'
import { boot, settle, store, tr } from './helpers.ts'

for (const [theme, lang] of [
  ['light', 'zh-CN'],
  ['dark', 'zh-CN'],
  ['light', 'fr'],
  ['dark', 'fr'],
] as const) {
  test('task progress in the work session ' + theme + ' ' + lang, async ({ page }) => {
    await boot(page, { theme, lang, query: 'mocktaskplan=active' })
    const plan = page.getByRole('region', { name: await tr(page, 'taskPlan.title'), exact: true })
    await expect(plan).toHaveCount(1)
    await expect(plan).toContainText('Check the replacement cartridge')
    await expect(plan).toContainText('Waiting for the blue cartridge')
    const toggle = plan.locator('[data-slot=trace-collapsible-trigger]')
    await toggle.focus()
    await page.keyboard.press('Space')
    await expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await expect(toggle).toBeFocused()
    await page.keyboard.press('Enter')
    await expect(toggle).toHaveAttribute('aria-expanded', 'true')
    await expect(plan.locator('button button, button a')).toHaveCount(0)
    await toggle.blur()
    await plan.evaluate((el) => el.scrollIntoView({ block: 'center' }))
    await settle(page)
    if (theme === 'light' && lang === 'zh-CN') {
      // The centre of an odd-height virtual viewport rounds differently after
      // remeasurement. Frame the inspected plan at the top of its own scroller.
      await plan.evaluate(el => {
        const viewport = el.closest<HTMLElement>('[data-virtuoso-scroller]')
        if (!viewport) throw new Error('Missing work-session viewport')
        const contentTop = viewport.scrollTop + el.getBoundingClientRect().top - viewport.getBoundingClientRect().top
        viewport.scrollTo({top: Math.round(contentTop) - 12, behavior: 'instant'})
      })
      await settle(page)
      await expect(page).toHaveScreenshot('task-plan-workbench.png')
    }
    await store(page, 's.getState().closePendingDialog()')
    await page.evaluate(()=>window.dispatchEvent(new CustomEvent('hexagon:timeline-jump',{detail:301})))
    await settle(page)
    await expect(plan).toBeVisible()
    await expect(plan).toHaveScreenshot('task-plan-' + theme + '-' + lang + '.png')
  })
}
test('task progress retains the last facts for the ended child and shows the closeout note', async ({
  page,
}) => {
  await boot(page, { lang: 'fr', query: 'mocktaskplan=child' })
  const plan = page.getByRole('region', { name: await tr(page, 'taskPlan.title'), exact: true })
  const toggle = plan.locator('[data-slot=trace-collapsible-trigger]')
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await toggle.click()
  await expect(plan).toContainText(await tr(page, 'taskPlan.unknownChild'))
  const note = page.getByText(/Cette réponse est terminée.*sous-tâches en attente/)
  await expect(note).toBeVisible()
  await note.evaluate((el) => el.scrollIntoView({ block: 'center' }))
  await expect(note).toHaveScreenshot('task-closeout-fr.png')
})

test('long labels wrap at 200 percent, plus keyboard access in a narrow work session', async ({ page }) => {
  await boot(page, { query: 'mocktaskplan=active&mocklongplan' })
  const plan = page.locator('section.task-plan')
  await plan.waitFor()
  await plan.evaluate((el) => {
    el.style.width = '260px'
    el.style.zoom = '2'
  })
  const metrics = await plan.evaluate((el) => ({
    width: el.clientWidth,
    scroll: el.scrollWidth,
    note: el.querySelector('[data-slot=trace-description]')?.clientHeight ?? 0,
  }))
  expect(metrics.scroll).toBeLessThanOrEqual(metrics.width + 1)
  expect(metrics.note).toBeGreaterThan(20)
  const toggle = plan.locator('button').first()
  await toggle.focus()
  await page.keyboard.press('Enter')
  await expect(toggle).toBeFocused()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
})

test('returning owner can read the plan and use the existing pending shortcut within thirty seconds', async ({
  page,
}) => {
  await boot(page, { query: 'mocktaskplan=active' })
  const start = Date.now(),
    plan = page.locator('section.task-plan')
  await expect(plan.getByText('Compare the paper labels', { exact: true })).toBeVisible()
  await expect(plan.getByText('Record the result', { exact: true })).toBeVisible()
  await expect(plan.getByText('Waiting for the blue cartridge', { exact: true })).toBeVisible()
  const keyboard = await page.evaluate(() =>
    navigator.platform.includes('Mac') ? 'Meta+Enter' : 'Control+Enter',
  )
  const card = {
    id: 'paper-return',
    kind: 'permission',
    agent_id: 'a0',
    state: 'queued',
    payload: { tool: 'fs_read', target: 'labels.txt' },
  }
  // Only the browser fixture supplies this harmless permission. An actual click/key
  // goes through the production keyboard and decision handlers to the dev mock.
  await store(
    page,
    's.setState({pending:[' + JSON.stringify(card) + ']});s.getState().setModalScope("settings")',
  )
  await plan.locator('button').first().focus()
  await page.keyboard.press(keyboard)
  await expect(
    page.getByText(await tr(page, 'decisions.scopeBlocked'), { exact: true }).first(),
  ).toBeVisible()
  await store(page, 's.getState().setModalScope("workbench")')
  await page.keyboard.press(keyboard)
  await expect
    .poll(() => store(page, 'return s.getState().pending.some(q=>q.id==="paper-return")'))
    .toBe(false)
  await store(
    page,
    'const q=s.getState().pending.find(q=>q.kind==="push");if(!q)throw new Error("fixture missing");s.setState({pending:[q]})',
  )
  await page.keyboard.press(keyboard)
  await expect(
    page.getByText(await tr(page, 'decisions.pushNeedsClick'), { exact: true }).first(),
  ).toBeVisible()
  expect(Date.now() - start).toBeLessThan(30000)
})
