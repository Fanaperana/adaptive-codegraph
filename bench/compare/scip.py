#!/usr/bin/env python3
"""Score the call graph on a real repository against a SCIP index.

A SCIP index comes from the compiler (scip-typescript, scip-python,
rust-analyzer), so its references are the ground truth. The indexers must run
with the project's dependencies installed; bench/compare/README.md has the
commands.

Truth: each reference to a function or method defined in the repository that
is followed by `(` in the source. Compared as edges: innermost function that
holds the call -> called definition. `new X()` is not in the truth: the graph
stores it as `instantiates`, an edge to the class. References whose text is
not the symbol's name are left out of both numbers: some are aliases, and
scip-python gives every star-imported name the symbol of the first one.
  * recall: share of true edges that the graph has
  * precision: share of graph call edges, between definitions that both sides
    know, that the compiler confirms. Calls that the compiler knows nothing
    about (a Python parameter without a type) are not judged.

Usage:
  python bench/compare/scip.py --repo <path> --scip <index.scip>
      [--bench target/release/acg-bench] [--misses 20] [--json out]
"""
import argparse
import collections
import json
import re
import subprocess
from pathlib import Path

CALLABLE = {"function", "method", "constructor", "macro"}
FUNCTION_SYMBOL = re.compile(r"([\w$]+)`?\((\+\d+)?\)\.$")
CONFIDENCE = {1: "guess", 2: "inferred", 3: "certain"}
NAME = re.compile(r"[\w$]+")


def fields(buf):
    """(field number, value) pairs of one protobuf message."""
    i, n = 0, len(buf)

    def varint(i):
        v = shift = 0
        while True:
            b = buf[i]
            i += 1
            v |= (b & 0x7F) << shift
            if b < 0x80:
                return v, i
            shift += 7

    while i < n:
        key, i = varint(i)
        kind = key & 7
        if kind == 0:
            v, i = varint(i)
        elif kind == 2:
            size, i = varint(i)
            v = buf[i : i + size]
            i += size
        elif kind == 5:
            v, i = buf[i : i + 4], i + 4
        elif kind == 1:
            v, i = buf[i : i + 8], i + 8
        else:
            raise ValueError(f"wire type {kind}")
        yield key >> 3, v


def packed(buf):
    out, v, shift = [], 0, 0
    for b in buf:
        v |= (b & 0x7F) << shift
        shift += 7
        if b < 0x80:
            out.append(v)
            v = shift = 0
    return out


def read_scip(path):
    """{file: [(line, column, end line, end column, symbol, roles)]}"""
    docs = {}
    for f, doc in fields(Path(path).read_bytes()):
        if f != 2:
            continue
        name, occ = "", []
        for g, v in fields(doc):
            if g == 1:
                name = v.decode().replace("\\", "/")
            elif g == 2:
                rng, sym, roles = [], "", 0
                for h, w in fields(v):
                    if h == 1:
                        rng = packed(w) if isinstance(w, bytes) else rng + [w]
                    elif h == 2:
                        sym = w.decode()
                    elif h == 3:
                        roles = w
                if len(rng) == 3:
                    rng = [rng[0], rng[1], rng[0], rng[2]]
                if sym.startswith("local "):
                    sym = f"{name}:{sym}"
                occ.append((*rng, sym, roles))
        docs[name] = occ
    return docs


def is_call(lines, line, col):
    """Whether the name at this position is called. Skips type arguments."""
    text = lines[line][col:] + "".join(lines[line + 1 : line + 6])
    m = NAME.match(text)
    if not m:
        return False
    rest = text[m.end() :].lstrip()
    rest = re.sub(r"^(\?\.|!(?=\())", "", rest)
    rest = re.sub(r"^::(?=<)", "", rest)
    if rest.startswith("<"):
        depth = 0
        for i, c in enumerate(rest):
            depth += (c == "<") - (c == ">" and rest[i - 1] not in "=-")
            if depth == 0:
                rest = rest[i + 1 :]
                break
    return rest.startswith("(")


def is_declaration(before, starts_definition):
    """`def x(` of a setter or overload, and a method in an object literal
    that implements an interface, also count as references in SCIP."""
    return starts_definition or re.search(r"\b(def|function|fn|get|set)\s+$", before) is not None


