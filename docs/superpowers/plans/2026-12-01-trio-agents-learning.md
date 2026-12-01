# Trio agents and learning implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Complete Trio Phase 2 with real role-specific child agents and Phase 3 with project-local metrics, approved rules and workflow templates.

**Architecture:** Reuse the current provider resolver, agent loop, approvals and task registry. Introduce per-run identity and shared budgets at the existing loop boundary. Keep project feedback in a bounded store consumed by the router and exposed through the existing settings screen.

**Tech Stack:** Rust edition 2024, Tauri 2, Leptos, serde, tokio, existing workspace provider and extension crates.

**Spec:** [2026-12-01-trio-agents-learning-design.md](../specs/2026-12-01-trio-agents-learning-design.md)

## Global Constraints

- Role-specific provider/model assignments were selected by the user. Unassigned roles inherit the parent selection; explicit failures never silently select another model.
- User approved the design and authorized inline implementation without further intermediate approval.
- No comments or docstrings are added. UI strings are English. No new service, credential store or external dependency is needed.
- Child depth is one. At most four children run per application. A parent starts at most six children. A child uses at most eight iterations, sixteen tool calls, 180 active seconds and min(provider limit, 8192) output tokens.
- Parent and children share the existing 100-tool-call budget; children together have an additional 64-call ceiling. Approval wait is excluded from active time.
- Researcher, architect and reviewer roles are enforced read-only at dispatch. Children cannot delegate or use task-management/MCP tools. Child shell commands remain foreground and cancellable.
- Suggest retains its existing meaning. Ask uses normal tool approval; Allow does not add a separate delegation confirmation.
- Learning has a separate default-on switch subordinate to Trio. Pending records never enter prompts. Maximum 100 runs, 100 records, 500 characters per record, eight workflow steps, three injected records and 1200 injected characters.
- All project state remains ordinary project data, not a security boundary against another process with project write access.

## Review Focus

1. A model invents hidden tool calls or a child tries to change its role: enforcement must precede every dispatch, not rely on advertised schemas.
2. Providers reuse call ids: approval routing must isolate runs without changing provider transcript ids or granting the parent a child's session allowance.
3. Parent cancellation, child Stop, timeout or provider failure during a pending approval must release task/global slots and retain an honest interrupted outcome.
4. Missing usage and legacy activity/config payloads must remain unknown/defaulted rather than inventing token counts or losing the conversation.
5. Concurrent project feedback writes, corrupt files and path substitution must not erase accepted records, leak cross-project rules or block plain chat.

## Files and ownership

- `crates/bh-config/src/lib.rs`: compatible agent/model/learning settings and normalization.
- `crates/bh-router/src/step.rs`: role parsing and tester role.
- `crates/bh-router/src/feedback.rs`: bounded project feedback types, storage and selection.
- `crates/bh-router/src/{router,segment,lib}.rs`: capabilities and approved-feedback guidance.
- `crates/bh-types/src/ipc.rs`: backward-compatible nested activity envelopes and child usage.
- `src-tauri/src/agent.rs`: reuse loop, dispatch guards, budgets, run-scoped approvals and delegation hook.
- `src-tauri/src/subagents.rs`: role resolution, child execution, lifecycle and frame adapter.
- `src-tauri/src/run_context.rs`: run identity, shared limits, active clock and usage collection.
- `src-tauri/src/{commands,tasks,approvals,trio,main,app_commands}.rs`: runtime ownership, cancellation, feedback IPC and registration.
- `crates/bh-ext/src/skills.rs` or its existing skill-discovery owner: bounded role definitions inside installed skill roots.
- `frontend/src/{ipc,preview}.rs`, `frontend/src/components/{settings,conversation,trio}.rs`, `frontend/src/logic/reducer.rs` and existing activity/store owners: role configuration, nested activity, learning review and legacy loading.
- Existing tests stay alongside their owning modules. New larger runtime tests may use module-local test files. No duplicate provider/tool loop is created.

## Task 1: Compatible configuration and role policy

**Interfaces:** Add `TrioAgentSettings { enabled, models }` and `RoleModel { provider, model }` to config, with a map keyed by the five fixed role names. Add `learning_enabled` under Trio. Extend `AgentRole` with Tester and `parse(&str) -> Option<Self>`. Expose a role tool policy shared by schema selection and dispatch enforcement.

- [x] Write config tests for old JSON, role-map round trips and unknown/incomplete explicit targets. Write role tests showing reviewer denies shell/write/MCP/delegate while implementer permits only supported project tools and never nested delegation/task management.
- [x] Run `cargo test -p bh-config -p bh-router`; record the expected failures.
- [x] Implement defaults, bounds and policy. Keep explicit invalid target data available for a clear runtime error; do not silently convert an explicit assignment to inheritance.
- [x] Run the focused suites and commit `feat(trio): configure role models and child policy` after the final review gate.

