# Extensions: MCP, skills, plugins and project instructions

## Intent

Barry Harness ships 39 built-in tools and one prompt. Every capability has to be compiled in. This design adds four extension surfaces so a user can add tools and instructions without a new build:

1. **MCP servers** (Model Context Protocol) contribute tools over stdio or Streamable HTTP.
2. **Skills** are folders of instructions the model loads on demand through a `skill` tool.
3. **Plugins** package skills, instruction files and MCP server definitions into one directory.
4. **AGENTS.md** files carry project rules into the system prompt.

The user chose a native Rust/Tauri implementation over a sidecar runtime: one process, one tool approval path, no external install.

## Goals

- An MCP server configured in Settings starts, lists its tools, and answers tool calls inside a turn.
- Tools from every origin pass the same approval gate and render the same preview card.
- Skills are discovered from the global config directory and the project folder; the model sees a name/description index and reads the body only when it calls `skill`.
- AGENTS.md files from the global directory, the project root and project subfolders reach the system prompt as project-stability segments.
- Plugins contribute the first three without adding a new code-execution surface.
- Settings survive a round trip; invalid entries are dropped with a warning, not a crash.

## Non-goals

- A marketplace, install-from-URL flow, or signature verification.
- MCP resources, prompts, sampling, elicitation, or server-initiated requests.
- Plugin tool code (shell commands declared in a manifest). A plugin is packaging only.
- Per-tool approval policy per server. Approval follows the existing permission mode, and MCP tools are never treated as read-only.

## Constraints

- Workspace lints: `unsafe_code = "forbid"`, clippy `pedantic` at warn.
- No comments in code except `shortcut:` lines the operator policy requires.
- The tool name space a provider accepts is `[A-Za-z0-9_-]{1,64}` (Anthropic).
- Only workspace dependencies already pinned: `reqwest`, `tokio`, `serde`, `serde_json`, `tokio-util`, `walkdir`, `futures-util`, `tracing`.
- Settings live in `%APPDATA%\BarryHarness\settings.json`; the session database and credentials are separate.
- Tool definitions from a server are untrusted input: they never reach a shell, the filesystem, or a prompt without limits.

## Approaches considered

**A. Extend `bh-tools` with MCP and skills in place.** Fewest files. Rejected: `bh-tools` is the filesystem/process tool executor; adding a network protocol client and a documentation loader there mixes three reasons to change into one crate, and every tool test would now need a runtime handle.

**B. One new crate `bh-ext`, plus a thin Tauri module.** The crate owns discovery (AGENTS.md, skills, plugins) and the MCP client; `src-tauri` owns state, commands and the turn wiring. Chosen.

**C. A separate Node/Python sidecar speaking MCP.** Faster to reach parity with existing MCP tooling. Rejected: it reinstalls the runtime dependency the app exists to avoid, adds a second IPC boundary to debug, and duplicates approval handling.

## Design

### Types

`bh_types::mcp` holds the config type so `bh-config` and `bh-ext` agree without depending on each other:

```rust
pub enum McpTransport { Stdio, Http }

pub struct McpServerSpec {
    pub id: String,          // [a-z0-9][a-z0-9-]{0,39}
    pub name: String,        // display name, optional
    pub transport: McpTransport,
    pub command: String,     // stdio
    pub args: Vec<String>,
    pub env: Vec<McpVar>,    // stdio
    pub url: String,         // http
    pub headers: Vec<McpVar>,// http
    pub enabled: bool,
    pub timeout_ms: u64,     // 1000..=600000
}

pub struct McpVar { pub name: String, pub value: String }
```

`McpVar::value` may contain `${NAME}`; the client expands it from the process environment at connect time so a token can stay out of `settings.json`. An unset variable expands to an empty string and the server is refused if a required expansion is missing. Validation rejects CR/LF in header values, bad env names, non-http(s) URLs and unknown transports.

