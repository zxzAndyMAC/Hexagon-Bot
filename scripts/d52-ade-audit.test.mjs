#!/usr/bin/env node
// Negative-control and edge-case verification suite for scripts/d52-ade-audit.mjs.
// Pure Node.js ESM, zero external npm dependencies, isolated temp dirs under /tmp.

import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { performance } from 'node:perf_hooks'

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url))
const AUDIT_SCRIPT = path.join(SCRIPT_DIR, 'd52-ade-audit.mjs')

const HIDDEN_AGENT_MARKER = `.${'o'}${'r'}${'c'}${'a'}`
const CN_VOICE_VENDOR = '\u8c46\u5305'

function writeText(root, rel, content) {
  const abs = path.join(root, rel)
  fs.mkdirSync(path.dirname(abs), { recursive: true })
  fs.writeFileSync(abs, content, 'utf8')
}

function runAudit(root, extraArgs = []) {
  const res = spawnSync(
    process.execPath,
    [AUDIT_SCRIPT, '--root', root, '--json', ...extraArgs],
    {
      encoding: 'utf8',
      env: { ...process.env, TMPDIR: '/tmp' },
    },
  )
  let json = null
  if (res.stdout && res.stdout.trim().startsWith('{')) {
    json = JSON.parse(res.stdout)
  }
  return { status: res.status, stdout: res.stdout, stderr: res.stderr, json }
}