## Task 2: Run identity and nested activity

**Interfaces:** `RunContext` owns a run id, optional parent run/call ids, fixed role, shared `RunBudget`, active clock and separate usage. Existing `Agent` receives an optional run context; legacy test agents continue with no context. `UiEvent::Subagent { run_id, parent_call_id, role, frame: Box<StreamFrame> }` wraps child frames without changing existing frame shapes or copying the child transcript into provider history. The reducer keeps a child `TurnView` per run id; approval ids in child UI frames are namespaced while provider transcript ids remain untouched.

- [x] Add tests for shared total/child budgets, four simultaneous slots, six starts per parent, depth rejection, same provider call id in two runs and approval-time exclusion. Add legacy event deserialization and nested reducer tests.
- [x] Run `cargo test -p bh-types -p bh-app -p bh-frontend` and confirm the targeted cases fail before implementation.
- [x] Implement identities and typed nested activity in the existing protocol/reducer/store path. Parent context usage stays unchanged; child usage is separate.
- [x] Scope pending approval keys to root session plus namespaced run/call id. Store a child's AllowSession grant only under its own allowance scope. Parent cancellation still forgets all pending approvals belonging to the root session.
- [x] Run the focused suites. Record the actual protocol/store owner files if they differ from the initial file map.

## Task 3: Real child model execution

**Interfaces:** A root-only `delegate` tool accepts a fixed role and bounded task text. An injected async resolver returns a real provider, model, renewal callback and catalog limits for that role. `subagents::execute` creates a fresh request and invokes the existing agent loop through a boxed recursion boundary. It returns only the final report and outcome to the parent.

- [x] Add scripted-provider tests that inspect requests for two role-specific providers, empty parent history, correct model, bounded tools and no copied credentials. Test explicit provider failure, malicious hidden tools, nested delegation, parent Stop, child Stop, approval cancellation, active timeout and full task/global capacity.
- [x] Run `cargo test -p bh-app subagents` and record failing cases.
- [x] Wire the existing resolver through the runtime created in `send_prompt`; reuse credentials and renewal. Add a per-application four-slot limiter and per-parent budget. Do not resolve providers until a permitted delegation actually starts.
- [x] Register child tasks under the root session for user visibility, with child identity and parent-call metadata. Recycle completed child task slots without evicting running tasks or unrelated command records. Block child task tools at dispatch. Keep child shell execution foreground within its run lifetime.
- [x] Load bounded role instructions only from installed skill roots; reject traversal and escaping symlinks. A role file never controls provider, policy or budgets.
- [x] Adapt frames into nested user-visible activity and run-scoped approvals. Keep provider message ids intact. Preserve child report failure/cancellation rather than representing them as successful results.
- [x] Run `cargo test -p bh-app`; validate the whole child lifecycle and existing tool behavior.

## Task 4: Project feedback, metrics and workflow templates

**Interfaces:** `FeedbackStore` reads/writes a versioned project-local JSON snapshot containing bounded `RunSummary` and `LearningRecord` lists. A record is a rule or a workflow with at most eight steps; it has task kind, phase, evidence reference and pending/accepted/rejected status. `record_learning` creates pending records; explicit UI IPC changes status. `select_feedback(kind, phase)` returns at most three accepted records within 1200 characters.

- [x] Write tests for pending-record exclusion, workflow-step and text caps, deduplication, 100-item retention, phase/kind matching, project isolation, concurrent writes, corrupt/unreadable files and disabled-mode inertness.
- [ ] Run `cargo test -p bh-router feedback` and record failures.
- [x] Implement project-root-bound storage with serialized updates and atomic replacement. Validate schema and bounds when reading as well as writing. Preserve corrupt originals and return a visible error instead of overwriting them.
- [x] Capture measured counts, elapsed active time and optional real usage from the runtime. Keep parent and child usage separate. Treat git changes only as working-tree snapshots; do not invent savings, baselines or costs. Omit optional churn metrics when they cannot be attributed honestly.
- [x] Expose bounded pending-learning creation only to the main agent. Request extraction after successful verification when enabled, using a discovered GSD learning skill if present, otherwise the existing model and record tool. No fabricated skill names or mandatory extra extraction provider call.
- [x] Add read/review IPC that requires a configured project root and known record id/status. Learnings and workflow templates enter only the main prompt as quoted project data after explicit user acceptance.
- [x] Run `cargo test -p bh-router -p bh-app`; test recording, acceptance, next-turn retrieval and disabled mode end to end with scripted providers.

