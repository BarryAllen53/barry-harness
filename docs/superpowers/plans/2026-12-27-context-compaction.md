# Context Compaction Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a Context settings tab and make compaction configurable and self-recovering.

**Architecture:** Settings live in `bh_config::CompactionSettings` and travel through `RunContext` into the agent loop. `context_compaction.rs` receives the values as parameters. Recovery is one forced compaction retry in the agent loop on `ContextExceeded`; the summary request is trimmed to the window.

**Tech Stack:** Rust (workspace crates), Leptos CSR frontend, serde JSON settings.

**Spec:** `docs/superpowers/specs/2026-12-27-context-compaction-design.md`

## Global Constraints

- All code, comments, commit messages and changelog lines in English; no product name in new user-facing text or changelog lines.
- Existing tests that assert the four "## Decisions" headings must be updated to the new heading list.
- `cargo xtask check` gates apply: fmt, clippy `-D warnings`, comment lint (no comments), cargo machete and deny. No source comments.
- Never push the built exe.

## Review Focus

- Settings saved from an older file without `compaction` load defaults and do not wipe other settings.
- A conversation that compacts manually while `auto` is off still summarizes.
- An overflow retry does not loop: at most one forced compaction per turn.
- A summary request for a near-limit conversation is trimmed instead of sent oversized.
- Uncached clones of the frontend `Settings` deserialize the new nested struct when absent.

---

### Task 1: Config struct

**Files:**
- Modify: `crates/bh-config/src/lib.rs`
- Test: same file tests module

**Interfaces:**
- Produces: `pub struct CompactionSettings { pub auto: bool, pub buffer_percent: u8, pub keep_tokens: u32 }` with `Default`, `pub compaction: CompactionSettings` on `Settings`, constants `MIN_BUFFER_PERCENT: u8 = 1`, `MAX_BUFFER_PERCENT: u8 = 99`, `MIN_KEEP_TOKENS: u32 = 2_000`, `MAX_KEEP_TOKENS: u32 = 200_000`.

- [ ] Test: defaults are auto=true, 15, 15000; a saved value clamps buffer to 1..99 and keep to 2000..200000; missing field deserializes default.
- [ ] Implement struct, field, Default, sanitized clamps.
- [ ] Run `cargo test -p bh-config`.
- [ ] Commit.

### Task 2: Engine parameters and template

**Files:**
- Modify: `src-tauri/src/context_compaction.rs`
- Test: same file `mod tests`

**Interfaces:**
- `pub fn trigger_tokens(context_window: Option<u64>, configured: Option<u32>, buffer_percent: u8) -> u64`
- `pub fn plan(messages: &[Message], trigger_tokens: u64, estimated_tokens: u64, keep_tokens: u64) -> Option<Plan>`
- `pub fn forced_plan(messages: &[Message], keep_tokens: u64) -> Option<Plan>`
- `pub const HEADINGS: [&str; 6] = ["## Objective", "## Requirements", "## Decisions", "## Changes", "## Open work", "## Evidence"]`
- `pub fn summary_instructions(previous: bool) -> &'static str`
- `pub fn trim_to_budget(messages: &[Message], budget_tokens: u64) -> Vec<Message>`

- [ ] Tests first: buffer percent changes trigger; keep tokens changes cut; project rejects old 4-heading summary and accepts 6 headings; update instructions differ when previous summary exists; trim keeps newest messages within budget and at least the last message.
- [ ] Implement.
- [ ] Update tests in `agent.rs` and `commands.rs` summaries that used the 4 headings.
- [ ] Run `cargo test -p bh-app` scoped to compaction tests.
- [ ] Commit.

### Task 3: Agent loop wiring

**Files:**
- Modify: `src-tauri/src/agent.rs` (`compact_if_needed`, `summarize`, `run` loop)
- Modify: `src-tauri/src/run_context.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/local_api.rs`, `src-tauri/src/workflows.rs`

**Interfaces:**
- `RunContext.compaction: bh_config::CompactionSettings`
- `compact_if_needed(..., force: bool)` reads settings from `agent.run` or default.

- [ ] Tests first in `agent.rs`: `auto=false` skips automatic compaction (provider called 0 times for summary); forced compaction with `force=true` runs below threshold; overflow response followed by a successful retry after a forced compaction.
- [ ] Implement settings read, `force` flag, overflow retry in the loop, summary instructions choice and `trim_to_budget` in `summarize`.
- [ ] Propagate settings in commands/local_api/child.
- [ ] Run tests.
- [ ] Commit.

### Task 4: Settings tab

**Files:**
- Modify: `frontend/src/components/settings.rs`, `frontend/src/ipc.rs`

**Interfaces:**
- Frontend `CompactionSettings { auto, buffer_percent, keep_tokens }` serialized camelCase; `Settings.compaction`.

- [ ] Add `Tab::Context`, TABS entry after Instructions ("context", "Context"), tab button array 12.
- [ ] Move the Context fieldset out of Instructions into `settings-panel-context`; add auto checkbox, buffer percent, keep tokens inputs.
- [ ] Run `cargo check -p bh-frontend` or trunk build.
- [ ] Commit.

### Task 5: Changelog and release

- [ ] Add entries under `## [Unreleased]` only, English, no product name.
- [ ] Commit, push, release build, copy `barry-new.exe`.