function createCleanSyntheticRepo() {
  const dir = fs.mkdtempSync(path.join('/tmp', 'd52-audit-test-'))

  // Root Cargo.toml with valid 8-crate workspace
  writeText(
    dir,
    'Cargo.toml',
    `[workspace]
resolver = "2"
members = [
  "crates/hex-core",
  "crates/hex-protocol",
  "crates/hex-agent",
  "crates/hex-telemetry",
  "crates/hex-cua",
  "crates/hex-browser",
  "crates/hex-daemon",
  "crates/hex-desktop",
]
`,
  )

  const crateManifests = {
    'hex-core': `[package]
name = "hex-core"
version = "0.1.0"

[dev-dependencies]
proptest = "1"

[lints]
workspace = true
`,
    'hex-protocol': `[package]
name = "hex-protocol"
version = "0.1.0"

[lints]
workspace = true
`,
    'hex-agent': `[package]
name = "hex-agent"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }

[lints]
workspace = true
`,
    'hex-telemetry': `[package]
name = "hex-telemetry"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }

[lints]
workspace = true
`,
    'hex-cua': `[package]
name = "hex-cua"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }

[lints]
workspace = true
`,
    'hex-browser': `[package]
name = "hex-browser"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }

[lints]
workspace = true
`,
    'hex-daemon': `[package]
name = "hex-daemon"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }
hex-protocol = { path = "../hex-protocol" }
hex-agent = { path = "../hex-agent" }
hex-telemetry = { path = "../hex-telemetry" }
hex-cua = { path = "../hex-cua" }
hex-browser = { path = "../hex-browser" }
rusqlite = "0.40"

[lints]
workspace = true
`,
    'hex-desktop': `[package]
name = "hex-desktop"
version = "0.1.0"

[dependencies]
hex-protocol = { path = "../hex-protocol" }

[lints]
workspace = true
`,
  }

  for (const [name, toml] of Object.entries(crateManifests)) {
    writeText(dir, `crates/${name}/Cargo.toml`, toml)
  }

  // Minimal crate roots + declared #[cfg(test)] submodule
  writeText(
    dir,
    'crates/hex-core/src/lib.rs',
    `pub fn ok() -> bool { true }

#[cfg(test)]
mod helper_tests;
`,
  )
  writeText(
    dir,
    'crates/hex-core/src/helper_tests.rs',
    `// Declared test-only submodule must not trigger R02 orphan or R03/R10 prod rules.
pub fn sample() {
    let _org = "hexagon-org";
    let _p1 = "/Users/alice/fixture";
    let _p2 = r"C:\\Users\\alice\\fixture";
    let _m = "${HIDDEN_AGENT_MARKER}/state";
    let _x = Some(1).unwrap();
}
`,
  )
  writeText(
    dir,
    'crates/hex-protocol/src/lib.rs',
    `pub mod ade_p0;
`,
  )
  writeText(
    dir,
    'crates/hex-protocol/src/ade_p0.rs',
    `pub fn doc_hint() -> &'static str {
    "mentioning unsafe or .unwrap() or panic!(...) in a doc string is safe"
}

#[cfg(test)]
mod tests {
    #[allow(dead_code)]
    fn test_only_stuff() {
        let _x = Some(1).unwrap();
        let _y = Some(2).expect("ok");
        let _org = "hexagon-org";
        let _m = "${HIDDEN_AGENT_MARKER}/tmp";
        if false {
            unsafe {}
            panic!("boom");
            todo!();
        }
    }
}
`,
  )

  writeText(dir, 'crates/hex-telemetry/src/lib.rs', 'pub fn ok() {}\n')
  writeText(dir, 'crates/hex-cua/src/lib.rs', 'pub fn ok() {}\n')
  writeText(dir, 'crates/hex-browser/src/lib.rs', 'pub fn ok() {}\n')
  writeText(dir, 'crates/hex-desktop/src/lib.rs', 'pub fn ok() {}\n')

  // hex-agent with ReadOnlyPlan-gated locks + #[cfg(test)] unconditional locks
  writeText(
    dir,
    'crates/hex-agent/src/lib.rs',
    `pub mod live;
`,
  )
  writeText(
    dir,
    'crates/hex-agent/src/live/mod.rs',
    `pub mod native;
`,
  )
  writeText(
    dir,
    'crates/hex-agent/src/live/native.rs',
    `const DENY_TOOLS: &[u8] = b"deny";

pub enum SessionPermissionMode {
    ReadOnlyPlan,
    WorkspaceAuto,
}

pub fn build_args(mode: SessionPermissionMode) -> Vec<&'static str> {
    let mut out = Vec::new();
    if matches!(mode, SessionPermissionMode::ReadOnlyPlan) {
        out.extend(["--tools", ""]);
    }
    match mode {
        SessionPermissionMode::ReadOnlyPlan => {
            out.extend(["--sandbox", "read-only"]);
            let _ = DENY_TOOLS;
        }
        SessionPermissionMode::WorkspaceAuto => {}
    }
    out
}

#[cfg(test)]
mod tests {
    fn fixture() {
        let _ = ["--tools", "", "--sandbox", "read-only"];
        let _ = super::DENY_TOOLS;
    }
}
`,
  )

  // Production wiring must preserve an injected quota factory.
  writeText(
    dir,
    'crates/hex-daemon/src/lib.rs',
    `pub mod transport;
`,
  )
  writeText(
    dir,
    'crates/hex-daemon/src/transport/mod.rs',
    `#[derive(Default)]
pub struct HostServices {
    quota_source_factory: Option<fn()>,
}

impl HostServices {
    pub fn with_github(self) -> Self {
        self
    }
    fn default_production_quota_source_factory(&self) -> fn() {
        || {}
    }
}

pub fn boot_prod() -> HostServices {
    let mut host = HostServices::default().with_github();
    if host.quota_source_factory.is_none() {
        host.quota_source_factory = Some(host.default_production_quota_source_factory());
    }
    host
}
`,
  )

  // Minimal clean UI
  writeText(
    dir,
    'ui/package.json',
    JSON.stringify(
      {
        name: 'ui-fixture',
        private: true,
        dependencies: {
          react: '^19.0.0',
          '@scope/pkg': '^1.0.0',
          'css-helper': '^1.0.0',
        },
        devDependencies: {
          vitest: '^5.0.0',
        },
      },
      null,
      2,
    ) + '\n',
  )
  writeText(
    dir,
    'ui/src/index.css',
    `@import "css-helper";\n`,
  )
  writeText(
    dir,
    'ui/src/App.tsx',
    `import React from 'react'
import { widget } from '@scope/pkg/subpath'

export function App() {
  return React.createElement('div', null, widget())
}
`,
  )
  writeText(
    dir,
    'ui/src/App.test.tsx',
    `// Tests may reference vendor names, org names, and fake paths freely.
export const testFixture = {
  vendor: '${CN_VOICE_VENDOR}',
  org: 'hexagon-org',
  path: '/Users/alice/test',
}
`,
  )
  writeText(
    dir,
    'ui/src/components/settings/VoiceInputTab.tsx',
    `export const VOICE_PROVIDERS = [{ id: 'volc', label: '${CN_VOICE_VENDOR}' }]\n`,
  )
  writeText(dir, 'ui/src/store.ts', 'export const store = {}\n')
  writeText(dir, 'ui/src/transport/demoTransport.ts', 'export const demo = {}\n')

  // Passing helper scripts for R06, R07, R08
  writeText(dir, 'ui/scripts/check-tokens.mjs', 'console.log("tokens ok")\n')
  writeText(dir, 'ui/scripts/check-i18n.mjs', 'console.log("i18n ok")\n')
  writeText(dir, 'scripts/check-workspace-dag.py', 'print("dag ok")\n')

  return dir
}