`ToolOrigin::Mcp { server }` already exists and is used unchanged. Skills use `ToolOrigin::Builtin`; a skill is a local read, not a remote call.

### Crate layout

```
crates/bh-ext/src
  lib.rs        Extensions facade, limits, env expansion
  agents.rs     AGENTS.md discovery and rendering
  skills.rs     skill discovery, frontmatter, the skill tool
  plugins.rs    plugin.json manifest, path containment, expansion
  mcp/wire.rs   JSON-RPC 2.0 request/response/error, tool shapes
  mcp/stdio.rs  child process, line reader, pending map, writer
  mcp/http.rs   POST, JSON or SSE response, session id header
  mcp/manager.rs connection lifetime, naming, tools/call routing
```

`Extensions` is created once per process and stored in `AppState`. It has no per-project state: discovery takes the project path each call, which keeps a project switch from leaving stale skills behind.

### Discovery

**AGENTS.md.** Read `<config>/AGENTS.md`, then `<project>/AGENTS.md`, then `AGENTS.md` files under the project at depth ≤ 6, skipping `.git`, `node_modules`, `target`, `dist`, `build`, `.barry`. At most 32 files, 32 KiB each, 96 KiB total; longer files are truncated at a line boundary with a note. Files are ordered by depth then path. Each becomes one `SystemSegment` with `Stability::Project` and a header naming its path and scope.

**Skills.** Searched in order, first name wins: `<project>/.barry/skills`, `<project>/skills`, `<config>/skills`, then each plugin's skill directories. A skill is `<name>/SKILL.md` or `<name>.md`. Optional frontmatter holds `name` and `description`; the body follows. Limits: 200 skills, name `[a-z0-9-]{1,64}` (lowercased from the directory), description 500 chars, body 200 KiB at load. The system prompt carries a `- name: description` index; the body is read only by the `skill` tool.

**Plugins.** `<config>/plugins/<dir>/plugin.json` and `<project>/.barry/plugins/<dir>/plugin.json`; a project plugin shadows a global one with the same name. Manifest:

```json
{
  "name": "example",
  "version": "1.0.0",
  "description": "one line",
  "skills": ["skills"],
  "instructions": ["AGENTS.md"],
  "mcpServers": []
}
```

Every referenced path must be relative, free of `..`, and canonicalize inside the plugin directory. A manifest that fails validation is skipped with a warning and shown as invalid in the UI. Plugin MCP server ids are namespaced by validation: a duplicate id from a plugin drops that server.

### MCP client

Lifecycle. The client speaks the legacy lifecycle first: `initialize` with `protocolVersion: "2025-06-18"`, then `notifications/initialized`, then `tools/list`. If `initialize` fails with an unsupported-version error, the client switches to the 2026-07-28 model where every request carries `_meta` and there is no handshake. Both eras end at the same request function.

```text
send(req) -> id
stdio: write JSON line to child stdin; reader task resolves id -> oneshot
http:  POST to url; body is JSON or an id-matched SSE frame
```

Per-request timeout from the spec. `tools/list` follows `nextCursor` up to 20 pages or 500 tools. `tools/call` sends `{name, arguments}` and renders `content` blocks: text blocks concatenated up to 100 KiB, up to four png/jpeg/webp/gif images of at most 5 MiB base64 each kept as image parts of the result, audio and unsupported images marked as omitted, resources as `[resource: <uri>]`. The first version of this document turned every image into `[image omitted]`; `docs/design/extensions.md` records the final shape. `isError` maps to `ToolOutcome { is_error: true }`. Cancellation sends `notifications/cancelled` with the request id and returns a cancelled outcome.

The modern branch is a fallback: it triggers only when a server rejects `initialize` with an unsupported-version error. The `_meta` field names follow the 2026-07-28 draft and need a check against the published revision before that path is treated as stable.

Naming. A server tool is exposed as `mcp__<server>__<tool>`, characters outside `[A-Za-z0-9_]` become `_`, the whole name is truncated to 64 characters, and a numeric suffix resolves collisions. The manager keeps the exposed-name map, so dispatch never parses a name.

