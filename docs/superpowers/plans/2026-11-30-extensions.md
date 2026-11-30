# Extensions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add MCP servers, a skill system, plugin packages and AGENTS.md instructions to Barry Harness.

**Architecture:** A new `bh-ext` crate owns discovery (AGENTS.md, skills, plugins) and the MCP client (stdio and Streamable HTTP). `bh_types::mcp` holds the config type shared with `bh-config`. `src-tauri` holds `Arc<Extensions>` in `AppState`, wires discovered material into the tool list and system prompt of a turn, and exposes two commands. The Settings screen gains an Extensions tab.

**Tech Stack:** Rust 2024, Tauri 2, Leptos 0.8, tokio, serde_json, reqwest.

**Spec:** `docs/superpowers/specs/2026-11-30-extensions-design.md`

## Global Constraints

- No comments in code except `shortcut:` lines.
- No new external dependencies; reuse workspace pins.
- Tool names must match `[A-Za-z0-9_-]{1,64}`.
- Limits from the spec: AGENTS.md 32 files / 32 KiB each / 96 KiB total; skills 200 / description 500 chars / body 200 KiB; MCP tools 500 / call output 100 KiB; server timeout 1000..=600000 ms; MCP servers 32.
- Every new Tauri command appears in `main.rs`, `app_commands.rs` and `capabilities/main.json`.

## Review Focus

- A server that hangs during `initialize` must not hang the turn: every request is bounded by the spec timeout.
- Tool arguments and results are untrusted; the approval card must show the server and arguments before execution.
- Plugin and skill paths must not escape their root through `..`, absolute paths or symlinks.
- A project switch must not leak the previous project's skills into the prompt.
- An empty or broken MCP configuration must leave built-in tools working exactly as before.

---

### Task 1: MCP configuration type and settings field

**Files:**
- Create: `crates/bh-types/src/mcp.rs`
- Modify: `crates/bh-types/src/lib.rs:1-26`
- Modify: `crates/bh-config/src/lib.rs:29-113`
- Test: `crates/bh-config/src/lib.rs` (tests module)

**Interfaces:**
- Produces: `bh_types::{McpServerSpec, McpTransport, McpVar}` with `McpServerSpec::validate() -> Result<(), String>` and `sanitized_mcp_servers(Vec<McpServerSpec>) -> Vec<McpServerSpec>`.
- Produces: `Settings.mcp_servers: Vec<McpServerSpec>`.

- [x] **Step 1: Write failing tests** for id charset, http url requirement, stdio command requirement, header CR/LF rejection, timeout clamp, duplicate id dropping, serde round trip.
- [x] **Step 2: Run `cargo test -p bh-types -p bh-config`; expect compile failure (types missing).**
- [x] **Step 3: Implement types, validation and the settings field with sanitization.**
- [x] **Step 4: Run the same command; expect PASS.**
- [x] **Step 5: Commit.**

### Task 2: Crate `bh-ext` with AGENTS.md, skills and plugins

**Files:**
- Create: `crates/bh-ext/Cargo.toml`, `src/lib.rs`, `src/agents.rs`, `src/skills.rs`, `src/plugins.rs`
- Modify: `Cargo.toml:3-19` (workspace members and dependency), `crates/bh-ext/Cargo.toml`
- Modify: `crates/bh-types` not needed.

**Interfaces:**
- Produces: `bh_ext::Extensions::from_environment()`, `Extensions::new(global_dir)`, `Extensions::discover(project: Option<&Path>) -> Workspace`, `Workspace { instructions, skills, plugins }`, `Extensions::system_segments(project) -> Vec<SystemSegment>`, `Extensions::skill_spec() -> ToolSpec`, `Extensions::read_skill(project, name) -> Result<String, String>`, `Extensions::is_read_only(name) -> bool`, `Extensions::preview(name, arguments) -> ToolPreview`.

- [x] **Step 1: Failing tests** for AGENTS.md depth order, 32-file cap, truncation note, skill frontmatter, project shadowing, plugin containment and invalid manifests.
- [x] **Step 2: Run `cargo test -p bh-ext`; expect no crate.**
- [x] **Step 3: Implement discovery and rendering.**
- [x] **Step 4: Run tests; expect PASS.**

### Task 3: MCP client and manager

**Files:**
- Create: `crates/bh-ext/src/mcp/{mod.rs,wire.rs,stdio.rs,http.rs,manager.rs}`
- Test: inside those modules plus `crates/bh-ext/tests/mcp_stdio.rs` fake server using a small Rust example? Use an in-test `#[tokio::test]` that spawns the test binary itself as the fake server with an env flag, so no external process is needed.

**Interfaces:**
- Produces: `mcp::Manager::new()`, `Manager::sync(&self, &[McpServerSpec]).await -> SyncReport`, `Manager::tools(&self).await -> Vec<ToolSpec>`, `Manager::call(&self, exposed, arguments, &CancellationToken).await -> Option<Result<String, McpError>>`, `Manager::status(&self).await -> Vec<ServerStatus>`, `Manager::preview(&self, exposed, arguments) -> Option<ToolPreview>`.

- [x] **Step 1: Failing tests** for wire request shape, SSE frame parsing, pagination stop at `nextCursor`, exposed-name sanitizing and collision suffix, `isError` mapping, timeout.
- [x] **Step 2: Implement wire, stdio, http, manager.**
- [x] **Step 3: Run `cargo test -p bh-ext`; expect PASS.**

### Task 4: Turn wiring in `src-tauri`

**Files:**
- Modify: `src-tauri/Cargo.toml`, `src-tauri/src/main.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/agent.rs`, `src-tauri/src/tool_text.rs` (callers only)
- Create: `src-tauri/src/extensions.rs`
- Modify: `src-tauri/src/app_commands.rs`, `src-tauri/capabilities/main.json`

**Interfaces:**
- Consumes: Task 2 and 3 handles.
- Produces: `Agent.extensions: Option<&'a bh_ext::Extensions>`, commands `extensions_get`, `mcp_sync`, view type `ExtensionsView`.

- [x] **Step 1: Failing tests** that a turn with extensions lists `skill` and MCP tools, `decide` allows `skill` and asks for MCP, system segments keep static first.
- [x] **Step 2: Implement `AppState.extensions`, `send_prompt` wiring, `execute_call` routing, `decide`, agent tests updated.**
- [x] **Step 3: Run `cargo test --workspace`; expect PASS.**

### Task 5: Settings UI

**Files:**
- Modify: `frontend/src/ipc.rs:283-430`, `frontend/src/components/settings.rs`
- Modify: `frontend/styles/app.css`

- [x] **Step 1: Add `mcp_servers` to the frontend Settings mirror with defaults and a round-trip test in `frontend/src/ipc.rs` tests if present.**
- [x] **Step 2: Add the Extensions tab listing instructions, skills, plugins and servers, with add/remove/enable and a sync button.**
- [x] **Step 3: `cargo test -p bh-ui` (frontend crate name from its Cargo.toml) and `cargo check --workspace`.**

### Task 6: Verification

- [x] **Step 1: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.**
- [x] **Step 2: Delegate review of the full diff; fix what it proves.**
- [x] **Step 3: Update `README.md` and `docs/design/implementation-status.md` with the new surfaces.**