function withFixture(fn) {
  const dir = createCleanSyntheticRepo()
  try {
    fn(dir)
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
}

function getCheck(report, ruleId) {
  const chk = report.checks.find((c) => c.id === ruleId)
  assert.ok(chk, `Expected check ${ruleId} in report`)
  return chk
}

const tests = []
function test(name, fn) {
  tests.push({ name, fn })
}

test('01. Clean synthetic repo passes all 11 rules with 0 false positives', () => {
  withFixture((dir) => {
    const res = runAudit(dir)
    assert.equal(res.status, 0, `Expected exit 0, got ${res.status}:\n${res.stdout}\n${res.stderr}`)
    assert.ok(res.json, 'Expected valid JSON output')
    assert.equal(res.json.ok, true)
    assert.equal(res.json.summary.passed, 11)
    assert.equal(res.json.summary.failed, 0)
    assert.equal(res.json.summary.totalChecks, 11)
    assert.equal(res.json.summary.totalViolations, 0)
  })
})

test('02. R01 catches unused frontend dep even when import is commented out', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'ui/package.json',
      `{
  "name": "ui-fixture",
  "dependencies": {
    "react": "^19.0.0",
    "@scope/pkg": "^1.0.0",
    "css-helper": "^1.0.0",
    "monaco-editor": "^0.52.2"
  }
}
`,
    )
    writeText(
      dir,
      'ui/src/App.tsx',
      `import React from 'react'
import { widget } from '@scope/pkg/subpath'
// import 'monaco-editor'
/* import * as monaco from 'monaco-editor' */
export const x = [React, widget]
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r01 = getCheck(res.json, 'R01')
    assert.equal(r01.ok, false)
    assert.equal(r01.violations.length, 1)
    assert.equal(r01.violations[0].file, 'ui/package.json')
    assert.equal(r01.violations[0].line, 7)
    assert.match(r01.violations[0].message, /monaco-editor/)
  })
})

test('03. R02a catches HostServices::with_github called only inside #[cfg(test)]', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-daemon/src/transport/mod.rs',
      `#[derive(Default)]
pub struct HostServices;

impl HostServices {
    pub fn with_github(self) -> Self {
        self
    }
}

pub fn boot_prod() -> HostServices {
    HostServices::default()
}

#[cfg(test)]
mod tests {
    use super::HostServices;
    fn only_in_test() {
        let _ = HostServices::default().with_github();
    }
}
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r02 = getCheck(res.json, 'R02')
    assert.equal(r02.ok, false)
    assert.ok(r02.violations.some((v) => /default_production_quota_source_factory/.test(v.message)))
    assert.ok(
      r02.violations.some(
        (v) => v.file === 'crates/hex-daemon/src/transport/mod.rs' && v.line === 5 && /with_github/.test(v.message),
      ),
      `Unexpected R02 violations: ${JSON.stringify(r02.violations)}`,
    )
  })
})

test('04. R02b catches orphan undeclared crates/hex-core/src/orphan_dead.rs', () => {
  withFixture((dir) => {
    writeText(dir, 'crates/hex-core/src/orphan_dead.rs', 'pub fn dead() {}\n')
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r02 = getCheck(res.json, 'R02')
    assert.equal(r02.ok, false)
    assert.ok(
      r02.violations.some(
        (v) => v.file === 'crates/hex-core/src/orphan_dead.rs' && v.line === 1,
      ),
      `Unexpected R02 violations: ${JSON.stringify(r02.violations)}`,
    )
  })
})

test('05. R03a catches hexagon-org in production UI at exact file:line', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'ui/src/components/views/WorktreeGitHubPanel.tsx',
      `export function panel(repo: string) {
  const ok = true
  const slug = \`hexagon-org/\${repo}\`
  return ok ? slug : ''
}
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r03 = getCheck(res.json, 'R03')
    assert.equal(r03.ok, false)
    assert.ok(
      r03.violations.some(
        (v) => v.file === 'ui/src/components/views/WorktreeGitHubPanel.tsx' && v.line === 3,
      ),
      `Unexpected R03 violations: ${JSON.stringify(r03.violations)}`,
    )
  })
})

test('06. R03b catches /Users/alice/secret and C:\\Users\\alice\\secret in prod Rust and UI', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-core/src/lib.rs',
      `pub fn leak_mac() -> &'static str {
    "/Users/alice/secret"
}
pub fn leak_win() -> &'static str {
    "C:\\\\Users\\\\alice\\\\secret"
}

