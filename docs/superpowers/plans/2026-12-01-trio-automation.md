# Trio Automation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the Trio Automation system for Barry Harness: task classification routes every coding request through the right collection (superpowers for process, GSD for project spine, ponytail for code style), with agent assignment per step, fully automatic from the user's point of view and toggleable from the Extensions settings tab.

**Architecture:** A new `bh-router` crate holds the classifier, the phase state machine, the skill/agent selection matrix, and the segment builder. `src-tauri` wires the router into the turn pipeline: before each model call, the router classifies the message against the project's state, and emits a `SystemSegment` naming the active phase, the skills to load, and the agent roles to use. The three collections (superpowers, GSD, ponytail) stay unmodified, installed via the existing catalog; the router only selects and sequences them. A per-project state file `.barry/trio/STATE.md` survives session restarts. Real subagent spawning lands in Faz 2 as a follow-up plan; Faz 1 executes inline with role instructions.

**Tech Stack:** Rust (edition 2024, workspace crates), Tauri 2, Leptos (WASM frontend), serde, existing bh-ext/bh-config crates.

**Spec:** [2026-12-01-trio-automation-design.md](../specs/2026-12-01-trio-automation-design.md)

## Global Constraints

- No modifications to the upstream collection contents; the router selects and sequences existing skills.
- All new user-facing strings in the frontend and backend are in English.
- Workspace style: edition 2024, `unsafe_code = "forbid"`, clippy pedantic warnings must pass, `cargo fmt` clean.
- Config additions must use serde defaults so old config files load unchanged (`Config::open` must not fail on upgrade).
- No new external crate dependencies without stating the reason in the task.
- Every task ends with `cargo test -p bh-router` (or the touched crate) green plus `cargo clippy --workspace --all-targets` warning-free.

## File Structure

```
crates/bh-router/
  src/lib.rs          crate root, re-exports, matrix (TaskKind -> pipeline steps)
  src/classifier.rs   heuristic task classifier
  src/state.rs        .barry/trio/STATE.md read/write, phase tracking
  src/segment.rs      SystemSegment builder for the routed pipeline
src-tauri/src/
  commands.rs         + trio_get / trio_set commands, turn_tools hook
  extensions.rs       expose skill loading to the turn hook (existing)
frontend/src/
  ipc.rs              + TrioSettings type on Settings
  components/settings.rs  + Trio card in the Extensions tab
```

## Review Focus

1. Config upgrade path: an existing config.json without `trio` must load and gain defaults, not error.
2. Router failure isolation: any router error must degrade to plain chat, never block a turn.
3. Disabled mode is inert: with Trio off, zero behavioral change vs. today's binary.
4. Prompt injection safety: classifier output must never interpolate raw user text into instructions unquoted.
5. Token budget: the router segment stays under ~600 tokens; skills load lazily via the skill tool, not preloaded.

---

### Task 1: bh-router crate — types and selection matrix

**Files:**
- Create: `crates/bh-router/Cargo.toml`
- Create: `crates/bh-router/src/lib.rs`
- Create: `crates/bh-router/src/matrix.rs`
- Modify: `Cargo.toml` (workspace members)

**Interfaces:**
- Produces: `TaskKind` (`QuickFix`, `Feature`, `Research`, `Docs`, `Release`), `Phase` (`Spec`, `Plan`, `Execute`, `Verify`, `Ship`), `Collection` (`Superpowers`, `Gsd`, `Ponytail`), `Routing { phase, skills: Vec<SkillRef>, reviewer: Option<SkillRef>, note }`, `MATRIX` const table, `fn route(kind: TaskKind, gsd_project: bool) -> Routing`.
- Consumes: nothing from other crates (types only; `SkillRef` is a plain `&'static str` wrapper).

