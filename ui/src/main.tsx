import { Component, StrictMode, lazy, Suspense, type ErrorInfo, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import '@fontsource/inter/400.css'
import '@fontsource/inter/500.css'
import '@fontsource/inter/600.css'
import '@fontsource/jetbrains-mono/400.css'
import '@fontsource/jetbrains-mono/500.css'
import './index.css'
import './i18n'
import { TooltipProvider } from './components/ui/tooltip'
import { ToastHost } from './components/ToastHost'
import { ConfirmHost } from './components/ConfirmDialog'
import { App } from './App'

interface RootErrorBoundaryProps {
  children: ReactNode
  onReload?: () => void
}

interface RootErrorBoundaryState {
  error: Error | null
}

/**
 * Top-level failsafe ErrorBoundary so unexpected render faults degrade to a recoverable card
 * using declared theme CSS tokens (zero store/i18n runtime dependency) instead of unmounting `#root`.
 */
export class RootErrorBoundary extends Component<RootErrorBoundaryProps, RootErrorBoundaryState> {
  state: RootErrorBoundaryState = { error: null }

  static getDerivedStateFromError(error: unknown): RootErrorBoundaryState {
    if (error instanceof Error) return { error }
    return { error: new Error(typeof error === 'string' ? error : 'Unexpected render error') }
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error('[RootErrorBoundary] Uncaught render error:', error, info.componentStack)
  }

  private handleReload = () => {
    if (this.props.onReload) {
      this.props.onReload()
      return
    }
    if (typeof window !== 'undefined') {
      window.location.reload()
    }
  }

  private handleRetry = () => {
    this.setState({ error: null })
  }

  render(): ReactNode {
    if (!this.state.error) return this.props.children

    const detail = (this.state.error.message || 'Unexpected application error').slice(0, 400)
    return (
      <div
        role="alert"
        data-slot="root-error-boundary"
        style={{
          minHeight: '100vh',
          width: '100%',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          padding: '24px',
          background: 'var(--page)',
          color: 'var(--ink)',
          fontFamily: 'var(--font)',
        }}
      >
        <div
          style={{
            width: '100%',
            maxWidth: '460px',
            borderRadius: 'var(--r-card)',
            background: 'var(--surface)',
            boxShadow: 'var(--shadow-card)',
            padding: '24px',
            display: 'flex',
            flexDirection: 'column',
            gap: '14px',
          }}
        >
          <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
            <h1 style={{ margin: 0, fontSize: '16px', fontWeight: 600, color: 'var(--ink)' }}>
              Something went wrong
            </h1>
            <p style={{ margin: 0, fontSize: '13px', lineHeight: 1.5, color: 'var(--ink-2)' }}>
              The interface hit an unexpected rendering error. Reload the window to recover your session.
            </p>
          </div>
          <pre
            data-slot="root-error-detail"
            style={{
              margin: 0,
              padding: '10px 12px',
              borderRadius: 'var(--r-sm)',
              background: 'var(--inset)',
              border: '1px solid var(--line)',
              color: 'var(--red-ink)',
              fontFamily: 'var(--mono)',
              fontSize: '12px',
              lineHeight: 1.45,
              whiteSpace: 'pre-wrap',
              wordBreak: 'break-word',
              maxHeight: '140px',
              overflowY: 'auto',
            }}
          >
            {detail}
          </pre>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', justifyContent: 'flex-end' }}>
            <button
              type="button"
              data-root-error-retry
              onClick={this.handleRetry}
              style={{
                height: '32px',
                padding: '0 14px',
                borderRadius: 'var(--r-pill)',
                border: '1px solid var(--line-strong)',
                background: 'var(--surface)',
                color: 'var(--ink)',
                fontSize: '13px',
                fontWeight: 500,
                cursor: 'pointer',
              }}
            >
              Try Again
            </button>
            <button
              type="button"
              data-root-error-reload
              onClick={this.handleReload}
              style={{
                height: '32px',
                padding: '0 14px',
                borderRadius: 'var(--r-pill)',
                border: 'none',
                background: 'var(--ink)',
                color: 'var(--page)',
                fontSize: '13px',
                fontWeight: 500,
                cursor: 'pointer',
              }}
            >
              Reload
            </button>
          </div>
        </div>
      </div>
    )
  }
}

const isSpecimen =
  import.meta.env.DEV &&
  typeof window !== 'undefined' &&
  new URLSearchParams(window.location.search).has('specimen')

const Specimen = lazy(() => import('./specimen/Specimen'))

const rootEl = typeof document !== 'undefined' ? document.getElementById('root') : null
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <RootErrorBoundary>
        <TooltipProvider delayDuration={150}>
          {isSpecimen ? (
            <Suspense fallback={null}>
              <Specimen />
            </Suspense>
          ) : (
            <>
              <App />
              <ToastHost />
              <ConfirmHost />
            </>
          )}
        </TooltipProvider>
      </RootErrorBoundary>
    </StrictMode>,
  )
}