#[cfg(test)]
mod helper_tests;
`,
    )
    writeText(
      dir,
      'ui/src/components/Leak.tsx',
      `export const a = '/Users/alice/secret'
export const b = 'C:\\\\Users\\\\alice\\\\secret'
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r03 = getCheck(res.json, 'R03')
    assert.equal(r03.ok, false)
    assert.ok(r03.violations.some((v) => v.file === 'crates/hex-core/src/lib.rs' && v.line === 2))
    assert.ok(r03.violations.some((v) => v.file === 'crates/hex-core/src/lib.rs' && v.line === 5))
    assert.ok(r03.violations.some((v) => v.file === 'ui/src/components/Leak.tsx' && v.line === 1))
    assert.ok(r03.violations.some((v) => v.file === 'ui/src/components/Leak.tsx' && v.line === 2))
  })
})

test('07. R03c catches hardcoded CN voice vendor in general business UI', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'ui/src/components/Header.tsx',
      `export function Header() {
  return '${CN_VOICE_VENDOR} Voice'
}
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r03 = getCheck(res.json, 'R03')
    assert.equal(r03.ok, false)
    assert.ok(
      r03.violations.some((v) => v.file === 'ui/src/components/Header.tsx' && v.line === 2),
      `Unexpected R03 violations: ${JSON.stringify(r03.violations)}`,
    )
  })
})

test('08. R04a/b/c catches unconditional --tools "", --sandbox read-only, and DENY_TOOLS', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-agent/src/live/native.rs',
      `const DENY_TOOLS: &[u8] = b"deny";

pub enum SessionPermissionMode {
    ReadOnlyPlan,
    WorkspaceAuto,
}

pub fn bad_locks(mode: SessionPermissionMode) {
    let _a = ["--tools", ""];
    let _b = ["--sandbox", "read-only"];
    let _c = DENY_TOOLS;
    if mode != SessionPermissionMode::ReadOnlyPlan {
        let _d = ["--tools", ""];
    }
}
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r04 = getCheck(res.json, 'R04')
    assert.equal(r04.ok, false)
    assert.ok(r04.violations.some((v) => v.file === 'crates/hex-agent/src/live/native.rs' && v.line === 9))
    assert.ok(r04.violations.some((v) => v.file === 'crates/hex-agent/src/live/native.rs' && v.line === 10))
    assert.ok(r04.violations.some((v) => v.file === 'crates/hex-agent/src/live/native.rs' && v.line === 11))
    assert.ok(r04.violations.some((v) => v.file === 'crates/hex-agent/src/live/native.rs' && v.line === 13))
  })
})

test('09. R05a/b catches wasm dependency in ui/package.json and ui/dist/fake.wasm', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'ui/package.json',
      `{
  "name": "ui-fixture",
  "dependencies": {
    "react": "^19.0.0",
    "@scope/pkg": "^1.0.0",
    "css-helper": "^1.0.0",
    "ghostty-web": "^0.1.0"
  }
}
`,
    )
    writeText(
      dir,
      'ui/src/App.tsx',
      `import React from 'react'
import { widget } from '@scope/pkg/subpath'
import 'ghostty-web'
import engineWasm from './engine.wasm'
export const x = [React, widget, engineWasm]
`,
    )
    writeText(dir, 'ui/dist/fake.wasm', 'fake-wasm-binary')
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r05 = getCheck(res.json, 'R05')
    assert.equal(r05.ok, false)
    assert.ok(r05.violations.some((v) => v.file === 'ui/package.json' && v.line === 7))
    assert.ok(r05.violations.some((v) => v.file === 'ui/src/App.tsx' && v.line === 4))
    assert.ok(r05.violations.some((v) => v.file === 'ui/dist/fake.wasm' && v.line === 1))
  })
})

test('10. R06 catches failing ui/scripts/check-tokens.mjs', () => {
  withFixture((dir) => {
    writeText(dir, 'ui/scripts/check-tokens.mjs', 'console.error("missing token"); process.exit(1)\n')
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r06 = getCheck(res.json, 'R06')
    assert.equal(r06.ok, false)
    assert.equal(r06.violations[0].file, 'ui/scripts/check-tokens.mjs')
  })
})

test('11. R07 catches failing ui/scripts/check-i18n.mjs', () => {
  withFixture((dir) => {
    writeText(dir, 'ui/scripts/check-i18n.mjs', 'console.error("missing ja key"); process.exit(1)\n')
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r07 = getCheck(res.json, 'R07')
    assert.equal(r07.ok, false)
    assert.equal(r07.violations[0].file, 'ui/scripts/check-i18n.mjs')
  })
})

