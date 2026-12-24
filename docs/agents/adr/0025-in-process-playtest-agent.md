# 25. An in-process playtest agent, declarative playtests, and exact run accounting

Date: 2026-12-25

## Status

Accepted: decisions 1–5 and the scripted model are implemented. The rig-backed models
(decision 6), the swarm launcher and consolidation (decision 7) are the next steps.

Asked for by the maintainer (2026-12-25), in four messages:
- Per-run agent metadata: tool calls, exact logs of them, tokens in and out, wall time,
  the model's turns.
- A dedicated playtest harness built on `rig`, run with cheap or local models, whose
  reports a more capable model consolidates.
- Packaging that harness into `bevy_mcp_harness`, calling MCP without a network.
- A playtest definition that is "deterministic and declarative — a file with the prompt,
  model parameters and model specification". Then the same playtest can be re-run on
  another version of the game, or "a massive swarm of cheap agents" can run it in
  parallel.

Related: ADR 0020 (MCP is the only door), ADR 0022 (agents act through the input paths
people use), ADR 0023 (identified sessions, `run.json`'s `participants` and `kind`), ADR
0024 (tool errors as results, `exit_game`).

## Context

An agent playtests a game through a generic coding harness (Claude Code, Codex) connected
to the game's MCP listener. That works, with four limits.

- **Accounting.** The game sees every tool call. It doesn't see tokens, turns or the
  model's reasoning: those live in the client's conversation with the model. No client
  reports them over MCP.
- **Control.** The playtest is whatever the person typed into the coding agent. That
  agent also has a shell, file edits and its own system prompt, and no budget the game
  knows of. Two runs of "the same" playtest aren't comparable.
- **Cost.** A coding harness runs a large model. A well-structured "unit playtest" (open
  Settings, set the volume, go back, check it stayed) needs much less. Cheap or local
  models could run hundreds of them for the price of one large-model session.
- **Operations.** A separate agent service means another process to start, a port to
  find, a token to pass, and a lifecycle to tie to the game's.

The record had a gap too: `run.json` counted calls per session, and the recording held
each call's arguments and outcome, but not what the tool answered.

## Decision

1. **Every call's answer is recorded.** Each MCP tool call, from any client, is a line of
   the run folder's `calls.jsonl`. It holds:
   - `seq`, the time, the session, client and identity, the tool and its arguments;
   - `ok`, the duration in ms, and the result.

   Text blocks are kept inline up to 64 KiB; longer ones, and every image, go to files in
   `calls/` that the line names. `seq` also appears in the recording's `Entry::Call`, so the
   two are joined by number. Arguments are kept whole here (the recording keeps 16 KiB).
   This is always on: it is the run's log of what the agent saw, and a run with no agent
   writes an empty file.

2. **A run's usage.** `run.json`'s `participants.agents[]` gains `usage` for a session whose
   client reported it, and `summary.usage` sums it:
   - turns, input, output, cache-read and reasoning tokens, cost when known;
   - where the numbers came from (`"source": "runner"`).

   The game can't count a generic client's tokens. Such a session has no `usage`, rather
   than an estimate.

3. **The agent runs in the game's process, behind the `agent` feature.** Off by default:
   it brings an agent loop and, later, model provider clients that a game shipping the
   harness for Claude Code doesn't need. `--playtest <file>` starts it.

4. **MCP over an in-memory pipe.** The agent's client and a `GameTools` session are the
   two ends of a `tokio::io::duplex` pipe, both rmcp services. The agent goes through
   everything an external client does: `initialize`, `identify`, argument checks, `isError`
   results, `calls.jsonl`. No second way into the game, and no difference between the
   in-process agent and Claude Code beyond the transport. It needs no listener:
   `--no-listener --playtest x.toml` opens no port at all. That is what makes many games
   on one machine trivial (decision 7).

5. **A playtest is a TOML file: declarative, versioned, hashed.** One file holds:
   - the playtest (name, goal prompt, the report it asks for);
   - the model (provider, model id, endpoint, temperature, seed, max tokens; the API key
     only by the name of an environment variable);
   - the budget (turns, tokens, seconds);
   - the tools the agent gets (the core set by default);
   - what to do at the end (`exit_game` by default).

   `run.json` records a `playtest` section: the definition's path, its FNV-1a hash, the
   resolved model, and the agent's files. The same file run on another build gives a
   report comparable with the first: the build is in `run.json` (ADR 0021's `build`), the
   playtest is the hash. Temperature 0 and a seed make reruns as repeatable as the
   provider allows. The scripted model (below) is exact.

   The agent's loop is the harness's own, not rig's agent runner: it owns turns, budgets,
   the transcript and the report.

   **The report is a tool.** The runner adds `submit_report` to the tools the model sees
   and handles it itself; the game never sees it. Its schema:
   - `verdict`: `pass`, `fail` or `blocked`;
   - `summary`;
   - `steps`;
   - `findings`: title, severity, what was expected and observed, evidence.

   A run that ends any other way (budget, error, the model stopping) gets a report with
   `verdict: "blocked"` and the stop reason, so every run has one.

   The agent writes `agent/report.json`, `agent/transcript.jsonl` (every model request's
   messages and every answer, with usage) and `agent/agent.json` (definition hash, model,
   turns, usage per turn and in total, wall time, stop reason).

6. **Models: a small trait, rig behind it.** `Model::complete(request) -> turn` (text, tool
   calls, usage). Two kinds:
   - `ScriptedModel`, from the definition's `[[model.script]]`: each turn's tool calls and
     usage, written in the file. It drives CI without a model, and replays a fixed sequence
     as a regression playtest.
   - The rig-backed models (`ollama`, `openai`-compatible, `openrouter`, `anthropic`):
     rig-core's provider clients, whose `Usage` reports input, output, cache and reasoning
     tokens, and cost.

   The harness depends on rig-core for providers only. Its own loop is about the size rig's
   runner would save, and gives exact control.

7. **Swarm and consolidation, in the crate's binary** (next steps):
   - `bevy_mcp_harness swarm` starts N copies of a game, each `--no-listener --run-dir
     <dir> --playtest <file>` (a different seed each, or the same), at most J at a time.
   - `bevy_mcp_harness consolidate <runs…>` gives a stronger model the reports and their
     evidence, and writes one consolidated report: duplicates merged, findings grouped by
     cause, bug reports drafted in `bugreport.md`'s format.

   Neither needs the game built with `agent` beyond the copies it starts.

## Prior art

`book_pipeline/local_models/Inkling2/RAG/rag_prototype_0` (the maintainer's local RAG agent)
already runs rig 0.47 against a local llama-server with Inkling 2 Mini:
- `rig-core` with `reqwest`, plus `rig-agent`'s `AgentBuilder`, through rig's
  OpenAI-compatible client (`OpenAIConfig`);
- thinking turned off per request through `additional_params` (`chat_template_kwargs:
  {enable_thinking: false}`, which both Inkling 2 Mini's and Qwen3.5's templates accept);
- per-turn usage (input, output, cached, reasoning tokens) through a trajectory recorder.

Decision 6's providers start from that setup. Its OpenAI-compatible path is the first, since
it covers llama-server, Ollama's `/v1`, vLLM and OpenRouter. Its trajectory recorder shows
that the per-turn usage decision 2 needs is available from rig.

## Consequences

- One file says what a playtest is. A swarm, a rerun on a new build, or a model comparison
  are all "the same file, N times".
- Every run's accounting is exact: tokens and turns from the provider, calls and answers
  from the server, both in the run folder.
- `calls.jsonl` grows with every call, and screenshots are written again as its images.
  A run of thousands of captures costs disk; the run folder's size line in the Runs view
  shows it, and packing compresses it.
- An agent bug runs inside the game. The loop runs on its own thread and runtime, never on
  Bevy's. A failure ends the agent with a `blocked` report and leaves the game running,
  unless the definition asks for `exit_game` at the end.
- API keys are read from the environment only when a definition names them, and are never
  written to the definition hash, `run.json`, the transcript or the log.
- The `agent` feature gets its own CI job (clippy and its tests).
