#!/usr/bin/env python3
"""The prompt hook as Claude Code runs it: a new process for each prompt.

Each set in bench/prompts/ holds `prompt => symbol` lines that must fire and
show the symbol, and `prompt =>` lines that must stay silent. Reported:
  * hit: share of code prompts whose symbol is in the injected text
  * fired: share of code prompts with any injected text
  * false fires: silent prompts that got text
  * tokens (chars / 4) for each prompt that fired, and wall time

`--repo` is indexed in place (`.adaptive-codegraph/` ignores itself).
`--latency-repo` only measures time, with prompts made from its own symbols.

Usage:
  python bench/compare/prompt.py --set bench/prompts/self.txt --repo .
      [--search-set bench/search/ast-grep.txt] [--latency-repo <path>]
      [--cg adaptive-codegraph] [--json out] [--verbose]
"""
import argparse
import json
import random
import re
import statistics
import subprocess
import time
from pathlib import Path


def ask(cg, repo, prompt):
    data = json.dumps({"prompt": prompt, "cwd": str(repo)}).encode()
    t = time.perf_counter()
    r = subprocess.run([cg, "prompt-hook"], input=data, capture_output=True)
    ms = (time.perf_counter() - t) * 1000
    assert r.returncode == 0, r.stderr
    out = r.stdout.decode("utf-8").strip()
    return (json.loads(out)["hookSpecificOutput"]["additionalContext"] if out else ""), ms


def load(path):
    rows = []
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            q, _, want = line.partition("=>")
            rows.append((q.strip(), want.split("@")[0].strip()))
    return rows


def p95(xs):
    return sorted(xs)[max(0, int(len(xs) * 0.95 + 0.999) - 1)]


def score(cg, repo, rows, verbose):
    code = fired = hit = silent = false = 0
    toks, ms = [], []
    for q, want in rows:
        text, t = ask(cg, repo, q)
        ms.append(t)
        if text:
            toks.append(len(text) / 4)
        if want:
            code += 1
            fired += bool(text)
            ok = re.search(rf"\b{re.escape(want)}\b", text) is not None
            hit += ok
            if verbose and not ok:
                print(f"  {'wrong' if text else 'quiet'}: {q!r} wanted {want}")
        else:
            silent += 1
            false += bool(text)
            if verbose and text:
                print(f"  false fire: {q!r}\n    " + "\n    ".join(text.splitlines()[:5]))
    return dict(code=code, hit=hit, fired=fired, silent=silent, false_fires=false,
                tokens_median=statistics.median(toks) if toks else 0, tokens_max=max(toks, default=0),
                ms_median=statistics.median(ms), ms_p95=p95(ms))


def latency(cg, repo, n=40):
    out = subprocess.run([cg, "--base", str(repo), "map", "--budget", "3000"], capture_output=True).stdout.decode("utf-8", "replace")
    names = sorted(set(re.findall(r"\b[a-z]+[A-Z]\w+|\b\w+_\w+", out)))
    random.Random(7).shuffle(names)
    prompts = [f"what does {x} do?" for x in names[: n // 2]] + ["fix the failing test", "how does the editor save a file to disk"] * (n // 4)
    ask(cg, repo, prompts[0])  # warm the file cache
    ms = [ask(cg, repo, p)[1] for p in prompts]
    return dict(prompts=len(ms), ms_median=statistics.median(ms), ms_p95=p95(ms), ms_max=max(ms))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--set")
    ap.add_argument("--search-set", action="append", default=[])
    ap.add_argument("--repo")
    ap.add_argument("--latency-repo")
    ap.add_argument("--cg", default="adaptive-codegraph")
    ap.add_argument("--json")
    ap.add_argument("--verbose", action="store_true")
    a = ap.parse_args()
    res = {}
    if a.set:
        subprocess.run([a.cg, "--base", a.repo, "index", "--incremental", "--quiet"], check=True)
        rows = load(a.set) + [r for s in a.search_set for r in load(s)]
        res["gate"] = score(a.cg, Path(a.repo).resolve(), rows, a.verbose)
    if a.latency_repo:
        res["latency"] = latency(a.cg, Path(a.latency_repo).resolve())
    print(json.dumps(res, indent=1))
    if a.json:
        Path(a.json).write_text(json.dumps(res, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