test('12. R08a/b/c catches reqwest in hex-daemon/Cargo.toml, failing DAG script, and illegal static DAG edge', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-daemon/Cargo.toml',
      `[package]
name = "hex-daemon"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }
hex-protocol = { path = "../hex-protocol" }
hex-agent = { path = "../hex-agent" }
hex-telemetry = { path = "../hex-telemetry" }
hex-cua = { path = "../hex-cua" }
hex-browser = { path = "../hex-browser" }
reqwest = "0.13"

[lints]
workspace = true
`,
    )
    writeText(
      dir,
      'crates/hex-core/Cargo.toml',
      `[package]
name = "hex-core"
version = "0.1.0"

[dependencies]
hex-protocol = { path = "../hex-protocol" }

[lints]
workspace = true
`,
    )
    writeText(dir, 'scripts/check-workspace-dag.py', 'import sys; sys.exit("dag broken")\n')
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r08 = getCheck(res.json, 'R08')
    assert.equal(r08.ok, false)
    assert.ok(r08.violations.some((v) => v.file === 'crates/hex-daemon/Cargo.toml' && v.line === 12))
    assert.ok(r08.violations.some((v) => v.file === 'crates/hex-core/Cargo.toml' && v.line === 6))
    assert.ok(r08.violations.some((v) => v.file === 'scripts/check-workspace-dag.py' && v.line === 1))
  })
})

test('13. R09a/b/c enforces default caps, --strict-post-c caps, and ADE P0 Rust 450L cap', () => {
  withFixture((dir) => {
    // 13a: store.ts = 4500L passes default, fails --strict-post-c (> 4400L)
    writeText(dir, 'ui/src/store.ts', 'export const x = 1\n'.repeat(4500))
    writeText(dir, 'ui/src/transport/demoTransport.ts', 'export const y = 1\n'.repeat(4201))

    const defRes = runAudit(dir)
    assert.equal(defRes.status, 0, `4500L store + 4201L demo must pass default caps`)
    assert.equal(getCheck(defRes.json, 'R09').ok, true)

    const strictRes = runAudit(dir, ['--strict-post-c'])
    assert.equal(strictRes.status, 1)
    const r09Strict = getCheck(strictRes.json, 'R09')
    assert.equal(r09Strict.ok, false)
    assert.ok(r09Strict.violations.some((v) => v.file === 'ui/src/store.ts' && v.line === 4500))
    assert.ok(
      r09Strict.violations.some((v) => v.file === 'ui/src/transport/demoTransport.ts' && v.line === 4201),
    )

    // 13b: store.ts = 4951L and ade_p0.rs = 451L fail default caps
    writeText(dir, 'ui/src/store.ts', 'export const x = 1\n'.repeat(4951))
    writeText(dir, 'crates/hex-protocol/src/ade_p0.rs', 'pub const X: usize = 1;\n'.repeat(451))

    const overRes = runAudit(dir)
    assert.equal(overRes.status, 1)
    const r09Over = getCheck(overRes.json, 'R09')
    assert.equal(r09Over.ok, false)
    assert.ok(r09Over.violations.some((v) => v.file === 'ui/src/store.ts' && v.line === 4951))
    assert.ok(
      r09Over.violations.some((v) => v.file === 'crates/hex-protocol/src/ade_p0.rs' && v.line === 451),
    )
  })
})

test('14. R10 catches unsafe, #[allow(, .unwrap(), .expect(, panic!(, todo!(, hidden marker in prod while allowing #[cfg(test)]', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-protocol/src/ade_p0.rs',
      `#[allow(dead_code)]
pub fn bad_prod() {
    unsafe {}
    let _a = Some(1).unwrap();
    let _b = Some(2).expect("boom");
    let _c = "${HIDDEN_AGENT_MARKER}/leak";
    if false {
        panic!("x");
        todo!();
    }
}

#[cfg(test)]
mod tests {
    #[allow(dead_code)]
    fn ok_in_test() {
        unsafe {}
        let _ = Some(1).unwrap();
        let _ = Some(2).expect("ok");
        let _ = "${HIDDEN_AGENT_MARKER}/test";
        if false {
            panic!("test");
            todo!();
        }
    }
}
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r10 = getCheck(res.json, 'R10')
    assert.equal(r10.ok, false)

    const prodLines = new Set(r10.violations.map((v) => v.line))
    for (const expectedLine of [1, 3, 4, 5, 6, 8, 9]) {
      assert.ok(
        prodLines.has(expectedLine),
        `Expected R10 hit on line ${expectedLine}, got lines: ${[...prodLines].join(', ')}`,
      )
    }
    // Verify zero violations from #[cfg(test)] (lines >= 13)
    assert.equal(
      r10.violations.filter((v) => v.line >= 13).length,
      0,
      `Unexpected R10 hits inside #[cfg(test)]: ${JSON.stringify(r10.violations)}`,
    )
  })
})

