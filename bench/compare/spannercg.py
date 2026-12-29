#!/usr/bin/env python3
"""The same call graphs from adaptive-codegraph and SpannerCG.

Both index the labeled fixtures (bench/fixtures) and the edge cases
(bench/edge); the edges are scored against the hand-written truth. SpannerCG
is read from its local SQLite database, without a SCIP index. "scg" counts
its `calls` and `instantiates` edges, "scg+refs" also `references`.

Usage:
  git clone https://github.com/cloudspannerecosystem/spannercg && cd spannercg
  npm ci && npm run build
  python bench/compare/spannercg.py --spannercg <clone>/dist/bin/codegraph.js
      [--cg adaptive-codegraph] [--json out]
"""
import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import compare as C
import edge as E

ap = argparse.ArgumentParser()
ap.add_argument("--spannercg", required=True)
ap.add_argument("--cg", default="adaptive-codegraph")
ap.add_argument("--json")
args = ap.parse_args()
C.CG = E.CG = args.cg
JS = str(Path(args.spannercg).resolve())
tmp = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
W = Path(tmp.name)
# A home of its own: SpannerCG must not read or change the user's settings.
home = str(W / "home")
Path(home).mkdir()
env = dict(os.environ, HOME=home, USERPROFILE=home, SPANNERCG_NO_DAEMON="1", SPANNERCG_NO_UPDATE_CHECK="1")
STRICT = ("calls", "instantiates")
WIDE = STRICT + ("references",)


def index(src, tag):
    a, b = W/f"{tag}-acg", W/f"{tag}-scg"
    for d in (a, b):
        shutil.copytree(src, d)
        if not (d/"expected.txt").exists(): (d/"expected.txt").write_text("")
        (d/"cases.txt").unlink(missing_ok=True)
    r1 = subprocess.run([C.CG, "index", "--quiet"], cwd=a, capture_output=True, text=True)
    r2 = subprocess.run(["node", JS, "index", "--quiet", "."], cwd=b, capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL)
    assert r1.returncode == 0, r1.stderr
    assert r2.returncode == 0, r2.stderr
    return a, b

def scg_edges(b, kinds):
    db = sqlite3.connect(b/".spannercg/spannercg.db")
    q = f"""select t.file_path,t.start_line,t.name,t.qualified_name,s.file_path,coalesce(e.line,s.start_line),e.kind
      from edges e join nodes s on s.id=e.source join nodes t on t.id=e.target where e.kind in ({','.join('?'*len(kinds))})"""
    rows = db.execute(q, kinds).fetchall(); db.close(); return rows

def fixture(d):
    a, b = index(d, "fx-"+d.name)
    defs, edges = C.load_fixture(a)
    callees = {y for _, y in edges}
    cg = C.Codegraph(defs); pa = set()
    for c in sorted(callees):
        hits, *_ = cg.callers(c, a)
        pa |= {(C.enclosing(defs, f, l), c) for f, l in hits}
    out = {"acg": pa}
    for lab, kinds in (("scg", STRICT), ("scg+refs", WIDE)):
        ps = set()
        for tf, tl, tn, tq, sf, sl, k in scg_edges(b, kinds):
            tid = C.enclosing(defs, tf, tl)
            if tid in callees and C.short(tid) == tn:
                ps.add((C.enclosing(defs, sf, sl), tid))
        out[lab] = ps
    return d.name, edges, out

def edgeproj(d):
    a, b = index(d, "edge-"+d.name)
    defs, _ = C.load_fixture(a)
    cg = C.Codegraph(defs); res = []
    rows = {"scg": scg_edges(b, STRICT), "scg+refs": scg_edges(b, WIDE)}
    for c in E.load_cases(d):
        hits, *_ = cg.callers(c["symbol"], a)
        r = {"acg": sorted({C.enclosing(defs, f, l) for f, l in hits})}
        parts = c["symbol"].split("::"); f = parts[0]; ty = parts[1] if len(parts) == 3 else None
        for lab in rows:
            r[lab] = sorted({C.enclosing(defs, sf, sl) for tf, tl, tn, tq, sf, sl, k in rows[lab]
                 if tf == f and tn == parts[-1] and (ty is None or ty in tq)})
        res.append((d.name, c["case"], c["expected"], r))
    return res

with ThreadPoolExecutor(5) as ex:
    fx = [ex.submit(fixture, d) for d in sorted(C.FIXTURES.iterdir()) if (d/"expected.txt").exists()]
    ed = [ex.submit(edgeproj, d) for d in sorted(E.EDGE.iterdir()) if (d/"cases.txt").exists()]
    fx = [x.result() for x in fx]; ed = [y for x in ed for y in x.result()]
tot = {}
for name, edges, out in fx:
    print(f"\n{name}: {len(edges)} edges")
    for t, p in out.items():
        tp = len(p & edges)
        g = "held-out" if "holdout" in name else "design"
        for k in (g, "all"):
            v = tot.setdefault((k, t), [0, 0, 0]); v[0] += tp; v[1] += len(p); v[2] += len(edges)
        print(f"  {t:9} P {tp/max(1,len(p)):.2f} R {tp/len(edges):.2f}  wrong={sorted(p-edges)} missed={sorted(edges-p)}")
print("\nTOTAL")
for (g, t), (tp, p, n) in sorted(tot.items()): print(f"  {g:9}{t:9} P {tp/p:.2f} R {tp/n:.2f} (tp {tp} pred {p} truth {n})")
print("\nEDGE CASES")
sc = {}
for l, case, exp, r in ed:
    print(f"{l:11}{case[:60]:62}", {t: ("exact" if v == exp else v) for t, v in r.items()}, "" if all(v == exp for v in r.values()) else f"want {exp}")
    for t, v in r.items(): sc[t] = sc.get(t, 0) + (v == exp)
print(sc, "of", len(ed))
if args.json:
    out = {"totals": {f"{g} {t}": dict(tp=v[0], predicted=v[1], truth=v[2]) for (g, t), v in sorted(tot.items())}, "edge_exact": sc, "edge_cases": len(ed)}
    Path(args.json).write_text(json.dumps(out, indent=1) + "\n", encoding="utf-8")
