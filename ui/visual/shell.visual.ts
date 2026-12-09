// 截图回归 · 工作台面（票 ui-redesign 17）：外壳、待决坞、画布、托管、用量、恢复、会话异常（of1015 #11）。深浅两套 + fr 主界面。
import { expect, test, type Page } from '@playwright/test'
import { boot, settle, snap, store, THEMES, type Lang, type Theme } from './helpers.ts'

/** 等待时间线就绪后跳到某条事件并藏起钉住条（与票 16 截图同一取景）。 */
async function jump(page: Page, seq: number) {
  // 先等首屏虚拟列表 settle 完（aria-busy=false），避免加载期与跳转竞态。
  await page.locator('[aria-busy="false"] [data-virtuoso-scroller]').first().waitFor({ state: 'visible' })
  await page.addStyleTag({ content: '.tl-pin { display: none !important }' })
  // 藏起 .tl-pin 会放大视口高度；等布局与 ResizeObserver 生效后再触发跳转，防止 clientHeight 滞后。
  await page.waitForFunction(() => {
    const pin = document.querySelector<HTMLElement>('.tl-pin')
    const sc = document.querySelector<HTMLElement>('[data-virtuoso-scroller]')
    return (!pin || pin.getBoundingClientRect().height === 0) && !!sc && sc.clientHeight > 0
  })
  await settle(page, 150)

  // 根因（FIX-GATE18-STRIP，续 2026-10-17 约 32px / 2% 错位问题）：
  // 1) Virtuoso 的 overscan（increaseViewportBy: 600）上沿恰好落在带 CSS 纵向 margin（不计入
  //    ResizeObserver offsetHeight，约 16px）的历史行上（如 managed-strip 的 item:75 / 1000026）。
  //    目标行（seq=122）的理想居中位落在这段 16px 卸载/重挂跳变缝内，使 useTimelineViewport.jumpToRow
  //    的两帧 rAF centerEvent 形成双稳态震荡：
  //      - 状态 A（基线，行已挂）：evTop ≈ idealTop + 16px（scrollTop 较小）
  //      - 状态 B（错位 ~32px / 17–20k px，行已卸）：evTop ≈ idealTop - 16px（scrollTop 较大）
  // 2) 高负载或并行跑时，Virtuoso 的 scrollToIndex / React commit 晚一帧，jumpToRow 落到状态 B；
  //    且两次 centerEvent 在 {A, B} 上构成对合（B→A→B），旧逻辑只判「连续三次签名相同」会误把状态 B 当成已收敛。
  // 确定性收敛：先走真实 hexagon:timeline-jump 完成松钉与初定位；若落到状态 B（delta < -1px），
  // 以一次带 wheel 意图（deltaY=0，不触发 loadOlder）的 scrollTop += delta 补齐被竞态错过的居中校正，
  // 让 useTimelineViewport 更新 anchor 并避免 onHeight 的 restoreAnchor 拉回状态 B；
  // 最后连续多帧验证 scrollTop / scrollHeight / 目标行 top / 渲染行高完全稳定且 delta ∈ [-1, 20]。
  const inspect = () => page.evaluate((targetSeq) => {
    const sc = document.querySelector<HTMLElement>('[data-virtuoso-scroller]')
    if (!sc) return null
    const ev = sc.querySelector<HTMLElement>(`[data-timeline-event="${targetSeq}"], [data-timeline-result="${targetSeq}"]`)
    const scRect = sc.getBoundingClientRect()
    const evRect = ev?.getBoundingClientRect() ?? null
    const idealTop = evRect ? scRect.top + Math.max(0, (sc.clientHeight - evRect.height) / 2) : null
    const delta = evRect && idealTop != null ? evRect.top - idealTop : null
    const heights = [...sc.querySelectorAll<HTMLElement>('[data-item-index]')]
      .map((r) => `${r.dataset.itemIndex}:${r.offsetHeight}`)
      .join('.')
    const sig = `${Math.round(sc.scrollTop)}:${sc.scrollHeight}:${sc.clientHeight}:${evRect ? Math.round(evRect.top * 2) : 'none'}:${heights}`
    return { found: !!evRect, delta, sig, scrollTop: sc.scrollTop, scrollHeight: sc.scrollHeight }
  }, seq)

  const waitStable = async () => {
    let prev = ''
    let stable = 0
    for (let k = 0; k < 20; k++) {
      await page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))))
      await page.waitForTimeout(80)
      const cur = await inspect()
      if (cur && cur.sig === prev) {
        stable++
        if (stable >= 2) return cur
      } else {
        prev = cur?.sig ?? ''
        stable = 0
      }
    }
    return inspect()
  }

  for (let attempt = 0; attempt < 8; attempt++) {
    await page.evaluate((d) => window.dispatchEvent(new CustomEvent('hexagon:timeline-jump', { detail: d })), seq)
    const state = await waitStable()
    if (!state || !state.found || state.delta == null) continue

    if (state.delta < -1) {
      await page.evaluate((targetSeq) => {
        const sc = document.querySelector<HTMLElement>('[data-virtuoso-scroller]')
        const ev = sc?.querySelector<HTMLElement>(`[data-timeline-event="${targetSeq}"], [data-timeline-result="${targetSeq}"]`)
        if (!sc || !ev) return
        const scRect = sc.getBoundingClientRect()
        const evRect = ev.getBoundingClientRect()
        const idealTop = scRect.top + Math.max(0, (sc.clientHeight - evRect.height) / 2)
        const delta = evRect.top - idealTop
        if (delta >= -1) return
        sc.dispatchEvent(new WheelEvent('wheel', { deltaY: 0, bubbles: true }))
        sc.scrollTop = Math.max(0, sc.scrollTop + delta)
      }, seq)
      // 等 250ms userUntil 窗口结束后再验稳，确保 onHeight / ResizeObserver 不会把落点拉回。
      await page.waitForTimeout(300)
      const settled = await waitStable()
      if (settled?.found && settled.delta != null && settled.delta >= -1 && settled.delta <= 20) {
        return
      }
      continue
    }

    if (state.delta <= 20) {
      const confirmed = await waitStable()
      if (confirmed?.sig === state.sig && confirmed.delta != null && confirmed.delta >= -1 && confirmed.delta <= 20) {
        return
      }
    }
  }

  const final = await inspect()
  throw new Error(`jump(${seq}) failed to converge deterministically: ${JSON.stringify(final)}`)
}