test('15. R10 supports --hygiene-files CSV and CLI exits 2 on invalid args / missing root', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-core/src/lib.rs',
      `pub fn custom_target() {
    let _ = Some(1).unwrap();
}

#[cfg(test)]
mod helper_tests;
`,
    )
    const res = runAudit(dir, ['--hygiene-files', 'crates/hex-core/src/lib.rs'])
    assert.equal(res.status, 1)
    const r10 = getCheck(res.json, 'R10')
    assert.equal(r10.ok, false)
    assert.ok(r10.violations.some((v) => v.file === 'crates/hex-core/src/lib.rs' && v.line === 2))
  })

  const badFlag = spawnSync(process.execPath, [AUDIT_SCRIPT, '--bogus-flag'], {
    encoding: 'utf8',
    env: { ...process.env, TMPDIR: '/tmp' },
  })
  assert.equal(badFlag.status, 2)

  const missingRoot = spawnSync(
    process.execPath,
    [AUDIT_SCRIPT, '--root', '/tmp/d52-nonexistent-root-xyz'],
    {
      encoding: 'utf8',
      env: { ...process.env, TMPDIR: '/tmp' },
    },
  )
  assert.equal(missingRoot.status, 2)
})

test('16. P1-1 R09 enforces <= 450L on named ADE P0 modules incl. shell_env_policy.rs and A3 egress.rs', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-core/src/lib.rs',
      `pub mod shell_env_policy;
pub fn ok() -> bool { true }

#[cfg(test)]
mod helper_tests;
`,
    )
    writeText(
      dir,
      'crates/hex-core/src/shell_env_policy.rs',
      'pub const ENV_CAP: usize = 1;\n'.repeat(451),
    )
    writeText(
      dir,
      'crates/hex-browser/src/lib.rs',
      `pub mod egress;
pub fn ok() {}
`,
    )
    writeText(
      dir,
      'crates/hex-browser/src/egress.rs',
      'pub const EGRESS_CAP: usize = 1;\n'.repeat(451),
    )

    const res = runAudit(dir)
    assert.equal(res.status, 1)
    assert.equal(getCheck(res.json, 'R02').ok, true, 'Declared modules must not fail R02')
    const r09 = getCheck(res.json, 'R09')
    assert.equal(r09.ok, false)
    assert.ok(
      r09.violations.some((v) => v.file === 'crates/hex-core/src/shell_env_policy.rs' && v.line === 451),
      `Expected R09 hit on shell_env_policy.rs:451, got: ${JSON.stringify(r09.violations)}`,
    )
    assert.ok(
      r09.violations.some((v) => v.file === 'crates/hex-browser/src/egress.rs' && v.line === 451),
      `Expected R09 hit on egress.rs:451, got: ${JSON.stringify(r09.violations)}`,
    )
    assert.equal(
      r09.violations.filter((v) => v.file === 'crates/hex-core/src/shell_env_policy.rs').length,
      1,
      'Deduplicated R09 check must report each module at most once',
    )
  })
})