- [ ] **Step 1: Write failing tests** for `route`: a `QuickFix` routes to ponytail only, no phase; a `Feature` with no GSD project routes to superpowers brainstorming + writing-plans + TDD + verification; a `Feature` inside a GSD project routes to the GSD phase loop skills (spec-phase, plan-phase, execute-phase) with ponytail applied to every implement step; a `Research` task routes to the research flow of whichever collections are enabled; disabled collections contribute nothing.

- [ ] **Step 2: Run** `cargo test -p bh-router`. Expected: compile error (missing types) or assertion failure.

- [ ] **Step 3: Implement** `TaskKind`, `Phase`, `SkillRef`, the `MATRIX` as a const array keyed by `(TaskKind, Collection)`, and `route(kind, gsd_project) -> Routing` that filters the matrix row by enabled collections.

- [ ] **Step 4: Run** `cargo test -p bh-router` and `cargo clippy --workspace --all-targets`. Expected: PASS, no warnings.

### Task 2: Classifier — heuristics over message + state

**Files:**
- Create: `crates/bh-router/src/classifier.rs`
- Create: `crates/bh-router/src/state.rs`

**Interfaces:**
- Produces: `fn classify(message: &str, state: &PhaseState) -> TaskKind`, `struct PhaseState`, `fn load_state(project: &Path) -> PhaseState`, `fn save_state(project: &Path, state: &PhaseState) -> io::Result<()>`, `fn advance(state: &mut PhaseState, artifacts: &Artifacts)`.
- Rules: explicit verbs first ("fix", "refactor", "add", "write docs", "research", "why does"), then artifact evidence (`.planning/ROADMAP.md` present → GSD project, so `Feature` enters `Phase::Spec` or the next open phase), then defaults (`Feature`).
- `PhaseState` stores the current `Phase` and the last classified kind, serialized as markdown front matter over a JSON body in `.barry/trio/STATE.md`.
- `advance` requires artifact gates: `Plan` → the plan file exists; `Verify` → tests were run (a tool result reference). No gate met, no advance.

- [ ] **Step 1: Write failing tests**: keyword override beats artifacts; artifact detection; gate refusal; save/load round trip.
- [ ] **Step 2: Implement** classifier and state.
- [ ] **Step 3: Run** `cargo test -p bh-router`. Expected: PASS.

### Task 3: Segment builder

**Files:**
- Create: `crates/bh-router/src/segment.rs`
- Modify: `crates/bh-router/src/lib.rs` (re-exports, `pub use`)

**Interfaces:**
- Produces: `fn segment(routing: &Routing) -> SystemSegment` with `stability: Stability::Project`, text under 600 tokens, containing: active phase, ordered skill list to invoke, agent roles per step, and the phase gate condition.
- User text from `message` is never copied into the segment; only the classification kind and phase appear.

- [ ] **Step 1: Write failing tests**: segment contains each selected skill's invoke name; under token budget; no raw message text; stability is Project.
- [ ] **Step 2: Implement** `segment`.
- [ ] **Step 3: Run** `cargo test -p bh-router`. Expected: PASS.

### Task 4: bh-config — TrioSettings

**Files:**
- Modify: `crates/bh-config/src/lib.rs`

**Interfaces:**
- Produces: `pub struct TrioSettings { pub enabled: bool, pub collections: TrioCollections, pub automation_level: String }` with `Default` (`enabled: true`, all three collections on, `automation_level: "suggest"`), field `pub trio: TrioSettings` on `Settings` with `#[serde(default)]`.
- `TrioCollections { superpowers: bool, gsd: bool, ponytail: bool }`.

- [ ] **Step 1: Write failing tests**: default settings serialize and deserialize with no `trio` key present in the JSON (upgrade path); toggling a collection round trips.
- [ ] **Step 2: Implement** the settings struct and field.
- [ ] **Step 3: Run** `cargo test -p bh-config`. Expected: PASS.

### Task 5: src-tauri wiring — router into the turn pipeline + IPC commands

