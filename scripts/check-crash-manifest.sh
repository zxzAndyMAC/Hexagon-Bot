#!/usr/bin/env bash
# crash 矩阵 manifest 双向对齐机检（spec v1.10 §9 裁决/QA remediation）：
# spec 有行必有条目、manifest 有行必在 spec、gate class 一致、测试名实存、
# crash-triple 承载模块全在跑器超集——漂移即红。义务分解机械化，根治
# 「R2 8 行」式人工枚举歧义。
set -u
cd "$(dirname "$0")/.."
SPEC="${R2_SPEC:-../rearch-r2-spec/notes/rearch-r2-spec.md}"
MANIFEST="scripts/crash_matrix_manifest.json"
RUNNER="scripts/r2-crash-matrix.sh"
fail=0
err() { echo "check-crash-manifest RED: $1"; fail=1; }

[ -f "$SPEC" ] || err "spec not found at $SPEC (set R2_SPEC)"
[ -f "$MANIFEST" ] || err "manifest missing"
[ -f "$RUNNER" ] || err "runner missing"
[ $fail -ne 0 ] && exit 1

python3 - "$SPEC" "$MANIFEST" "$RUNNER" <<'PYEOF'
import json, re, sys, os

spec_path, manifest_path, runner_path = sys.argv[1], sys.argv[2], sys.argv[3]
failures = []

spec = open(spec_path).read()
manifest = json.load(open(manifest_path))
runner = open(runner_path).read()

# spec 行提取：§9 表格 | R2C-XXX | 行。
spec_rows = sorted(set(re.findall(r"\|\s*(R2C-[A-Z0-9-]+)\s*\|", spec)))
# spec 分类提取：crash-triple 类/single-pass 类枚举行。
triple_m = re.search(r"crash-triple 类（[^】]*?）[^—]*——([A-Z0-9\-、R2C]+)", spec)
single_m = re.search(r"single-pass 类（[^】]*?）[^—]*——([A-Z0-9\-、R2C]+)", spec)
def ids(m):
    return sorted(set(re.findall(r"R2C-[A-Z0-9-]+", m.group(1)))) if m else []
spec_triple = ids(triple_m)
spec_single = ids(single_m)

mrows = {r["id"]: r for r in manifest["rows"]}
m_ids = sorted(mrows)

# 双向对齐。
for r in spec_rows:
    if r not in mrows:
        failures.append(f"spec row {r} missing in manifest")
for r in m_ids:
    if r not in spec_rows:
        failures.append(f"manifest row {r} not in spec")

# gate class 一致。
for r in mrows.values():
    want = r["gate_class"]
    in_t = r["id"] in spec_triple
    in_s = r["id"] in spec_single
    if want == "crash-triple" and not in_t:
        failures.append(f"{r['id']} manifest=crash-triple but spec class mismatch")
    if want == "single-pass" and not in_s:
        failures.append(f"{r['id']} manifest=single-pass but spec class mismatch")

# spec 分类清单完备性 sanity：每行恰好归一类。
for r in spec_rows:
    if r in spec_triple and r in spec_single:
        failures.append(f"spec internal: {r} in both classes")

# 测试名实存：module::path::name 末段作为 fn 名 grep 源码。
def module_file(test):
    parts = test.split("::")
    if parts[0] == "kernel":
        mod = parts[1]
        return f"crates/hexagon-core/src/kernel/{mod}.rs"
    if parts[0] == "api" and parts[1] == "kernel_seam_tests":
        return "crates/hexagon-core/src/api/kernel_seam_tests.rs"
    if parts[0] == "api" and parts[1] == "tests":
        return "crates/hexagon-core/src/api/tests.rs"
    return None

for r in manifest["rows"]:
    for t in r["tests"]:
        f = module_file(t)
        if not f or not os.path.exists(f):
            failures.append(f"{t}: module file unresolved")
            continue
        fname = t.split("::")[-1]
        if not re.search(rf"fn {re.escape(fname)}\b", open(f).read()):
            failures.append(f"{t}: test fn not found in {f}")

# crash-triple 承载模块全覆盖于跑器超集。
runner_mods = set(re.findall(r"kernel::(p4_tests|r2p4_tests|r2p1_tests|r2p5_tests|r2p2_tests)|(api::kernel_seam_tests)", runner))
runner_mods = {m for tup in runner_mods for m in tup if m}
need = set()
for r in manifest["rows"]:
    if r["gate_class"] != "crash-triple":
        continue
    for t in r["tests"]:
        parts = t.split("::")
        need.add(parts[1] if parts[0] == "kernel" else "api::kernel_seam_tests")
for m in sorted(need):
    if m not in runner_mods and f"api::{m}" not in runner_mods:
        # seam 以 api::kernel_seam_tests 形式出现在跑器
        if not (m == "kernel_seam_tests" and "api::kernel_seam_tests" in runner):
            failures.append(f"crash-triple module {m} not covered by runner")

if failures:
    for f in failures:
        print("check-crash-manifest RED:", f)
    sys.exit(1)
print(f"check-crash-manifest ok — {len(m_ids)} rows bidirectional-aligned ({len(spec_triple)} triple/{len(spec_single)} single), all tests exist, runner covers triple modules")
PYEOF