test('17. P1-2 R08 catches dotted reqwest.workspace, subtable/dotted package aliases, dev-deps reqwest, and dotted DAG edge', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-daemon/Cargo.toml',
      `[package]
name = "hex-daemon"
version = "0.1.0"

[dependencies]
hex-core = { path = "../hex-core" }
hex-protocol = { path = "../hex-protocol" }
hex-agent = { path = "../hex-agent" }
hex-telemetry = { path = "../hex-telemetry" }
hex-cua = { path = "../hex-cua" }
hex-browser = { path = "../hex-browser" }
reqwest.workspace = true
http_alias2.version = "0.13"
http_alias2.package = "reqwest"

[dependencies.http_alias]
version = "0.13"
package = "reqwest"

[dev-dependencies]
reqwest = "0.13"

[lints]
workspace = true
`,
    )
    writeText(
      dir,
      'crates/hex-core/Cargo.toml',
      `[package]
name = "hex-core"
version = "0.1.0"

[dependencies]
hex-daemon.path = "../hex-daemon"

[lints]
workspace = true
`,
    )

    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r08 = getCheck(res.json, 'R08')
    assert.equal(r08.ok, false)
    assert.ok(
      r08.violations.some((v) => v.file === 'crates/hex-daemon/Cargo.toml' && v.line === 12),
      `Expected reqwest.workspace = true at line 12, got: ${JSON.stringify(r08.violations)}`,
    )
    assert.ok(
      r08.violations.some((v) => v.file === 'crates/hex-daemon/Cargo.toml' && v.line === 14),
      `Expected http_alias2.package = "reqwest" at line 14, got: ${JSON.stringify(r08.violations)}`,
    )
    assert.ok(
      r08.violations.some((v) => v.file === 'crates/hex-daemon/Cargo.toml' && v.line === 18),
      `Expected [dependencies.http_alias] package = "reqwest" at line 18, got: ${JSON.stringify(r08.violations)}`,
    )
    assert.ok(
      r08.violations.some((v) => v.file === 'crates/hex-daemon/Cargo.toml' && v.line === 21),
      `Expected [dev-dependencies] reqwest at line 21, got: ${JSON.stringify(r08.violations)}`,
    )
    assert.ok(
      r08.violations.some((v) => v.file === 'crates/hex-core/Cargo.toml' && v.line === 6),
      `Expected dotted hex-daemon.path DAG violation at line 6, got: ${JSON.stringify(r08.violations)}`,
    )
  })
})

test('18. P1-2 R08 --forbid-cargo-lock-diff passes on clean committed Cargo.lock and fails on modified/staged Cargo.lock', () => {
  withFixture((dir) => {
    writeText(dir, 'Cargo.lock', '# lock v1\n')
    const gitEnv = {
      ...process.env,
      TMPDIR: '/tmp',
      GIT_AUTHOR_NAME: 'D52 Test',
      GIT_AUTHOR_EMAIL: 'd52@example.invalid',
      GIT_COMMITTER_NAME: 'D52 Test',
      GIT_COMMITTER_EMAIL: 'd52@example.invalid',
    }
    const gitRun = (args) => {
      const r = spawnSync('git', args, { cwd: dir, encoding: 'utf8', env: gitEnv })
      assert.equal(r.status, 0, `git ${args.join(' ')} failed: ${r.stderr}`)
    }
    gitRun(['init', '-q'])
    gitRun(['add', 'Cargo.lock'])
    gitRun(['commit', '-q', '-m', 'init lock'])

    const cleanRes = runAudit(dir, ['--forbid-cargo-lock-diff'])
    assert.equal(cleanRes.status, 0, `Clean Cargo.lock must pass: ${cleanRes.stdout}`)
    assert.equal(cleanRes.json.forbidCargoLockDiff, true)
    assert.equal(getCheck(cleanRes.json, 'R08').ok, true)

    // Unstaged modification
    writeText(dir, 'Cargo.lock', '# lock v2\n')
    const dirtyRes = runAudit(dir, ['--forbid-cargo-lock-diff'])
    assert.equal(dirtyRes.status, 1)
    const r08Dirty = getCheck(dirtyRes.json, 'R08')
    assert.equal(r08Dirty.ok, false)
    assert.ok(r08Dirty.violations.some((v) => v.file === 'Cargo.lock' && v.line === 1))

    // Staged modification
    gitRun(['add', 'Cargo.lock'])
    const stagedRes = runAudit(dir, ['--forbid-cargo-lock-diff'])
    assert.equal(stagedRes.status, 1)
    const r08Staged = getCheck(stagedRes.json, 'R08')
    assert.equal(r08Staged.ok, false)
    assert.ok(r08Staged.violations.some((v) => v.file === 'Cargo.lock' && v.line === 1))
  })
})