## Task 5: Settings and nested activity UI

**Interfaces:** Extract Trio card into its own existing-style Leptos component using the shared revision-checked settings draft. Add per-role provider/model selects, agent/learning toggles, pending learning/template review and project labels. Render nested activity and approval controls through the Task 2 event model.

- [x] Add frontend reducer tests for nested child progress, approval decisions, child errors, missing usage and legacy events. Extend preview fixtures with child activity and pending/accepted workflow data; tests run without paid provider calls.
- [ ] Run `cargo test -p bh-frontend`; record targeted failures.
- [x] Implement role selects using current provider/model catalog IPC. Do not change the active chat model when a role assignment changes. Surface missing/failed explicit role assignments.
- [x] Add project-local feedback list and Accept/Reject actions, separate learning toggle, task status and child Stop/approval controls. Reuse layout tokens and existing settings autosave; no second settings writer.
- [x] Run `cargo test -p bh-frontend` and `trunk build --release`. Check preview interaction at 375, 768 and 1440 widths, keyboard controls, disabled/error states and console output. State preview-only limits honestly.

## Task 6: Final review and commits

- [x] Run workspace tests, `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, comment/secret checks and the production frontend build.
- [x] Refresh the code graph with `graphify update .`.
- [x] Delegate one whole-change review and security/quality check of role boundaries, credentials, approval ownership, cancellation, storage and nested events. Include spec, plan and execution record. Fix proven important findings with regression tests and rerun the suite.
- [x] Commit reviewed implementation in coherent config/runtime/feedback/UI groups where the resulting dependency order permits it. Keep branch `trio-automation`; no merge, push or publish was requested.
- [x] Update spec/plan status and report commit ids, proof commands and any precise unverified live-provider/native-desktop checks. Complete the persisted goal only after implementation and verification, not after plan creation.

## Execution record

- Base: `21a65ec` on `trio-automation`. User approved role-specific provider/model configuration, existing Suggest permission semantics and project workflow templates selected by the implementer. User authorized plan creation and implementation without another intermediate approval.
- Preflight: existing agent/provider loop, task registry, stream/reducer and original chat design were inspected through the graph and targeted source reads. A research agent confirmed the existing child loop can be reused; independent builder review checked the design.
- Ruling: Child calls initially await completion in the parent's tool loop. Global concurrency is across sessions, not speculative parallel writers inside one conversation. A later asynchronous delegation API is not part of this plan.
- Ruling: Learning uses a separate default-on switch, main-prompt-only retrieval and user acceptance of every rule/workflow. Phase approval does not accept an unseen learning.
- Ruling: Child tool use has a 64-call shared ceiling within the total 100 calls, leaving room for parent verification. Approval wait is excluded from 180 active seconds. These limits are recorded in the approved design.
- Task 1 implementation: config gained defaulted agent/model/learning fields, explicit invalid targets return an error instead of inheritance, frontend payloads preserve the same fields, and fixed role tool policy includes Tester. `cargo test -p bh-config -p bh-router` passed after both new test targets first failed on missing APIs. Commit is deferred until whole-change review.
- Task 2 foundation: six run-context tests pass for global/local budgets, four slots, six starts, namespace isolation, depth rejection and approval clock. Nested wire round-trip and frontend isolation/approval tests passed in `cargo test -p bh-types -p bh-frontend`. A scripted-provider hidden-write test first created the forbidden file, then passed after role policy was enforced before every dispatch. Runtime wiring, nested rendering and final warning cleanup are still in progress.
- Ruling: Parent phase gates continue to require the parent's own test evidence. A child test report is not accepted as proof by parsing its text; the parent verifies the changed project itself. This costs a test rerun but avoids promoting model-authored reports to gate evidence.
- Verification environment: enabling Tokio test-util required a dependency rebuild. Rust/LLVM twice failed with `out of memory` / `STATUS_STACK_BUFFER_OVERRUN`; this is not a passing or expected-red application test. App test commands use `--jobs 1 --config profile.test.package.bh-app.debug=0` to reduce compiler memory without changing runtime logic or workspace profiles. The active clock uses Tokio Instant so paused-time deadline tests are deterministic.
- Unrecorded red runs: Task 4 (`cargo test -p bh-router feedback`) and Task 5 (`cargo test -p bh-frontend`) tests were written with the implementation, but no failing run before implementation was recorded, so those two checkboxes stay open.

### Implemented

- Task 1: `bh-config` carries `TrioAgentSettings { enabled, models }`, `RoleModel { provider, model }` and `learning_enabled` with defaults; old JSON loads unchanged and an explicit incomplete role target is an error, never silent inheritance. `bh-router` `AgentRole` gained Tester, `parse` and one role tool policy used by both schema selection and dispatch.
- Task 2: `src-tauri/src/run_context.rs` owns run identity, the shared 100-call and 64-child-call budgets, the four-slot limiter, six starts per parent, depth one and the active clock that pauses during approval waits. `UiEvent::Subagent` in `bh-types` wraps child frames; the frontend reducer keeps one child view per run id with separate usage. Approval keys are namespaced per run and a child's AllowSession grant stays under its own run.
- Task 3: `src-tauri/src/subagents.rs` and `src-tauri/src/subagents/runtime.rs` resolve a role's provider only after a permitted delegation, build a fresh request with no parent history or credentials, run the existing agent loop through a boxed boundary and return only the report and outcome. Role notes load only from installed skill roots, bounded to 16 KiB, with traversal and escaping links rejected. Provider panics, Stop, the 180-second active limit and approval cancellation end the child honestly and release slots and task records.
- Task 4: `crates/bh-router/src/feedback.rs` is the versioned, project-local, size-validated store with serialized atomic writes, synced temp files and preserved corrupt originals. `src-tauri/src/learning.rs` records run summaries, offers the main-agent-only `record_learning` tool after a recorded verification and exposes `learning_list` / `learning_decide` IPC limited to configured projects. Only accepted records reach the main prompt, as quoted data within three records and 1200 characters.
- Task 5: the settings screen gained the agent switch, five role provider/model selects with an incomplete-assignment notice, the learning switch and a pending-learning review with Accept/Reject. The conversation renders child activity, namespaced approval cards and a Stop button inside each running child panel.
- Task registry: finished records are recycled from any session, own and already-read records first; running work is never recycled. Each session keeps at most four unread background outputs. A `task_output` call for an id cleared by that cap or by recycling now says the output was discarded to make room and to rerun the task if still needed, instead of claiming the id is unknown; the registry remembers the last 32 cleared ids per session and drops them with the session.

### Reviews

- Round 1, request changes. Fixed: H1 delegation blocked in every conversation once another session filled the registry; M1 recycling discarded unread background output; M2 a child inherited the parent's session grants; M3 injected learnings could exceed 1200 characters; M4 blocking `git status` without a timeout on the async runtime; L1 stale child approval cards stayed clickable; L2 a linked `learning.json` was followed; L3 a crash during save could leave an empty store that was later overwritten; L4 a duplicate learning was reported as newly saved; L5 the delegation was approved before limits were checked; L6 missing tests for role-note links, size and absence and for grant isolation; L7 the non-existent `git_show` tool and the duplicated verification check.
- Round 2, request changes. Fixed: M-a unread background records could keep the registry full for every session (per-session unread cap and last-resort recycling); L-a the registry check ran after approval (`has_room` before the card); L-b a waiting approval held a child slot (the slot is taken after approval); L-c the automatic `git status` took optional locks, ran the project's fsmonitor and could open a console window.
- Round 3, approve with nits. Fixed: the wrong `task_output` reply for a cleared background id, with regression tests for the unread-cap and other-session recycle paths and the 32-id bound.

### Accepted deviations

- The Trio card stays inline in `frontend/src/components/settings.rs`, where the shared revision-checked draft and autosave already live; the child Stop control is in the child panel rather than the settings card.
- `#[allow(clippy::too_many_lines)]` remains on `send_prompt`, `perform`, `apply_event` and two long runtime tests, and `#[allow(clippy::too_many_arguments)]` on `Runtime::run_child`.
- Review finding L8 is accepted, not mitigated: a cloned repository can ship records already marked accepted in `.barry/trio/learning.json`. They are injected only as quoted project data, the same trust level as other project files.
- Child activity is not persisted across a session reload; only the live turn shows the nested child panels.

### Commits

- `ed0815f` feat(trio): configure role models and child policy (checked to build on its own)
- `56608f9` feat(trio): run context, nested activity and child agents (does not build on its own; it references the learning module added by the next commit)
- `e6c4add` feat(trio): project feedback and learning review
- `8c9c6b5` docs(trio): record the agents and learning plan, spec and review outcome

### Verification

- `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets --jobs 1 -- -D warnings`, `cargo test --workspace --jobs 1 --config profile.test.package.bh-app.debug=0` (bh-app 229 tests), `git diff --check`, `trunk build --release` and `graphify update .` passed on the final tree. `catalog::compatible::tests::a_local_server_that_is_not_running_says_so_and_lists_nothing` is a known port-timing flake outside this change.
- Unverified: live provider runs; the native desktop app; the real `task_stop` path for a child (covered by backend tests and read, not exercised from the UI); the frontend preview shows two identical child panels for one delegate call and logs a console `unreachable` error on send, both of which also occur without this change.