async function shell(page: Page, theme: Theme, lang: Lang, tag: string) {
  await boot(page, { theme, lang })
  await snap(page, `shell-dock-open-${tag}`)
  await store(page, 's.getState().closePendingDialog()')
  await snap(page, `shell-dock-collapsed-${tag}`)
  // owner-followups-1015 #26：不可逆卡（推送）的红 30% 环线贴合坞的 16 圆角——曾画在直角卡盒上、四角戳出坞外。
  // 走托管报告「定位到卡」同一事件翻页（同时展开坞），不绑页码；放在收起图之后，
  // 免得坞变高后时间线滚动落点漂移带进 collapsed 基线（首版放在前面，collapsed-light 差 12px）。
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('hexagon:locate-pending', { detail: 'q-pub' })))
  // 只拍坞本身（外留 12px 看四角是否戳出）：坞变高后上方时间线会重新量行，整屏拍会把这段量测抖动带进基线。
  const dock = page.locator('.dock')
  await page.locator('.dock-card[data-danger]').waitFor()
  await settle(page, 250)
  const box = await dock.boundingBox()
  if (!box) throw new Error('dock not rendered')
  await expect(page).toHaveScreenshot(`shell-dock-danger-${tag}.png`,
    { clip: { x: box.x - 12, y: box.y - 12, width: box.width + 24, height: box.height + 24 } })
}

async function canvas(page: Page, theme: Theme, lang: Lang, tag: string) {
  await boot(page, { theme, lang })
  await store(page, 's.getState().closePendingDialog(); s.getState().openCanvas("artifacts")')
  await snap(page, `canvas-side-${tag}`)
  await store(page, 's.getState().toggleCanvasFull()')
  await snap(page, `canvas-full-${tag}`)
  // owner-followups-1015 #05（A16b）：页签右键菜单；唯一页签 → 关闭其他 / 关闭右侧禁用写原因，列表页签无复制路径。
  await page.locator('[data-canvas-tab]').first().click({ button: 'right' })
  await page.locator('[data-slot="context-menu-content"]').waitFor()
  await snap(page, `canvas-tab-menu-${tag}`)
  // owner-followups-1015 #06（A22「溢出」）：页签放不下 → 压到 96 + 横向滚动，最新打开的滚进视区，固定页签钉左；
  // 「全部页签」菜单 >10 条出搜索（打开即聚焦）。
  await page.keyboard.press('Escape')
  await store(page, `const st = s.getState(); st.toggleCanvasFull(); for (const p of ${JSON.stringify(OVERFLOW_PATHS)}) st.openTab({ id: 'art:' + p, kind: 'artifact', title: p, path: p })`)
  await snap(page, `canvas-tab-overflow-${tag}`)
  await page.locator('[data-canvas-all-tabs]').click()
  await page.locator('[data-all-tabs-search]').waitFor()
  await snap(page, `canvas-all-tabs-${tag}`)
  // owner-followups-1015 #07（A16b 文件树行）：文件行右键 → 打开 · 插入到输入条 · 复制路径 · 在访达中显示（macOS 基线）。
  await page.keyboard.press('Escape')
  await store(page, 's.getState().openCanvas("files")')
  const readme = page.locator('[role="treeitem"]', { hasText: 'README.md' })
  await readme.click({ button: 'right' })
  await page.locator('[data-slot="context-menu-content"]').waitFor()
  await snap(page, `file-tree-menu-${tag}`)
}