test('19. P1-3 R04 catches ReadOnlyPlan OR-pattern (|) and logical-OR (||) bypasses while preserving clean && guards', () => {
  withFixture((dir) => {
    writeText(
      dir,
      'crates/hex-agent/src/live/native.rs',
      `const DENY_TOOLS: &[u8] = b"deny";

pub enum SessionPermissionMode {
    ReadOnlyPlan,
    AskBeforeEdit,
    WorkspaceAuto,
    FullAutonomy,
}

pub fn test_or_bypasses(mode: SessionPermissionMode, extra_flag: bool) -> Vec<&'static str> {
    let mut out = Vec::new();
    match mode {
        SessionPermissionMode::ReadOnlyPlan | SessionPermissionMode::WorkspaceAuto => {
            out.extend(["--sandbox", "read-only"]);
        }
        _ => {}
    }
    if mode == SessionPermissionMode::ReadOnlyPlan || mode == SessionPermissionMode::AskBeforeEdit {
        out.extend(["--tools", ""]);
    }
    if matches!(mode, SessionPermissionMode::ReadOnlyPlan | _) {
        out.extend(["--tools", ""]);
    }
    if mode == SessionPermissionMode::ReadOnlyPlan || extra_flag {
        let _ = DENY_TOOLS;
    }
    if matches!(mode, SessionPermissionMode::ReadOnlyPlan) && extra_flag {
        out.extend(["--tools", ""]);
    }
    out
}
`,
    )
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r04 = getCheck(res.json, 'R04')
    assert.equal(r04.ok, false)
    const hitLines = new Set(r04.violations.map((v) => v.line))
    for (const expectedLine of [14, 19, 22, 25]) {
      assert.ok(
        hitLines.has(expectedLine),
        `Expected R04 OR-bypass hit at line ${expectedLine}, got: ${JSON.stringify(r04.violations)}`,
      )
    }
    assert.equal(
      hitLines.has(28),
      false,
      `Clean matches!(..., ReadOnlyPlan) && extra_flag at line 28 must NOT trigger R04`,
    )
  })
})

test('20. R11 rejects forbidden telemetry sources and an unguarded agy adapter', () => {
  withFixture((dir) => {
    const core = 'crates/hex-telemetry/src/lib.rs'
    const store = 'crates/hex-daemon/src/telemetry_store/mod.rs'
    const agy = 'crates/hex-daemon/src/telemetry_store/agy_quota.rs'
    writeText(dir, core, `pub fn collect() {
    let _ = Command::new("probe");
    let _ = TcpStream::connect("example.invalid");
    let _ = "auth.json";
}
`)
    writeText(dir, 'crates/hex-daemon/src/lib.rs', 'pub mod transport;\npub mod telemetry_store;\n')
    writeText(dir, store, `pub mod agy_quota;
pub fn collect() {
    let _ = "Keychain";
    let _ = "cloudcode-pa.googleapis.com";
    let _ = "GetUserStatus";
    let _ = reqwest::Client::new();
    let _ = Command::new("probe");
    std::thread::spawn(|| {});
}
`)
    writeText(dir, agy, `const TIMEOUT: Duration = Duration::from_secs(4);
pub fn collect(v: Value) {
    if v["num_turns"].as_u64() != Some(0) || (!v["conversation_id"].is_null() && v["conversation_id"] != " ") {
        return;
    }
    let _ = Command::new("agy").args(["usage", "--json"])
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true").spawn();
}
`)
    const res = runAudit(dir)
    assert.equal(res.status, 1)
    const r11 = getCheck(res.json, 'R11')
    assert.equal(r11.ok, false)
    const hits = (file) => r11.violations.filter((v) => v.file === file)
    for (const [file, lines] of [[core, [3, 4]], [store, [3, 4, 5, 6]]]) {
      for (const line of lines) {
        assert.ok(hits(file).some((v) => v.line === line), `Missing R11 hit at ${file}:${line}`)
      }
      assert.ok(hits(file).some((v) => v.message.includes('start a child')))
    }
    assert.ok(hits(store).some((v) => v.message.includes('background')))
    for (const guard of ['SHA256', '1,5,22', 'env_clear', 'from_secs(20)', '64*1024', 'kill()', 'wait()', 'SUCCESS', 'num_turns', 'conversation_id', 'v["conversation_id"]!=""']) {
      assert.ok(hits(agy).some((v) => v.message.includes(guard)), `Missing R11 guard for ${guard}`)
    }
  })
})

// Execute all tests
const suiteStart = performance.now()
let passed = 0
let failed = 0

for (const t of tests) {
  const start = performance.now()
  try {
    t.fn()
    const ms = Math.round(performance.now() - start)
    console.log(`[PASS] ${t.name} (${ms}ms)`)
    passed += 1
  } catch (err) {
    const ms = Math.round(performance.now() - start)
    console.error(`[FAIL] ${t.name} (${ms}ms)`)
    console.error(err?.stack ?? String(err))
    failed += 1
  }
}

const totalMs = Math.round(performance.now() - suiteStart)
console.log(`\nD52 Audit Test Suite: ${passed}/${tests.length} passed, ${failed} failed in ${totalMs}ms`)
process.exit(failed === 0 ? 0 : 1)
