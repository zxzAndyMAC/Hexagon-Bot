// Offline WK callback model. Use only navigation.json produced by this checkout's
// reused_callback_is_fenced_at_registration_and_script_execution test.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { createContext, runInContext } from "node:vm"

const scripts = join(process.env.HEX_W2A_REPORT_DIR, "navigation.json")
const [identify, oldFrame, newFrame] = JSON.parse(readFileSync(scripts, "utf8"))
const calls = []
function document(seed) {
  const window = {
    __TAURI_INTERNALS__: {
      runCallback(id, { event, payload }) {
        assert.equal(id, 17)
        assert.equal(event, "hex://server-frame")
        calls.push([payload.subscription_id, payload.payload.channel])
      },
    },
  }
  return createContext({ window, crypto: { getRandomValues: words => words.fill(seed) } })
}

const before = document(0)
runInContext(identify, before)
assert.equal(runInContext(oldFrame, before), true)
const after = document(1)
assert.equal(runInContext(oldFrame, after), false)
// Even a delayed identity evaluation from the old window reads the new marker.
assert.deepEqual(Array.from(runInContext(identify, after)), [1, 1, 1, 1])
assert.equal(runInContext(oldFrame, after), false)
runInContext(identify, after) // Second listener in the same document.
assert.equal(runInContext(oldFrame, after), false)
assert.equal(runInContext(newFrame, after), true)
assert.deepEqual(calls, [["old", "pty_output"], ["fresh", "browser_status"]])