def shape(before):
    if re.search(r"\b(self|this)\s*\.\s*$", before):
        return "self.name()"
    if re.search(r"(super\(\)|super)\s*\.\s*$", before):
        return "super.name()"
    if re.search(r"\)\s*\??\.\s*$|^\s*\??\.\s*$", before):
        return "chain().name()"
    if re.search(r"\.\s*\w+\s*!?\??\.\s*$", before):
        return "a.b.name()"
    if re.search(r"\.\s*$", before):
        return "value.name()"
    if re.search(r"::\s*$", before):
        return "Path::name()"
    return "name()"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--scip", required=True)
    ap.add_argument("--bench", default="target/release/acg-bench")
    ap.add_argument("--misses", type=int, default=0, help="examples to print for each class")
    ap.add_argument("--json")
    a = ap.parse_args()
    repo = Path(a.repo)
    dump = json.loads(subprocess.run([str(Path(a.bench).resolve()), "--dump-calls", str(repo)], capture_output=True, check=True).stdout)
    syms = dump["symbols"]
    by_file = collections.defaultdict(list)
    for i, (file, kind, name, start, end, container) in enumerate(syms):
        by_file[file].append(i)
    calls = collections.defaultdict(dict)
    for s, t, conf in dump["calls"]:
        calls[s][t] = max(conf, calls[s].get(t, 0))
    unlinked = {(syms[u][0], line, name): amb for u, name, line, amb in dump["unlinked"]}
    docs = {f: o for f, o in read_scip(a.scip).items() if f in by_file}
    text = {f: (repo / f).read_text(encoding="utf-8", errors="replace").splitlines(True) for f in docs}

    def smallest(file, line, ok):
        hits = [i for i in by_file[file] if syms[i][3] <= line <= syms[i][4] and ok(syms[i])]
        return min(hits, key=lambda i: syms[i][4] - syms[i][3], default=None)

    # Where each function of the repository is defined.
    defs = collections.defaultdict(set)
    known = set()
    for f, occ in docs.items():
        for line, col, _, _, sym, roles in occ:
            if roles & 1 and FUNCTION_SYMBOL.search(sym):
                m = NAME.match(text[f][line][col:]) if line < len(text[f]) else None
                if not m:
                    continue
                at = smallest(f, line, lambda s: s[2] == m.group() and s[1] in CALLABLE)
                defs[sym].add(at if at is not None else f"{f}:{line + 1} {m.group()}")
                known.add(at)

    def holders_of(f, line):
        """Symbols that hold this line. A decorator belongs to the function
        or class under it."""
        out = [i for i in by_file[f] if syms[i][3] <= line <= syms[i][4] or syms[i][1] == "file"]
        if text[f][line].lstrip().startswith("@"):
            below = min((syms[i][3] for i in by_file[f] if syms[i][3] > line), default=None)
            out += [i for i in by_file[f] if syms[i][3] == below]
        return out

    truth = {}
    unsure, seen = set(), set()
    # Every reference counts for precision: a function passed as a value is
    # a correct `callback` edge.
    confirmed = set()
    for f, occ in docs.items():
        defined_at = {(o[0], o[1]) for o in occ if o[5] & 1}
        for line, col, _, _, sym, roles in occ:
            if roles & 1 or line >= len(text[f]):
                continue
            if name := NAME.match(text[f][line][col:]):
                seen.update((h, name.group()) for h in holders_of(f, line))
            if sym not in defs:
                continue
            before = text[f][line][:col]
            if is_declaration(before, (line, col) in defined_at) or re.search(r"\bnew\s+$", before):
                continue
            holders = holders_of(f, line)
            name = NAME.match(text[f][line][col:])
            if not name or name.group() != FUNCTION_SYMBOL.search(sym).group(1):
                unsure.update((h, name.group()) for h in holders if name)
                continue
            for h in holders:
                confirmed.update((h, d) for d in defs[sym])
            if roles & 2 or not is_call(text[f], line, col):
                continue
            inner = smallest(f, line, lambda s: s[1] in CALLABLE)
            truth.setdefault((inner if inner is not None else f, sym), []).append((f, line, col, holders))

    hit = 0
    classes = collections.Counter()
    examples = collections.defaultdict(list)
    for (_, sym), sites in truth.items():
        if any(d in calls[h] for *_, holders in sites for h in holders for d in defs[sym]):
            hit += 1
            continue
        f, line, col, holders = sites[0]
        src = text[f][line]
        name = NAME.match(src[col:]).group()
        if all(isinstance(d, str) for d in defs[sym]):
            why = "callee not indexed"
        elif (f, line, name) in unlinked:
            why = "ambiguous" if unlinked[f, line, name] else "unresolved"
        elif any(syms[t][2] == name for h in holders for t in calls[h]):
            why = "linked to another definition"
        else:
            why = "treated as external"
        key = f"{why}: {shape(src[:col])}"
        classes[key] += 1
        examples[key].append(f"{f}:{line + 1}: {src.strip()[:110]}   -> {sorted(map(str, (syms[d][0] + ':' + str(syms[d][3] + 1) if isinstance(d, int) else d for d in defs[sym])))[0]}")

    seen -= unsure
    judged = [
        (s, t)
        for s, ts in calls.items()
        for t in ts
        if t in known and syms[s][0] in docs and (s, syms[t][2]) in seen
    ]
    by_conf = {}
    for conf, label in CONFIDENCE.items():
        e = [x for x in judged if calls[x[0]][x[1]] == conf]
        by_conf[label] = [len(e), round(sum(x in confirmed for x in e) / max(1, len(e)), 3)]
    right = sum(e in confirmed for e in judged)
    res = dict(repo=repo.name, files=len(docs), true_edges=len(truth), recall=round(hit / max(1, len(truth)), 3),
               judged_edges=len(judged), precision=round(right / max(1, len(judged)), 3), precision_by_confidence=by_conf, misses=dict(classes.most_common()))
    print(json.dumps(res, indent=1))
    for key, _ in classes.most_common(6):
        for e in examples[key][:: max(1, len(examples[key]) // a.misses)][: a.misses] if a.misses else []:
            print(f"  [{key}] {e}")
    if a.misses:
        wrong = [(s, t) for s, t in judged if (s, t) not in confirmed]
        for s, t in wrong[:: max(1, len(wrong) // a.misses)][: a.misses]:
            print(f"  [wrong {CONFIDENCE[calls[s][t]]} edge] {syms[s][0]}:{syms[s][3] + 1} {syms[s][2]} -> {syms[t][0]}:{syms[t][3] + 1} {syms[t][2]}")
    if a.json:
        Path(a.json).write_text(json.dumps(res, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