Lifetime. `Manager::sync(specs)` compares the enabled spec set with the running set: unchanged servers keep their process, removed or changed servers are shut down (child killed on stdio), new ones start and list their tools. A server that fails to start is recorded with its error and skipped for the turn; the turn does not fail.

### Turn wiring

`send_prompt` gains three steps:

1. `extensions.mcp_sync(&settings.mcp_servers).await`
2. tool list = builtins + `extensions.mcp_tools()` + `extensions.skill_tool()`
3. system prompt = existing segments + `extensions.system_segments(project)` (AGENTS.md, plugin instructions, skill index), all `Stability::Project`.

`Agent` gains `extensions: Option<&'a bh_ext::Extensions>`. `execute_call` routes a `skill` or MCP tool before the project-root check that built-ins need, and reuses the existing preview, approval and result frames. `decide` treats the skill tool as read-only; MCP tools always ask unless the permission mode is `allow` or `deny`.

The text-tool fallback (`tool_text`) receives the full tool list, so a route without native tool calls can still call an MCP tool through a fenced block.

### State, commands, UI

`AppState` holds `Arc<bh_ext::Extensions>`. Two commands:

- `extensions_get(project: Option<String>) -> ExtensionsView` lists AGENTS.md files, skills, plugins and configured servers with live status and tool counts. It never starts a server.
- `mcp_sync() -> ExtensionsView` starts and stops servers to match settings and returns the same view.

Server entries are edited through the existing `settings_set` path by adding `mcp_servers` to the frontend `Settings` mirror. The Settings screen gets an `Extensions` tab: instruction files, skills, plugins, and a server list with add/remove, enable toggle and sync.

## Failure behavior

| Failure | Result |
| --- | --- |
| Server command missing or process exits | Server marked failed with stderr tail; other servers unaffected |
| `initialize` timeout | Same as above, retried on the next `mcp_sync` |
| Invalid tool schema from server | Tool is dropped, warning logged |
| Skill body unreadable | Tool returns an error result naming the file |
| AGENTS.md over the cap | Truncated with an explicit note |
| Plugin path escapes its directory | Plugin rejected, warning logged |
| Bad `mcp_servers` entry in settings | Dropped by `sanitized()`, the rest load |

## Security

- Tool definitions and results are untrusted text. They enter the conversation as tool results only, and the existing approval card shows the server, tool and arguments before a call runs.
- MCP tool calls are never auto-approved as read-only.
- Header and env values must not contain CR/LF. Secrets can stay out of the file through `${VAR}`.
- Plugin paths are canonicalized and checked against the plugin root before any read.
- No server-initiated method is executed: requests from a server get a method-not-found response, notifications are logged and dropped.
- Child processes inherit the app environment plus the configured variables; the working directory defaults to the project root when one is open, so a relative server command resolves predictably.

## Tests

- `bh-types`: spec validation (id charset, url scheme, header CR/LF, timeout clamp), serde round trip.
- `bh-ext`: AGENTS.md ordering, caps and truncation; skill frontmatter parse, project shadowing, missing body; plugin containment (`..`, absolute, symlink escape), duplicate ids; wire shapes; stdio round trip against an in-process fake server; HTTP JSON and SSE parsing against a local listener; naming collisions; system segment stability.
- `src-tauri`: tool list contains MCP and skill tools; `decide` allows the skill tool and asks for MCP; system prompt ordering keeps static segments first; command registration and capability lists stay in sync.
- `frontend`: router unchanged; settings round trip keeps `mcp_servers`.

## Open decisions taken by the implementer

- Skills use their own tool (`skill`) instead of inlining bodies into the prompt, so a large skill set costs nothing until used.
- Plugins do not execute code. Manifest-declared shell tools were rejected as a second approval model with no UI to review it.
- MCP alias names carry the server id because providers require a flat namespace.
