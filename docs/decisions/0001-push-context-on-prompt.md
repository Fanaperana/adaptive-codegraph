# 0001: Push task context on each prompt

2026-12-02, proposed. 2026-12-29, built, with the changes below. Code: `plugin/hooks/hooks.json`, `crates/cli/src/hook.rs`, `crates/core/src/prompt.rs` (the gate), `Workspace::prompt_context`.

## Problem
The agent must see the relevant symbols, callers and file locations for a prompt. Today it must call an MCP tool to get them, and it did not: 0 codegraph calls and 180 grep/find calls in two days of sessions. Limits from `docs/BRIEF.md`: 1,500 tokens or fewer for each prompt, 1 s p95, CPU only.

## Prediction
`skipped`

## Choice
A gated `UserPromptSubmit` hook that pushes `context()` output into the prompt.
1. The hook gets the prompt text. It exits with no output if the folder and its parents have no index.
2. A gate sorts the prompt. **Named**: it contains a code-shaped token that is exactly an indexed symbol or file. **Related**: two or more of its words match one symbol's name and docs. **Silent**: all other prompts.
3. Named prompts get the source of up to 3 symbols, and the signatures of callers and callees, in 1,500 tokens. Related prompts get up to 5 names with locations, about 200 tokens.
4. The hook returns it as `additionalContext`, with a header that marks it as derived and gives `file:line` for each part.
5. The pull tools and the 600-token `SessionStart` map stay.
6. The hook logs outcome, characters and milliseconds to `.adaptive-codegraph/prompt-hook.jsonl`, never the prompt.
7. Every failure is silent and ends with exit code 0, because exit code 2 blocks the prompt. The plugin command ends with `|| exit 0` for an old binary that does not know the command.

### Changed from the proposal
| Proposal | Built | Reason |
|---|---|---|
| Refresh the index on each prompt | Parse again only the files that hold a chosen symbol | A refresh on vscode costs seconds after an edit |
| Hybrid search with embeddings | Word search only | The model takes too long to load in a new process |
| One threshold on the search score | Words must match the symbol's name and docs | Scores are not comparable between repositories |
| Full source for every prompt that passes | A short list when no symbol is named | Word search has the right symbol first for only 42% of questions |
| Load the graph | Load a slice of it (`Store::load_slice`) | 2,645 ms -> 374 ms (p95) on vscode |

## Cost
- Time for each prompt: O(N) to scan the stored symbols on all cores, plus one word search. N = symbols.
- Tokens: up to B = 1,500 for each prompt that passes the gate. They stay in the session context, so later model calls read them from the cache.
- Memory: the graph file while it is scanned (268 MB for vscode, 437,192 symbols).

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
- `bench/compare/prompt.py`, 2026-12-29, a new process for each prompt. Held-out set `bench/prompts/self.txt`: 11 of 14 code prompts show the right symbol, 0 of 14 other prompts get text, at most 1,064 tokens. Calibration set (ast-grep): 18 of 28, 0 of 18.
- Latency on vscode `src/` (12,008 files, 40 prompts, 16-core Windows PC): median 165 ms, p95 214 ms.
- Not measured: the 10-task A/B. The hook delivers context; that it helps the agent is still a prediction.

## Unexplored
| Idea | Label | Smallest experiment |
|---|---|---|
| Rank by chat history as well as the prompt | proposed ([aider docs](https://aider.chat/docs/repomap.html)) | Rank with the last 3 prompts. Compare target hit rate on the 10 tasks. |
| Do not inject symbols that are already in the session | speculation | Count repeated symbols across prompts in 5 real sessions. |

## Sources
- Claude Code hooks reference: https://code.claude.com/docs/en/hooks
- Aider repo map: https://aider.chat/docs/repomap.html
- Claude Code issue 49063: https://github.com/anthropics/claude-code/issues/49063
- `bench/RESULTS.md` in this repo