**Files:**
- Modify: `src-tauri/src/commands.rs` (turn_tools hook)
- Modify: `src-tauri/src/app_commands.rs` or add `src-tauri/src/trio.rs` for `trio_get` / `trio_set`
- Modify: `src-tauri/src/main.rs` (register commands)

**Interfaces:**
- Produces: tauri commands `trio_get -> TrioSettings` and `trio_set(TrioSettings) -> ()` persisted through `bh-config`.
- Hook: in `turn_tools`, when `settings.trio.enabled` and a project is open, call `bh_router::route(classify(message, state), gsd_project)` and push the resulting `SystemSegment` into `extra`. Router errors are logged at `warn` and ignored (degrade to plain chat).

- [ ] **Step 1: Write a failing test** (conformance or unit): a turn with Trio on and `add a --verbose flag to build` produces a system prompt whose segments include the routed skill names; with Trio off, segments equal today's output byte-for-byte.
- [ ] **Step 2: Implement** the hook and commands.
- [ ] **Step 3: Run** `cargo test -p bh-server` (or the src-tauri test target name) and `cargo clippy --workspace --all-targets`. Expected: PASS.
- [ ] **Step 4: Commit.**

### Task 6: Frontend — Trio card in the Extensions tab

**Files:**
- Modify: `frontend/src/ipc.rs` (`TrioSettings` type, args for get/set)
- Modify: `frontend/src/components/settings.rs`

**Interfaces:**
- Consumes: `trio_get`, `trio_set` commands; existing `Settings` signal in `SettingsView`.
- Produces: a "Trio" card: master toggle, three collection checkboxes (disabled checkboxes when master off), automation level select (`suggest` | `auto`), one-line status of the current phase when a project is open.

- [ ] **Step 1: Write failing tests** if the frontend has a test target; otherwise verify by build + manual checklist (toggle persists across app restart, master off hides collection controls).
- [ ] **Step 2: Implement** the card and IPC calls.
- [ ] **Step 3: Run** the frontend build (`trunk build` or the workspace build command) and the manual checklist. Expected: PASS.

### Task 7: End-to-end verification

**Files:** none (verification only)

- [ ] **Step 1:** `cargo test --workspace && cargo clippy --workspace --all-targets`.
- [ ] **Step 2:** Manual run: install the three collections from the catalog, send `add a date picker to the invoice page` in a project, confirm the routed prompt names superpowers skills for a feature and ponytail for style; send `why does the build fail`, confirm a debug/quick flow without GSD phases; toggle Trio off and confirm zero system-prompt diff.

## Verification

- All tests in the workspace pass; clippy clean.
- With Trio off: `git diff` of the assembled system prompt against `main` is empty.
- With Trio on: routed segment present, token count under budget, phase advances persisted across app restart.

## What was skipped

Real subagent spawning (Faz 2), learning/extract-learnings integration (Faz 3), and GSD slash-command compatibility are out of scope for this plan and will get their own plan after Faz 1 lands and is reviewed.

## Execution record

Implementation status: Tasks 1 through 5 are implemented and reviewed. Task 6 is built and browser-checked; a real desktop restart check remains unrun. Task 7 is covered by automated workspace gates and prompt-composition tests; the live-provider walkthrough remains unrun. The execution record takes precedence over the original unchecked step list, which also includes historical test-first steps that were not repeated during this resume.

