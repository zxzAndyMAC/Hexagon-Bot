// Modal keyboard guard (components A17): prevents background workspace shortcuts
// from firing while a modal Dialog / AlertDialog is open.
// Emergency stop (shift+mod+.) is explicitly exempt so CUA freeze stays reachable in any state.
import { bindingFor, matches } from './keymap'

export function blockBackgroundDecision(e: KeyboardEvent): void {
  if (matches(e, bindingFor('pauseCua'))) return
  if (matches(e, 'mod+Enter')) {
    e.preventDefault()
    e.stopImmediatePropagation()
  }
}
