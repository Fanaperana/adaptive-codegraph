# Brief: adaptive-codegraph — context the agent uses

Updated: 2026-12-29

- **User:** a Claude Code agent that works for a developer in a repo of 50k+ lines (assumed)
- **Problem:** The agent does not query the graph. Session logs from 2026-12-01 to 2026-12-02 show 0 codegraph calls and 180 grep/find calls.
- **Job:** The agent gets the right symbols, callers and impact for a prompt, without a decision to call a tool.
- **Done check:**
  1. A `UserPromptSubmit` hook injects 1,500 tokens or fewer for code prompts, and nothing for other prompts. **Met**: at most 1,064 tokens; 0 of 14 other prompts got text.
  2. On a fixed 10-task set in vscode `src/`, median tokens per passed task drop 20% or more against plugin off. The pass rate is not lower. **Not measured.**
  3. The hook p95 latency is 1 s or less on vscode `src/`. **Met**: 214 ms.
  4. `docker run` answers `callers` on a mounted repository.
- **Not in scope:** symbol-level editing tools, new languages, a UI. (assumed)
- **Limits:** local only, CPU only. Code does not leave the machine unless the user turns on a feature that sends it. The hook must not block a prompt for more than 1 s. (assumed)
- **Tier:** Product. The repo is public and other people install the plugin. (assumed)

## Edge test
- **Rival:** SpannerCG, a code graph over MCP that also ships a gated prompt hook ([repository](https://github.com/cloudspannerecosystem/spannercg)). Before 2026-12-29 this brief named Serena, and the edge was "nobody pushes context". SpannerCG does, so that edge is gone.
- **They win at:**
  - 30+ languages, against 6.
  - One graph for many repositories and people, on Cloud Spanner.
  - Import of SCIP indexes.
- **We win at:** link accuracy without a compiler toolchain. Fixtures: 0.99 / 0.97 (precision / recall) against 0.93 / 0.81; edge cases 18 of 18 against 10 of 18. Also index time (1.1 s against 3.8 s on ast-grep).
- **Next metric:** recall on real repositories, 0.79 now (`bench/compare/scip.py`). SpannerCG was not scored on them.
- **This is wrong if:** the push arm does not reach 0.8×, or it lowers the pass rate, or a rival has higher recall on the same real repositories.

## Risks
| Risk | First test that exposes it |
|---|---|
| The injected slice misses the target, so it costs tokens and distracts the model | Run `context()` on the 10 task prompts. Count how often the target symbol is in the slice. |
| The trigger fires on prompts that are not about code | Replay the prompts from existing session logs through the trigger. Count the fires on non-code prompts. |
| An index refresh on each prompt is too slow | Time `context()` after one edited file on vscode `src/`. Record p50 and p95. |

## Decisions to make
| Decision | Why it is hard | File in docs/decisions |
|---|---|---|
| Push context on each prompt, or pull with a grep-nudge hook | Push costs tokens on every prompt. Pull got 0 use. | 0001-push-context-on-prompt.md |
| Edge source: own resolver, or SCIP/LSP | The resolver scores 1.00/0.94 on held-out fixtures, but its recall on real repositories is 0.79 (0.58 to 0.99). SCIP adds a toolchain for each language, and its import is out of scope for now. | 0002-edge-source.md |
| Per-symbol LLM summaries, or none | Summaries add meaning, but they cost money, they go stale, and they send code to an API. | 0003-symbol-summaries.md |
