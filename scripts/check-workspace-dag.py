# Python 3.11+  workspace root
import json, subprocess, tomllib
from pathlib import Path

edges = {
    "hex-core": set(), "hex-protocol": set(),
    **{n: {"hex-core"} for n in ("hex-agent", "hex-telemetry", "hex-cua", "hex-browser")},
    "hex-daemon": {"hex-core","hex-protocol","hex-agent","hex-telemetry","hex-cua","hex-browser"},
    "hex-desktop": {"hex-protocol"},
}
def fail(reason):
    raise SystemExit(reason)

m = json.loads(subprocess.check_output(["cargo","metadata","--locked","--format-version","1","--no-deps"]))
pkgs = {p["name"]: p for p in m["packages"] if p["id"] in m["workspace_members"]}
if not pkgs or len(pkgs) != len(m["workspace_members"]):
    fail("empty or ambiguous workspace")
paths = {Path(p["manifest_path"]).resolve().parent: n for n,p in pkgs.items()}
for n,p in pkgs.items():
    if n not in edges:
        fail("unclassified " + n)
    t = tomllib.loads(Path(p["manifest_path"]).read_text(encoding="utf-8"))
    if t.get("lints",{}).get("workspace") is not True:
        fail("missing lints " + n)
    if n == "hex-core" and any("custom-build" in a["kind"] for a in p["targets"]):
        fail("core build script")
    for d in p["dependencies"]:
        dep, kind = d["name"], d["kind"] or "normal"
        if d.get("path"):
            if paths.get(Path(d["path"]).resolve()) != dep or dep not in edges[n] or kind != "normal":
                fail(f"{n} -> {dep} {kind} {d['target']}")
        elif dep in edges:
            fail("non-local workspace name " + dep)
        elif n == "hex-core" and (kind,dep) not in {("dev","proptest")}:
            fail("core external " + dep)
        elif dep in {"rusqlite","sqlx","libsqlite3-sys"} and n != "hex-daemon":
            fail("storage " + n)
print("workspace policy OK")
# Append after the declaration checks. This table is transitively closed.
if set(pkgs) != set(edges):
    fail("missing packages " + str(sorted(set(edges)-set(pkgs))))
graph = json.loads(subprocess.check_output(["cargo","metadata","--locked","--format-version","1","--all-features"]))
names = {p["id"]:p["name"] for p in graph["packages"]}
ids = {p["id"] for p in pkgs.values()}
if ids != set(graph["workspace_members"]):
    fail("workspace identities changed")
children = {node["id"]:[d["pkg"] for d in node["deps"]] for node in graph["resolve"]["nodes"]}
def verify(start):
    seen, stack = set(), [(start,[names[start]])]
    while stack:
        key, path = stack.pop()
        if key in seen:
            continue
        seen.add(key)
        for target in children[key]:
            label = names[target]
            if label in edges and (target not in ids or label not in edges[names[start]]):
                fail(" -> ".join(path+[label]))
            stack.append((target,path+[label]))
for start in sorted(ids):
    verify(start)
print("resolved graph OK")
