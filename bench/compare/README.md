# Benchmarks against other sources of truth

| Script | Question |
|---|---|
| `compare.py`, `text.py`, `edge.py` | Same questions to ripgrep, ast-grep and codegraph |
| `prompt.py` | Does the prompt hook fire on the right prompts, and how fast? |
| `scip.py` | How many real calls does the graph have, judged by the compiler? |

## scip.py

Indexers run in a container, with the project's dependencies installed (without
them the compiler cannot follow imports, and the truth is incomplete):

```bash
# Rust (in rust:1-bookworm)
rustup component add rust-analyzer && cargo fetch && rust-analyzer scip . --output repo.scip
# TypeScript (in node:20-bookworm)
npm i -g @sourcegraph/scip-typescript && npm install && scip-typescript index --output repo.scip
# Python (in node:20-bookworm with python3-venv)
npm i -g @sourcegraph/scip-python && python3 -m venv /v && . /v/bin/activate && pip install -e . \
  && scip-python index . --project-name repo --project-version 1 --output repo.scip
```

```bash
cargo build --release -p adaptive-codegraph-bench --no-default-features
python bench/compare/scip.py --repo path/to/repo --scip repo.scip --misses 10
```

`--misses` prints examples of missed and wrong edges for each class.
Results are in `bench/results/scip.json`.
