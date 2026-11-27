# 0022 — Bounded model research tools

- Status: Accepted
- Date: 2026-11-26

## Context

The tutor needs current JAMB/WAEC context and reliable educational sources, not
a remembered script. Rig 0.47 exposes low-level completion `tools`,
`ToolDefinition`, `ToolCall`, and `ToolResult`, so a tool loop can be built
without adopting a different agent runtime. A direct keyless DuckDuckGo request
from this PC returned an anomaly/challenge page, so keyed providers are preferred
when their credentials exist.

The model must not gain control over transport, chat selection, approvals, or
configuration through a tool argument. Research is the only permitted
side-effect-free capability.

## Decision

- `wa-llm` exposes exactly two read-only tools to `RigReasoner`:
  `web_search(query, max_results)` and `fetch_url(url)`.
- Credentials for Exa and Tavily come only from the domain `SecretReader` port.
  Preference order is Exa, then Tavily, then the keyless `rust-websearch`
  fallback. The adapter never reads the process environment directly.
- The loop is bounded to three tool rounds and eight tool calls per turn. An
  unknown tool returns an error `ToolResult`; it does not execute and does not
  abort the final answer. Exceeding the budget fails closed.
- Tool calls and results are appended to the rig conversation as assistant and
  tool-result messages, so the next model turn sees the evidence.
- `fetch_url` checks the scheme, rejects local/private/link-local names, and
  resolves the host before the request, refusing any host whose addresses are
  not public. Redirects are likewise constrained. Binary, PDF-like, and failed
  scraper bodies are reported as skipped instead of being returned as text.
- Tool invocation is logged with tool name and result size, never with a secret.
  Query and URL text remain model data and are not treated as commands.

## Consequences

- The model can verify a syllabus detail or exam-style example while composing
  a lesson, improving accuracy without a trusted pre-written script.
- Tool use costs at most a few extra model calls, and a hallucinated tool name
  cannot become a destructive action.
- The `WireDecision` schema still has no `chat`, `message`, `sender`, `tool`, or
  approval field; research tools do not widen that boundary.
- Providers without tool support can still answer in plain text; the lesson
  writer validates the final text before any send.
