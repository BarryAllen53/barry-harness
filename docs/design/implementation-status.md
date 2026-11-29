# Implementation status

The documents in `docs/design/` describe the full target architecture. This page maps them to what the workspace implements in release 0.1.0 and lists the parts that are designed but not built yet. Crates named in the designs that do not exist in the workspace (`bh-agent`, `bh-mcp`, `bh-policy`, `bh-sandbox`, `bh-media`) are planned components.

## Implemented

| Area | Crate | What exists |
| --- | --- | --- |
| Shared types | `bh-types` | Messages and content blocks (text, opaque reasoning replayed byte for byte, tool use, tool results), tool specs, system prompt segments with stability classes, usage normalization with `total_input` and `cache_hit_ratio`, stop reasons with the raw provider value, error codes, user actions and the IPC error envelope. Serde only; builds for `wasm32-unknown-unknown`. |
| Provider contract | `bh-provider` | The `Provider` trait, neutral request and event types, cache plan types, capabilities, retry with exponential backoff and full jitter (base 500 ms, factor 2, cap 30 s, 5 attempts, `Retry-After` honoured and capped), an incremental SSE decoder with line and event size limits, and the `ApiKey` wrapper that never prints its value. |
| Anthropic | `bh-anthropic` | Messages API adapter with API key or OAuth access token, prompt cache breakpoint planning (budget of 4: tools, stable system segments, tail anchor), request serialization with a byte-stable prefix, SSE assembly, truncation and mid-stream error handling, and a capability table keyed by model prefix. |
| OpenAI | `bh-openai` | Responses API adapter with API key or ChatGPT sign-in, request body mapping, stream assembly and model capabilities. |
| Gemini | `bh-gemini` | Gemini API adapter with API key, or a Google sign-in routed through the Cloud Code endpoint, plus stream assembly and model capabilities. |
| Antigravity | `bh-antigravity` | A provider that drives the local Antigravity language server; see `antigravity.md`. |
| Sign-in | `bh-auth` | OAuth 2.0 authorization code flow with PKCE for Claude, ChatGPT and Google, a loopback redirect listener, a paste-code flow for Claude, token refresh, and credential storage in the Windows Credential Manager through `keyring`. |
| Settings | `bh-config` | Versioned `settings.json` under `%APPDATA%\BarryHarness`: provider, model, effort, system prompt, font scale, theme, permission mode and projects, sanitized on load and save, unknown keys preserved. |
| History | `bh-store` | Sessions in a JSON file under `%APPDATA%\BarryHarness`, written atomically through a temporary file. Each session keeps the project it was opened in and every message keeps its content blocks, so a reopened session continues a tool arc. Older files without blocks still load. |
| Tools | `bh-tools` | `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep`, `run_shell`, twelve git tools (`init`, `status`, `diff`, `log`, `add`, `commit`, `push`, `pull`, `fetch`, `checkout`, `stash`, `remote`), fourteen GitHub CLI tools for pull requests, issues, runs, releases and the repo, `project_check` for fmt, lint, test, unused and outdated checks, and `deps_update`. A path guard rejects anything outside the project root, a read-before-write hash check and a write guard refuse stale or unbracketed writes, approvals show the exact command or diff, and the shell setting covers Auto, PowerShell 7, Windows PowerShell, Command Prompt and Bash. |
| Maintenance | `src-tauri` | An opt-in automatic dependency update (`auto_update`): on startup and every six hours, a clean git project gets its dependencies updated, then a branch, a commit, a push and a draft pull request through `gh`. Off by default; never force-pushes or merges. |
| Command line | `bh-cli` | `bh chat`, a streaming one-shot Anthropic chat with thinking display, usage and cache statistics. |
| Desktop app | `src-tauri`, `frontend` | Tauri 2 shell and Leptos frontend: streaming chat with a frame coalescer, cancel, routed sessions, a session rail, project binding, the agent loop with in-UI approvals, tool rows and diff cards, file and image attachments, provider and model picker, sign-in and API key management, settings, theme and font scaling, a screen reader announcer, a strict content security policy and a minimal capability file. |
| Repository tooling | `xtask` | `cargo xtask lint-comments` and `cargo xtask check`. |

## Designed, not built yet

| Design | Missing parts |
| --- | --- |
| `contracts.md` | UUIDv7 identifiers and `SessionSeq`; the blob store; `ToolError`, `PolicyError` and `AgentError` as written (the tool layer uses `ErrorCode` values); the JSON log layer, rotation and metrics (section 7); per-provider circuit breaker; `list_models` and `count_tokens` on the provider trait. |
| `caching.md` | Stateful cache planning in the agent (`CacheState`, epochs, idle expiry) and the OpenAI cache key planner. The stateless Anthropic planner exists and now sees tool specs and images. |
| `security.md` | Hooks, the sandbox, auditing, the outbound secret scanner and `web_fetch` egress rules. Permission modes, the approval round trip and the workspace path rules are in place; `run_shell` still runs with the app's own rights and is controlled by the approval card (section 4.3 of `security.md`). Network egress rules for provider clients are in place; secret handling covers keyring storage, the `ApiKey` wrapper, sensitive headers and redaction of keys in error messages. |
| `storage.md` | The append-only event log and its projections. Sessions are a JSON file with blocks per message. |
| `ipc.md`, `ux.md`, `design-system.md`, `icons.md` | The command palette and media galleries. Tool call, diff, approval and session views are built. |
| Provider tool parity | Anthropic, Gemini and Cloud Code carry the full arc: declarations, calls, results and the tool-use stop reason. The OpenAI chat and responses routes carry it too and report tool support for known families (gpt-4, gpt-5, gpt-3.5, chatgpt-4, o3, o4); anything else stays false. Every model in the catalog now carries a `tools` flag filled from the provider's own list, from models.dev or from a known family rule, and null where nothing establishes it. Compatible providers keep the flag of the protocol they are configured with. |
| GitHub API | The `gh` CLI tools cover pull requests including checks, reviews and merges, issues, workflow runs, releases and the repository view, using the sign-in `gh` already holds. A built-in REST client is not built. |