/** 12 个产物页签 + 固定「产物」清单 = 13 条（>10 出搜索）；最后一个是 mock 里有内容的产物。 */
const OVERFLOW_PATHS = [
  'specs/prd.md', 'ui/screens.md', 'api/spec.md', 'tests/qa-report.md', 'reviews/be-spec.md', 'docs/impl-notes.md',
  'docs/markdown-demo.md', 'proposals/p2.md', 'scripts/seed.py', 'src/recipes.ts', 'crates/core/src/api.rs', 'docs/arch.md',
]

async function managed(page: Page, theme: Theme, lang: Lang, tag: string) {
  await boot(page, { theme, lang, query: 'mockmanaged' })
  await store(page, 's.getState().closePendingDialog()')
  await page.locator('[data-managed-strip]').waitFor({ state: 'visible' })
  await jump(page, 122)
  await snap(page, `managed-strip-${tag}`)
  await page.locator('[data-managed-state]').first().click()
  await page.locator('[data-managed-menu] button').first().click()
  await snap(page, `managed-report-${tag}`)
}

async function usage(page: Page, theme: Theme, lang: Lang, tag: string, quick = true) {
  await boot(page, { theme, lang })
  await store(page, 's.getState().closePendingDialog()')
  if (quick) {
    await page.locator('[data-usage-tier]').first().click()
    await snap(page, `usage-quick-${tag}`)
    // 重新载入再开详情：Esc 关浮层后焦点回到入口按钮，tooltip 会挂进详情图
    await boot(page, { theme, lang })
    await store(page, 's.getState().closePendingDialog()')
  }
  await store(page, 's.getState().openUsageDetail()')
  await snap(page, `usage-detail-${tag}`)
}

/** owner-followups-1015 #11（C12a 第 9 项）：会话异常 + 坞展开。会话卡曾常驻钉在时间线顶部，1440×900 下
 * 把钉住的归来摘要压到约 170px、「需要你处理」被裁；收成头部胶囊后这一段必须整段落在视区与钉顶区内。 */
async function sessionAlert(page: Page, theme: Theme, lang: Lang, tag: string) {
  await boot(page, { theme, lang, query: 'mocksessionalert' })
  await page.locator('[data-header] [data-session-pill="err"]').waitFor()
  await page.locator('.dock').waitFor()
  const label = page.locator('.tl-pin .tl-rs-label').first()
  await label.waitFor()
  const [pin, box] = await Promise.all([page.locator('.tl-pin').boundingBox(), label.boundingBox()])
  if (!pin || !box) throw new Error('return summary not rendered')
  expect(box.y).toBeGreaterThanOrEqual(pin.y)
  expect(box.y + box.height).toBeLessThanOrEqual(pin.y + pin.height)
  await snap(page, `session-alert-dock-${tag}`)
}

for (const theme of THEMES) {
  test.describe(`workbench ${theme}`, () => {
    test('session alert + dock open', ({ page }) => sessionAlert(page, theme, 'zh-CN', theme))
    test('shell + pending dock', ({ page }) => shell(page, theme, 'zh-CN', theme))
    test('canvas side-by-side + full width', ({ page }) => canvas(page, theme, 'zh-CN', theme))
    test('managed strip + report', ({ page }) => managed(page, theme, 'zh-CN', theme))
    test('usage quick + detail', ({ page }) => usage(page, theme, 'zh-CN', theme))
    test('model recovery strips', async ({ page }) => {
      await boot(page, { theme, query: 'mockrecovery' })
      await store(page, 's.getState().closePendingDialog()')
      await jump(page, 131)
      await snap(page, `recovery-model-${theme}`)
    })
  })
}

// fr：主界面浅色一套（长文案撑破布局最容易在法语暴露）
test.describe('workbench fr', () => {
  test('shell + pending dock', ({ page }) => shell(page, 'light', 'fr', 'fr'))
  test('canvas', ({ page }) => canvas(page, 'light', 'fr', 'fr'))
  test('managed', ({ page }) => managed(page, 'light', 'fr', 'fr'))
  test('usage detail', ({ page }) => usage(page, 'light', 'fr', 'fr', false))
})
