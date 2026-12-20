// Wave 3.4B Module 3 Tests: Interactive Artifact Sandbox Preview (5 types + strict CSP + postMessage triple verification + Tripwire + Blob revoke).
import { act, StrictMode, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { RightWorkbench } from './components/shell/RightWorkbench'
import { MarkdownBody } from './components/MarkdownBody'
import {
  ARTIFACT_IFRAME_SANDBOX,
  ARTIFACT_SANDBOX_CSP,
  buildSandboxedHtmlDocument,
  clampIframeHeight,
  LINK_COOLDOWN_MS,
  parseRfc4180Csv,
  sanitizeSvgMarkup,
  validateExternalHttpsHref,
} from './components/artifacts/artifactCsp'
import * as artifactCsp from './components/artifacts/artifactCsp'

const mermaidInitMock = vi.fn()
const mermaidRenderMock = vi.fn()

vi.mock('mermaid', () => ({
  default: {
    initialize: (...args: unknown[]) => mermaidInitMock(...args),
    render: (...args: unknown[]) => mermaidRenderMock(...args),
  },
}))

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport
let createdUrls: string[] = []
let revokedUrls: string[] = []
let origCreateObjectURL: typeof URL.createObjectURL
let origRevokeObjectURL: typeof URL.revokeObjectURL
let urlSeq = 0

async function renderNode(node: ReactNode) {
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
}

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  mermaidInitMock.mockReset()
  mermaidRenderMock.mockReset()
  createdUrls = []
  revokedUrls = []
  urlSeq = 0
  origCreateObjectURL = URL.createObjectURL
  origRevokeObjectURL = URL.revokeObjectURL
  URL.createObjectURL = vi.fn(() => {
    const u = `blob:https://hexagon.local/test-${++urlSeq}`
    createdUrls.push(u)
    return u
  })
  URL.revokeObjectURL = vi.fn((u: string) => {
    revokedUrls.push(u)
  })

  demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  URL.createObjectURL = origCreateObjectURL
  URL.revokeObjectURL = origRevokeObjectURL
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('W34B Artifact Sandbox CSP & Utility Invariants', () => {
  it('builds strict zero-network meta CSP document, strips user CSP/base tags, clamps height, and validates strict https URLs', () => {
    const doc = buildSandboxedHtmlDocument(
      '<html><head><base href="https://evil.test/"><meta http-equiv="Content-Security-Policy" content="default-src *"></head><body><h1>Safe</h1></body></html>',
      'tok-123',
      { mode: 'light', tokens: { '--surface': 'oklch(100% 0 0)' } },
    )
    expect(doc).toContain(`content="${ARTIFACT_SANDBOX_CSP}"`)
    expect(doc).not.toContain('default-src *')
    expect(doc).not.toContain('<base')
    expect(doc).not.toContain('__TAURI__')
    expect(doc).not.toContain('__TAURI_INTERNALS__')
    expect(ARTIFACT_IFRAME_SANDBOX).toBe('allow-scripts')

    expect(clampIframeHeight(10)).toBe(120)
    expect(clampIframeHeight(99999)).toBe(4000)
    expect(clampIframeHeight(520)).toBe(520)
    expect(clampIframeHeight(Number.NaN)).toBeNull()

    expect(validateExternalHttpsHref('https://example.com/path')).toBe('https://example.com/path')
    expect(validateExternalHttpsHref('http://example.com')).toBeNull()
    expect(validateExternalHttpsHref('javascript:alert(1)')).toBeNull()
    expect(validateExternalHttpsHref('https://user:pass@example.com')).toBeNull()
    expect(validateExternalHttpsHref('file:///etc/passwd')).toBeNull()

    const cleanSvg = sanitizeSvgMarkup(
      '<svg viewBox="0 0 20 20"><circle r="5" onload="alert(2)"/><animate attributeName="r" to="10"/><set attributeName="x" to="1"/><animateTransform type="rotate"/><animateMotion path="M0,0"/><style>svg{fill:red}</style><use href="https://evil.example/x.svg#id"/><script>alert(1)</script><foreignObject><b>x</b></foreignObject></svg>',
    )
    expect(cleanSvg).toContain('<circle')
    expect(cleanSvg).not.toContain('<script')
    expect(cleanSvg).not.toContain('foreignObject')
    expect(cleanSvg).not.toContain('onload')
    expect(cleanSvg).not.toContain('<animate')
    expect(cleanSvg).not.toContain('<set')
    expect(cleanSvg).not.toContain('<style')
    expect(cleanSvg).not.toContain('https://evil.example')

    // Fail-closed: non-SVG or stripped malicious input returns empty string (never raw fallback).
    expect(sanitizeSvgMarkup('<div><script>alert(1)</script></div>')).toBe('')
    expect(sanitizeSvgMarkup('<img src="x" onerror="alert(1)"/>')).toBe('')
    expect(sanitizeSvgMarkup('plain text without svg')).toBe('')

    expect(parseRfc4180Csv('a,b\n1,2').ok).toBe(true)
    expect(parseRfc4180Csv('a,b\n"unclosed,2').ok).toBe(false)
  })
})

describe('W34B Module 3: 5 Artifact Types, Launcher, Chat Link, PostMessage Security & Tripwire', () => {
  it('exposes Artifact in RightWorkbench launcher and opens from chat CodeBlock Preview button', async () => {
    await act(async () => {
      useAppStore.getState().addLauncherWorkbenchTab()
    })
    await renderNode(
      <div>
        <MarkdownBody>{'```html\n<div>Hello Artifact</div>\n```'}</MarkdownBody>
        <RightWorkbench />
      </div>,
    )

    expect(container!.querySelector('[data-workbench-launch="artifact"]')).not.toBeNull()
    const previewBtn = container!.querySelector<HTMLButtonElement>('[data-code-preview-artifact="html"]')!
    expect(previewBtn).not.toBeNull()
    await act(async () => {
      previewBtn.click()
    })
    expect(container!.querySelector('[data-slot="artifact-preview-pane"]')).not.toBeNull()
    expect(container!.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
  })

  it('renders Markdown (safe AST + TOC), CSV (sort/filter + malformed fallback), SVG (DOMPurify img blob + zoom), and Mermaid (lazy strict + error fallback)', async () => {
    // 1. Markdown + TOC
    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'Design Notes',
        kind: 'markdown',
        content: '# Overview\n\n## Security\n\nSafe text <script>window.__xss=1</script>',
      })
    })
    await renderNode(<RightWorkbench />)
    expect(container!.querySelector('[data-slot="artifact-markdown-view"]')).not.toBeNull()
    const tocBtn = container!.querySelector<HTMLButtonElement>('[data-md-toc-toggle]')!
    await act(async () => {
      tocBtn.click()
    })
    expect(container!.querySelector('[data-slot="artifact-markdown-toc"]')?.textContent).toContain('Security')
    expect((window as unknown as { __xss?: number }).__xss).toBeUndefined()

    // 2. CSV valid -> sort & filter -> malformed fallback to source
    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'metrics.csv',
        kind: 'csv',
        content: 'name,score\nBeta,10\nAlpha,40\n',
      })
    })
    expect(container!.querySelector('[data-slot="artifact-csv-view"]')).not.toBeNull()
    expect(container!.querySelector('[data-csv-row-count]')?.textContent).toContain('2')

    const exportJsonBtn = container!.querySelector<HTMLButtonElement>('[data-artifact-export-json]')!
    await act(async () => {
      exportJsonBtn.click()
    })
    expect(demo.w34b.lastExportedArtifact?.kind).toBe('json')

    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'broken.csv',
        kind: 'csv',
        content: 'a,b\n"unclosed quote,2',
      })
    })
    await flush()
    expect(useAppStore.getState().artifactViewMode).toBe('source')
    expect(container!.querySelector('[data-slot="artifact-fallback-banner"]')).not.toBeNull()

    // 3. SVG sanitized Blob URL <img> + zoom + revoke on switch
    const revokedBeforeSvg = revokedUrls.length
    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'diagram.svg',
        kind: 'svg',
        content: '<svg viewBox="0 0 10 10"><rect width="10" height="10"/><script>evil()</script></svg>',
      })
    })
    await flush()
    const svgImg = container!.querySelector<HTMLImageElement>('[data-slot="artifact-svg-img"]')!
    expect(svgImg).not.toBeNull()
    expect(svgImg.getAttribute('src')).toMatch(/^blob:/)
    expect(revokedUrls).not.toContain(svgImg.getAttribute('src'))
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-svg-zoom-in]')!.click()
    })
    expect(container!.querySelector('[data-svg-zoom-pct]')?.textContent).toBe('125%')

    // 4. Mermaid dynamic lazy load with strict securityLevel + htmlLabels:false
    mermaidRenderMock.mockResolvedValueOnce({
      svg: '<svg viewBox="0 0 20 20"><path d="M0 0 L10 10"/></svg>',
    })
    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'flow.mmd',
        kind: 'mermaid',
        content: 'graph TD; A-->B;',
      })
    })
    await flush()
    expect(revokedUrls.length).toBeGreaterThan(revokedBeforeSvg)
    expect(mermaidInitMock).toHaveBeenCalledWith(
      expect.objectContaining({
        securityLevel: 'strict',
        flowchart: { htmlLabels: false },
      }),
    )
    expect(container!.querySelector('[data-slot="artifact-svg-img"]')?.getAttribute('src')).toMatch(/^blob:/)

    // Mermaid syntax error -> auto fallback to Source + warning banner
    mermaidRenderMock.mockRejectedValueOnce(new Error('Parse error'))
    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'bad.mmd',
        kind: 'mermaid',
        content: 'graph >>> broken',
      })
    })
    await flush()
    expect(useAppStore.getState().artifactViewMode).toBe('source')
    expect(container!.querySelector('[data-slot="artifact-fallback-banner"]')).not.toBeNull()
  })

  it('enforces StrictMode-safe Blob lifecycle, hidden channelToken, postMessage triple verification, HTML-only export coercion, theme_sync without Blob reload, link_click 5s cooldown & Cancel-focused AlertDialog, pointer-events-none during resize, and load>=2 Tripwire', async () => {
    const generatedTokens: string[] = []
    const tokenSpy = vi.spyOn(artifactCsp, 'generateChannelToken').mockImplementation(() => {
      const tok = `tok-strict-${generatedTokens.length + 1}`
      generatedTokens.push(tok)
      return tok
    })

    const hostHtml = '<div>Host Owned Content</div>'
    await act(async () => {
      useAppStore.getState().openArtifactPreview({
        title: 'dashboard.html',
        kind: 'html',
        content: hostHtml,
      })
    })
    await renderNode(
      <StrictMode>
        <RightWorkbench />
      </StrictMode>,
    )
    await flush()

    const iframe = container!.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframe).not.toBeNull()
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts')
    expect(iframe.getAttribute('referrerpolicy')).toBe('no-referrer')
    // Plaintext channelToken MUST NEVER be exposed in host DOM attributes.
    expect(iframe.getAttribute('data-channel-token')).toBeNull()
    const initialBlobSrc = iframe.getAttribute('src')!
    expect(initialBlobSrc).toMatch(/^blob:/)
    // Under StrictMode double-mount, the mounted iframe's Blob URL must still be live (not revoked!).
    expect(revokedUrls).not.toContain(initialBlobSrc)
    const channelToken = generatedTokens[generatedTokens.length - 1]!
    expect(channelToken).toBeTruthy()
    tokenSpy.mockRestore()

    // Stub contentWindow for deterministic MessageEvent source & postMessage inspection
    const postedToIframe: unknown[] = []
    const fakeWin = {
      postMessage: (msg: unknown) => {
        postedToIframe.push(msg)
      },
    } as unknown as Window
    Object.defineProperty(iframe, 'contentWindow', { value: fakeWin, configurable: true })

    // 1. Forged messages (bad source / bad origin / bad channelToken) are strictly rejected
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: window,
          origin: 'null',
          data: { channel: channelToken, type: 'resize', height: 900 },
        }),
      )
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'https://evil.example',
          data: { channel: channelToken, type: 'resize', height: 900 },
        }),
      )
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: { channel: 'wrong-token', type: 'resize', height: 900 },
        }),
      )
    })
    expect(iframe.style.height).toBe('420px')

    // 2. Valid resize clamps height to [120, 4000]
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: { channel: channelToken, type: 'resize', height: 9999 },
        }),
      )
    })
    expect(iframe.style.height).toBe('4000px')

    // 3. Valid export_request uses HOST content only AND coerces mismatched kind ('png') to 'html' UTF-8 (never Png + Utf8!)
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: {
            channel: channelToken,
            type: 'export_request',
            kind: 'png',
            filenameSuggested: 'forged.png',
            content: '<script>forged()</script>',
          },
        }),
      )
    })
    expect(demo.w34b.lastExportedArtifact?.kind).toBe('html')
    expect(demo.w34b.lastExportedArtifact?.encoding).toBe('utf8')
    expect(demo.w34b.lastExportedArtifact?.filenameSuggested).toMatch(/\.html$/)
    expect(demo.w34b.lastExportedArtifact?.content).toBe(hostHtml)

    // 4. theme_sync updates via postMessage with ZERO Blob rebuild
    const createdCountBeforeTheme = createdUrls.length
    await act(async () => {
      document.documentElement.dataset.theme = 'dark'
      useAppStore.getState().setThemePref('dark')
    })
    await flush()
    expect(createdUrls.length).toBe(createdCountBeforeTheme)
    expect(iframe.getAttribute('src')).toBe(initialBlobSrc)
    expect(
      postedToIframe.some(
        (m) =>
          typeof m === 'object' &&
          m !== null &&
          (m as { type?: string; channel?: string; mode?: string }).type === 'theme_sync' &&
          (m as { channel?: string }).channel === channelToken &&
          (m as { mode?: string }).mode === 'dark',
      ),
    ).toBe(true)

    // 5. link_click: invalid scheme rejected, valid https opens AlertDialog, 5s cooldown drops spam, Confirm invokes openExternalHttps
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: { channel: channelToken, type: 'link_click', href: 'javascript:alert(1)' },
        }),
      )
    })
    expect(document.body.querySelector('[data-slot="artifact-external-link-dialog"]')).toBeNull()

    const nowSpy = vi.spyOn(Date, 'now').mockReturnValue(100_000)
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: { channel: channelToken, type: 'link_click', href: 'https://docs.hexagon.dev/guide' },
        }),
      )
    })
    const dialog = document.body.querySelector('[data-slot="artifact-external-link-dialog"]')
    expect(dialog).not.toBeNull()
    expect(dialog!.querySelector('[data-artifact-pending-url]')?.textContent).toBe('https://docs.hexagon.dev/guide')
    await flush()
    const cancelBtn = dialog!.querySelector<HTMLButtonElement>('[data-artifact-link-cancel]')!
    expect(cancelBtn).not.toBeNull()
    expect(document.activeElement).toBe(cancelBtn)

    // Confirm opens external HTTPS via client
    await act(async () => {
      dialog!.querySelector<HTMLButtonElement>('[data-artifact-link-confirm]')!.click()
    })
    expect(demo.w34b.lastOpenedExternalUrl).toBe('https://docs.hexagon.dev/guide')

    // Within 5s cooldown, second link_click is silently dropped
    nowSpy.mockReturnValue(100_000 + LINK_COOLDOWN_MS - 500)
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: { channel: channelToken, type: 'link_click', href: 'https://spam.example.com' },
        }),
      )
    })
    expect(document.body.querySelector('[data-slot="artifact-external-link-dialog"]')).toBeNull()
    nowSpy.mockRestore()

    // 6. Pointer-events-none applied while resizing workbench divider
    await act(async () => {
      useAppStore.getState().setWorkbenchResizing(true)
    })
    expect(iframe.className).toContain('pointer-events-none')
    await act(async () => {
      useAppStore.getState().setWorkbenchResizing(false)
    })
    expect(iframe.className).not.toContain('pointer-events-none')

    // 7. Tripwire: load >= 2 immediately destroys iframe, revokes Blob URL, and falls back to Source + warning
    await act(async () => {
      iframe.dispatchEvent(new Event('load'))
    })
    expect(useAppStore.getState().artifactViewMode).toBe('preview')
    await act(async () => {
      iframe.dispatchEvent(new Event('load'))
    })
    expect(revokedUrls).toContain(initialBlobSrc)
    expect(useAppStore.getState().artifactViewMode).toBe('source')
    expect(container!.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    expect(container!.querySelector('[data-slot="artifact-fallback-banner"]')).not.toBeNull()
  })
})
