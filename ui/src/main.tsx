import { StrictMode, lazy, Suspense } from 'react'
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

const isSpecimen =
  import.meta.env.DEV &&
  typeof window !== 'undefined' &&
  new URLSearchParams(window.location.search).has('specimen')

const Specimen = lazy(() => import('./specimen/Specimen'))

createRoot(document.getElementById('root')!).render(
  <StrictMode>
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
  </StrictMode>,
)