- Resumed on branch `trio-automation` from `35e1123` with the existing uncommitted implementation. The first router test run failed to compile because the state types, classifier table and router calls did not agree.
- Router compilation was repaired. The first passing run had 23 tests. The existing config tests passed, including upgrade defaults and settings persistence.
- Ruling: The frontend saves Trio with the existing revision-checked `settings_set` flow. Dedicated `trio_get` and `trio_set` commands remain available. A second autosave path would race with the rest of the settings form. If the shared settings contract changes, the Trio fields need the same migration.
- Ruling: The Extensions response includes the saved phase for the selected project. Reading the settings screen does not advance the phase or write project files. The status refreshes when the Extensions tab opens rather than continuously. If the phase changes while the tab stays open, the displayed value can be stale.
- Tool permission mode `deny` and the disabled master toggle skip the Trio turn hook. Auto mode does not grant tool permissions or permission to publish.
- Independent review covers the uncommitted change and the router's state initialization, phase selection and classifier boundaries.
- `cargo test --locked -p bh-app -p bh-frontend` passed: 152 application tests and 25 frontend tests. This includes routed prompt composition and the disabled-router prompt comparison. This run precedes the router review fixes; the final workspace gate must include those fixes.
- Review fixed phase initialization, phase-specific skill selection, missing ponytail on non-GSD features and keyword substring matches. Disabled GSD no longer writes phase state.
- Ruling: GSD is invoked through the installed `gsd` skill. The router selects superpowers skills within each phase. GSD slash commands are not exposed as invented skill names.
- Ruling: Phase transitions require the user's exact message `approve phase` or `fazı onayla`. Spec and Plan also require new artifacts. Execute additionally requires a saved successful Cargo test tool result; approval confirms that the user checked the diff review. Verify approval accepts the walkthrough. The model cannot advance by declaring itself done.
- Ruling: Automatic test evidence currently recognizes direct `cargo test` calls with a successful tool result and at least one passing test. Other test runners do not unlock Execute. Unknown or mutating tools invalidate saved evidence, so a test rerun may be required after a read-only shell command.
- Ruling: Phase state uses markdown front matter. The test tool result reference is saved separately under `.barry/trio/TEST_RESULT`. No JSON dependency was added for a second representation of the same fields.
- Follow-up gate tests cover the full Spec, Plan, Execute, Verify and Ship sequence, continuation after restart, missing-skill inertness and invalidation of stale test evidence.
- Final review fixed test-result ordering, rejected assistant-authored result blocks, rejected `--manifest-path` evidence, cleared proof after later test failures and restarted a fresh Spec cycle for a new feature after Ship. Each finding has a red-green regression test. Phase-state write failures are logged without blocking a turn. The router uses the existing workspace `tracing` dependency for those warnings.
- Final review: ship with the documented Cargo-only evidence rule. Phase files are ordinary project files, not a security boundary. A model or process with project write access can edit them directly. A passing test for any package in the workspace counts; the router does not map changed files to packages.
- Final: minor (deferred): skill discovery runs again for Trio after the existing extension segment discovery. The extra local scan is retained; sharing the discovery object would change the existing extension interfaces.
- Final: minor (deferred): the phase status refreshes when Extensions is reopened. It does not update live while the tab stays open.
- Final: minor (deferred): Turkish keyword matching uses word boundaries and does not recognize every suffixed form. Unknown wording remains plain chat rather than selecting a pipeline by substring.
- Browser preview verified the master toggle, disabled collection controls and automation select at 1440, 768 and 375 pixel widths. The initial screenshots showed stretched checkboxes; the existing inline field class lacked CSS, so the shared inline field rule was added. Final screenshots show no horizontal overflow, inline checkboxes and 44-pixel label targets. Keyboard Space toggles the master and disables or enables the dependent controls.
- Preview uses mock IPC and cannot prove desktop persistence. The final preview page had no console errors and one Chromium preload integrity warning. An earlier preview navigation emitted a WebAssembly runtime error; it did not recur after the rebuild. A native desktop session with a real provider was not exercised.
- Final verification: `cargo fmt --all -- --check`, `cargo test --locked --workspace`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo xtask lint-comments` and `cargo xtask lint-secrets` all passed. Router coverage is 31 unit tests, one classification regression and four phase lifecycle tests. The application has 158 passing tests; the frontend has 25; config has 14.
- `trunk build --release` passed after stopping the preview server, restoring production assets without mock IPC. The code graph was refreshed with `graphify update .`.
- Integration choice: create a local commit on `trio-automation`. Do not merge, push or open a pull request.
