import { expect, test } from '@playwright/test'
import { boot, snap, tr } from './helpers.ts'

for (const theme of ['light','dark'] as const) {
  test('agent capabilities '+theme, async ({page}) => {
    if(theme === 'dark') await page.setViewportSize({width:720,height:900})
    await boot(page,{theme,lang:theme==='dark'?'fr':'zh-CN'})
    await page.locator('[data-nav="runtime"], [data-rail="runtime"] button').click()
    const view=page.locator('[data-runtime-overview]')
    await view.getByRole('button',{name:await tr(page,'capability.title'),exact:true}).click()
    const panel=view.locator('[data-agent-capabilities]')
    const agent=panel.getByRole('combobox',{name:await tr(page,'runtime.agent')})
    await agent.selectOption('a5')
    await expect(panel.locator('[data-service="archive"]')).toContainText(await tr(page,'mcp.remoteHint'))
    await expect(panel.locator('[data-service="docs"]')).toContainText(await tr(page,'capability.noServiceGrant'))
    await expect(panel.locator('[data-skill="review-notes"]')).toContainText(await tr(page,'capability.otherSkill'))
    await snap(page,'runtime-capabilities-'+theme)
    await panel.getByRole('button',{name:await tr(page,'settings.nav_mcp')}).click()
    await page.locator('[data-settings]').getByRole('button',{name:await tr(page,'settings.back')}).click()
    await expect(agent).toHaveValue('a5')
    await panel.getByRole('button',{name:await tr(page,'agent.editRole')}).click()
    await expect(panel.locator('[data-role-editor]')).toBeVisible()
  })
}

for (const theme of ['light','dark'] as const) {
  test('execution evidence '+theme,async({page})=>{
    const narrow=theme==='dark'
    if(narrow)await page.setViewportSize({width:720,height:900})
    await boot(page,{query:'mockevidence',theme,lang:narrow?'fr':'zh-CN'})
    await page.locator('[data-nav="runtime"], [data-rail="runtime"] button').click()
    const results=page.locator('[data-runtime-results]')
    await results.getByRole('button',{name:await tr(page,'executionEvidence.waterfall')+' #81'}).click()
    const waterfall=results.locator('[data-evidence-surface]')
    await expect(waterfall.locator('[data-node="85"]')).toBeVisible()
    await snap(page,'runtime-waterfall-'+theme)
    const started=Date.now()
    await waterfall.locator('[data-node="83"]').click()
    const panel=page.locator('[data-evidence-surface]:visible')
    await expect(panel.locator('aside')).toContainText('docs/verification.md')
    await expect(panel.locator('aside')).toContainText('owner denied')
    await expect(panel.locator('aside')).toContainText(await tr(page,'executionEvidence.noDiagnostic'))
    expect(Date.now()-started).toBeLessThan(30_000)
    await snap(page,'runtime-execution-'+theme)
    await panel.getByRole('button',{name:'#82',exact:true}).first().click()
    const attempts=panel.getByRole('region',{name:await tr(page,'requestAttempts.title')})
    await expect(attempts.locator('li')).toHaveCount(3)
    await attempts.locator('summary').last().click()
    await expect(attempts).toContainText('review-v2.1')
    await expect(attempts).toContainText(await tr(page,'usage.unknownCost'))
    await panel.locator('[data-node="83"]').click()
    await panel.getByText(await tr(page,'executionEvidence.list'),{exact:true}).click()
    await expect(panel.locator('[data-node="83"]')).toHaveAttribute('aria-pressed','true')
    await panel.getByRole('button',{name:await tr(page,'executionEvidence.locate')}).click()
    await expect(page.locator('[data-conversation]')).toBeVisible()
    const source=page.locator('[data-timeline-event="83"]').getByRole('button',{name:await tr(page,'executionEvidence.open')+' #83'})
    await expect(source).toBeVisible()
    await source.click()
    await expect(panel.locator('aside')).toContainText('docs/verification.md')
    // Reopening the same original event resets a later internal selection.
    await panel.locator('[data-node="85"]').click()
    await page.getByRole('button',{name:await tr(page,'canvas.backToChat')}).click()
    await source.click()
    await expect(panel.locator('[data-node="83"]')).toHaveAttribute('aria-pressed','true')
    await panel.locator('[data-node="83"]').press('Escape')
    await expect(results.getByRole('table')).toBeVisible()
  })
}

for (const theme of ['light', 'dark'] as const) {
  test('runtime overview ' + theme, async ({ page }) => {
    const narrow = theme === 'dark'
    if (narrow) await page.setViewportSize({ width: 720, height: 900 })
    await boot(page, { theme, lang: narrow ? 'fr' : 'zh-CN' })
    await page.locator('[data-nav="runtime"], [data-rail="runtime"] button').click()
    const view = page.locator('[data-runtime-overview]')
    await expect(view.getByRole('table')).toContainText('QA')
    await expect(view.getByRole('table')).toContainText(await tr(page, 'runtime.waiting'))
    await snap(page, narrow ? 'runtime-overview-dark-narrow-fr' : 'runtime-overview-light')
    await view.getByRole('combobox', { name: await tr(page, 'runtime.status') }).selectOption('unknown')
    await expect(view.getByRole('table')).toContainText('PM')
    await expect(view.getByRole('table')).not.toContainText('QA')
    await view.getByRole('button', { name: await tr(page, 'canvas.backToChat') }).click()
    await expect(page.locator('[data-conversation]')).toBeVisible()
    await expect(view).toBeHidden()
  })
}
