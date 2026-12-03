# 0001: Push task context on each prompt

2026-12-02, proposed. Code: `plugin/hooks/hooks.json`, `crates/cli/src/main.rs` (`SessionStart`), `crates/core/src/insight.rs:490` (`context`).

## Problem
The agent must see the relevant symbols, callers and file locations for a prompt. Today it must call an MCP tool to get them, and it did not: 0 codegraph calls and 180 grep/find calls in two days of sessions. Limits from `docs/BRIEF.md`: 1,500 tokens or fewer for each prompt, 1 s p95, CPU only.

## Prediction
`skipped`

## Choice
A gated `UserPromptSubmit` hook that pushes `context()` output into the prompt.
1. The hook gets the prompt text. It exits with no output if the folder has no index.
2. A gate checks for code signals: tokens that match indexed symbol names or file paths, or a top search score above a threshold. No signal: no output.
3. An incremental refresh (mtime/size) updates the index for edited files.
4. `context(prompt, 1500)` returns the best-ranked source and the signatures of callers and callees.
5. The hook returns it as `additionalContext`, with a header that marks it as derived and gives `file:line` for each part.
6. The pull tools and the 600-token `SessionStart` map stay.
7. The hook logs fired/skipped, tokens and latency to a local file, so the done checks are measurable.

## Cost
- Time for each prompt: O(F) file stats for the refresh, plus one hybrid search over N symbols (BM25 plus an HNSW lookup, expected O(log N)). F = files in the index, N = symbols.
- Tokens: up to B = 1,500 for each prompt that passes the gate. They stay in the session context, so later model calls read them from the cache.
- Memory: the index and the embedding model, which `context()` already loads.

## Why here
The engine is accurate: 0.99 precision for callers, 88% target hit for `context()` in `bench/RESULTS.md`. Its weak point is delivery. Push removes the agent's decision to call a tool. Aider sends a repo map "along with each change request" ([aider docs](https://aider.chat/docs/repomap.html)).

## Alternatives
| Option | Cost | Why not here | When it is better |
|---|---|---|---|
| Pull only (now) | 0 tokens up front | 0 calls in the logs | The agent uses tools reliably, or the user asks for them |
| Pull + `PreToolUse` nudge on symbol-like greps | Fires only on greps | It acts after the agent chose grep. `additionalContext` for `PreToolUse` is not confirmed; deny-with-reason blocks valid greps. | Most prompts are not about code. Combine it with push later. |
| Push with no gate (simplest) | B tokens on every prompt | `UserPromptSubmit` has no matcher and fires on every prompt ([hooks docs](https://code.claude.com/docs/en/hooks)) | Sessions that are all code work |
| Ranked repo map on each request, as in Aider | 1k tokens by default ([aider docs](https://aider.chat/docs/repomap.html)) | Not specific to the task; we have `context()` | No embeddings, or a repo that is new to the agent |

## It fails when
- A prompt such as "fix the failing test" has no identifier. The search can rank wrong code above the threshold, and the hook injects 1,500 tokens of noise.
- The client drops `additionalContext`. Issue [49063](https://github.com/anthropics/claude-code/issues/49063) reports this in the VS Code extension, and one comment reports it in the CLI. Push then does nothing.

## Evidence
- `adaptive-codegraph context "<query>" --budget 1500` on this repo (warm index, M-series Mac, CPU): 0.17–0.20 s and 1,393–1,491 tokens for 3 queries. The top result was the expected symbol each time (`Resolver`, `incremental_reindex`, `Workspace::context_text`).
- Full index of this repo with embeddings: 10.7 s wall time.
- Not measured: vscode `src/` latency, the gate's error rate, the 10-task A/B.

## Unexplored
| Idea | Label | Smallest experiment |
|---|---|---|
| Rank by chat history as well as the prompt | proposed ([aider docs](https://aider.chat/docs/repomap.html)) | Rank with the last 3 prompts. Compare target hit rate on the 10 tasks. |
| Do not inject symbols that are already in the session | speculation | Count repeated symbols across prompts in 5 real sessions. |
| Calibrate the gate threshold on labeled prompts | speculation | Use the 24 queries in `bench/search/ast-grep.txt` and 24 non-code prompts. Pick the threshold with the best F1. |

## Sources
- Claude Code hooks reference: https://code.claude.com/docs/en/hooks
- Aider repo map: https://aider.chat/docs/repomap.html
- Claude Code issue 49063: https://github.com/anthropics/claude-code/issues/49063
- `bench/RESULTS.md` in this repo
