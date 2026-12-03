# Brief: adaptive-codegraph — context the agent uses

Updated: 2026-12-02

- **User:** a Claude Code agent that works for a developer in a repo of 50k+ lines (assumed)
- **Problem:** The agent does not query the graph. Session logs from 2026-12-01 to 2026-12-02 show 0 codegraph calls and 180 grep/find calls.
- **Job:** The agent gets the right symbols, callers and impact for a prompt, without a decision to call a tool.
- **Done check:**
  1. A `UserPromptSubmit` hook injects 1,500 tokens or fewer of `context()` output for code prompts, and nothing for other prompts.
  2. On a fixed 10-task set in vscode `src/`, median tokens per passed task drop 20% or more against plugin off. The pass rate is not lower.
  3. The hook p95 latency is 1 s or less on vscode `src/`.
- **Not in scope:** symbol-level editing tools, new languages, a UI. (assumed)
- **Limits:** local only, CPU only. Code does not leave the machine unless the user turns on a feature that sends it. The hook must not block a prompt for more than 1 s. (assumed)
- **Tier:** Product. The repo is public and other people install the plugin. (assumed)

## Edge test
- **Rival:** Serena, an MCP server with IDE-like code tools ([README](https://github.com/oraios/serena)).
- **They win at:**
  - Language-server or JetBrains analysis for "over 40 programming languages" ([README](https://github.com/oraios/serena)).
  - Symbol-level editing: rename, replace body, safe delete ([README](https://github.com/oraios/serena)).
- **We win at:** median tokens per passed task on the 10-task set. Current: `not measured`. Target: 0.8× plugin off, and at or below the Serena arm. Measure with three arms (off, codegraph, Serena) and 3 runs for each task.
- **Why they do not do it:** Their README describes tools that the agent calls. It does not describe context that is pushed to the agent. A startup log shows a system prompt that tells the agent to prefer symbolic tools ([issue 494](https://github.com/oraios/serena/issues/494)). Our logs show that this kind of instruction got 0 calls.
- **This is wrong if:** the push arm does not reach 0.8×, or it lowers the pass rate, or the Serena arm does as well with no push.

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
| Edge source: own resolver, or SCIP/LSP | The resolver scores 1.00/0.94 on held-out fixtures, but it has no recall data on large real repos. SCIP adds a toolchain for each language. | 0002-edge-source.md |
| Per-symbol LLM summaries, or none | Summaries add meaning, but they cost money, they go stale, and they send code to an API. | 0003-symbol-summaries.md |
