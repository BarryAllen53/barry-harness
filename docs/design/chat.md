# Chat redesign

Status: approved by the operator. Implementation proceeds phase by phase.
Review: independent review was waived by the operator after the configured reviewer failed with an authentication error. The author will run the tests and record a separate self-review.
Base: local main at da5d54f, branch feat/chat-redesign, 2026-11-29.

## Scope and approach

Keep Rust, Tauri 2, Leptos 0.8 CSR and Trunk. Extend the existing provider request, event, tool, approval and session boundaries. Keep the model picker, catalog state, router, announcer, project binding, themes and design tokens. A second agent process or a replacement frontend would duplicate these boundaries and is outside this task.

The operator selected the full redesign, including the provider work required by section 5b of the supplied brief. Its final out-of-scope list excludes unrelated provider and catalog changes. Authentication, Settings and its routes, project management, session-list redesign, context compaction, message editing, a terminal and a file explorer remain outside scope. The session rail gains only a visibility toggle.

All changes and small phase commits stay in this worktree. Do not push, merge, rebase, amend, reset or stash. The source worktree contains earlier uncommitted fixes and remains untouched. Changes from that worktree are not assumed to exist in this main-based branch.

## Verified starting point

- Only the Anthropic Messages adapter carries native tool declarations and results. OpenAI Responses, Chat Completions, Gemini and compatible adapters report no tools. Antigravity disables the hub's tool calling.
- Shared provider events already carry fragmented tool arguments, completed content blocks, stop reasons and usage. The desktop turn driver currently drops usage before it reaches the UI.
- The agent executes calls sequentially through the existing permission flow. Results reach the model, but the card event currently carries only the preview and success flag.
- Shell, git, GitHub and quality commands wait for complete output. Shell cancellation drops the child; descendant cleanup is not guaranteed.
- Sessions persist message blocks in atomic JSON writes. They have no activity journal, task list, command registry or usage snapshot. Loading another session currently cancels the previous foreground turn.
- The transcript has tool disclosures and separate approval cards. It renders paragraphs rather than Markdown. The composer toolbar sits above the input. Drafts belong to the mounted composer rather than the session.
- The preview currently supplies settings and catalog fixtures. It does not simulate chat sessions or streamed tool execution.

These are source observations. No provider endpoint or new runtime feature has been verified yet.

## Screen anatomy

```text
[Sessions toggle] Project name                 Session title

User message
Assistant text / collapsed reasoning
[Tool group: running or completed summary]
  [Tool card]

[Current task list, only when present]
[Message textarea                         Send / Stop]
[Attach] [Model] [Effort] [Permissions] [More]
[Tasks 3/7] [Background 2] [Context 42%] [Agents 1]
```

Use the existing theme tokens. In light mode the base palette remains background #FBFAF6, surface #FFFFFF, recessed surface #F1EFE8, text #15140F, accent #8F4300 and danger #B3261E. Dark and contrast modes use their existing equivalents. Segoe UI Variable remains the interface font; Cascadia Mono remains the code font. Keep a 72-character reading measure with wider command output and diffs. Use flat surfaces, restrained borders and visible focus rings. Shadows belong to popovers.

The input is the strongest visual boundary. Below it, controls appear in this order: attachment, the existing compact model-picker trigger, Effort, Permissions, then a More popover containing Shell and Auto deps. Send and Stop share one position beside the textarea. Controls wrap at 360 px without horizontal page scrolling. The task panel and status chips appear only when their backing data exists. Unknown usage is never displayed as zero.

The header shows the bound project and session title. Git branch display is omitted initially because it is optional and must not add polling or delay session loading. The empty state shows the project name, folder and one factual sentence about the selected model's available tools.

## Transcript and interaction

Keep a keyed message list and per-message state. Add an ordered sequence of text, reasoning and tool items so a tool appears where it ran. Consecutive calls in one step form a group; text breaks the group. Completed groups and cards start collapsed. A group containing a running or waiting call stays expanded. A failure's plain-text error stays visible even when its details are collapsed.

A card header is a button with aria-expanded and aria-controls. Its title and result summary come from the tool name, arguments, preview and actual outcome. Expanded command cards show the exact approved command, working directory, separate stdout and stderr, elapsed time and final exit status. Copy command and Copy output use the clipboard. Running commands have working Background and Stop actions only after those backend operations exist. File edits show the existing unified diff preview with line counts. File paths remain text because the app has no file view to open.

Approvals move inside the relevant card. The complete command or diff is visible before a decision. Enter activates the focused action; Escape within a pending card denies that call. A failed approval request remains pending and shows its error. Do not optimistically hide a request that the backend rejected. Reasoning is one collapsed disclosure with its measured duration.

The textarea stays editable during generation. Enter sends, Shift+Enter adds a newline, and Escape stops generation unless a more specific open popover or approval action consumes it. No send queue is added. A visible reason explains why another send is unavailable. Preserve drafts and removable attachment chips per session while switching sessions. Show attachment sizes and grow the textarea to a fixed height limit.

Assistant Markdown supports fenced code with language and Copy, inline code, lists, tables, links and blockquotes. Render escaped text and structured nodes. Raw HTML never enters the DOM. Allow only validated HTTP and HTTPS links, opened externally through a backend command. Reject script, data and file schemes. Copy is available on hover and focus; Retry reuses the last turn's actual user input without appending another copy of that input. Provider errors use the existing error envelope, with retry or sign-in actions only when applicable.

## Event and ownership additions

Keep shared serde DTOs in bh-types. Extend the current events with:

- A step boundary so provider block indexes and reused call ids cannot overwrite a previous iteration.
- Tool lifecycle metadata: scoped call id, command, cwd, start time, final status, duration and optional background task id.
- ToolOutput with scoped call id, stdout or stderr, text and absolute output position. Truncation carries dropped byte and line counts.
- Request usage with provider, model, optional reported Usage and optional context window.
- Task-list replacement, background-task changes and subagent lifecycle/activity events.

Retain the existing text, reasoning, completed-block and approval messages. New persisted fields use serde defaults. Use a monotonic activity sequence per session and stable turn/step/call keys for replay and deduplication. Persist completed metadata and bounded output; do not persist every incoming byte as a separate disk write.

The backend owns process handles, permissions, task limits, token accounting and execution state. The frontend owns disclosure state, output scroll position, drafts and focus. It never supplies a process id or an arbitrary task owner. Every task IPC request validates both the session and task identity.

Continue using channel delivery for turns and the existing coalescer's 16 ms, 32 KiB or 64-event flush limits. Tool output passes through the same bounded batching path. A subscriber receives a consistent saved snapshot followed by live activity. Reopening a session must not replace a running conversation, repeat persisted iterations or leave its controls attached to a different session. Stale loads and old close events cannot overwrite the active session.

New IPC includes tasks_list, task_background, task_stop, task_output and validated open_external. task_background uses a scoped live call id before a background id exists. tasks-changed is an invalidation event; session content is read through scoped commands or the session channel. Register every new command in the handler, command manifest, capability list, generated permissions, frontend wrapper and preview. Update the IPC document with the implemented shapes.

## Command lifecycle and limits

A supervisor owns a command from spawn until readers finish and the process tree is reaped. Approval precedes spawn. Each call transitions through waiting, running, optionally backgrounded, then exited or killed. Spawn errors and timeouts are explicit terminal outcomes. A background transition is atomic and allowed only for a running supervised command. It returns one tool result naming task #N so the parent model can continue; completion does not send a second result for that call.

A registry keeps the session, scoped call id, command, cwd, start time, state and bounded output. task_output supports absolute offsets and a bounded tail. task_stop is idempotent and waits for cleanup. At most 8 background commands run per app. A denied command never creates a process. Foreground cancellation, a card's Stop and timeout terminate the command tree. Explicitly backgrounded commands survive the parent turn's completion and foreground Stop; they stop through their own action, session deletion or app shutdown.

On Windows use process-tree termination with verified descendant cleanup. The brief permits taskkill /T, but a parent that exits before its descendants must also be covered. If taskkill cannot meet that test, use a safe Job Object wrapper rather than adding unsafe code to this workspace. On other platforms terminate the process group. A cancelled or timed-out run is not reported finished until process and reader cleanup settles.

Keep existing shell timeouts: 120 seconds by default, clamped to 1 through 600 seconds. Backgrounding does not reset the original deadline. Incremental decoding uses lossy UTF-8 at minimum; incomplete multibyte sequences carry across read boundaries. Invalid console-code-page bytes may appear as replacement characters. Stdout and stderr retain their identity. Never log output, command environments, keys or tokens.

Keep at most 1 MiB of decoded output per call, including stream labels and truncation metadata. Maintain absolute positions when earlier output is evicted. Render at most 500 lines or 64 KiB in a card's visible output window. Scrolling up pauses following; Jump to end restores it. Limit aggregate retained output to 32 MiB per session by evicting the oldest finished output first; keep its command metadata and truncation notice. Keep the agent's existing 50-iteration and 100-call turn limits.

A project-bound cwd and path validation are retained, including rejection of network and device workspaces. The shell still runs with the app's rights. It is not a filesystem or network sandbox; the approval card must not claim otherwise.

## Task list, usage and subagents

The model's todo_write tool replaces a session list with pending, in_progress and completed items. Limit it to 100 items and 500 characters per item. The pinned panel is collapsible and read-only for the user. The Tasks chip counts completed items over total items.

Normalize Usage across adapters so input_tokens excludes separately reported cached input. Usage.total_input then counts each input token once. Context refers to the latest parent request, not a sum across iterations. Use real reported usage and the selected model's catalog window. Show tokens alone when the window is unknown, and an unknown state when usage was absent. Warn at 80% and 95%. Subagent usage remains separate.

### Subagents: Trio child agents

Subagents ship as Trio child agents. When Trio and its subagent switch are on, the main agent gets a `delegate` tool that takes a role and a task. The roles are researcher, architect, implementer, reviewer and tester; each can use its own provider and model from the Trio card, and a role without one uses the chat's model. A child is a separate run of the same agent loop with a per-run identity: its own message list, cancel token and activity stream, plus a link to the parent run. The parent's history and reasoning are not passed in, and only the child's final report returns to the parent as a tool result.

Limits as built:

- Maximum nesting depth is 1: a child cannot delegate.
- At most 4 children run at once across the app; a fifth start is refused rather than queued.
- A parent turn starts at most 6 children.
- The parent and its children share the 100 tool-call budget, and the children together use at most 64 of it.
- Each child has at most 8 model iterations, 16 tool calls, 180 seconds of active time (time spent waiting on an approval card does not count) and 8192 output tokens, or the model's limit when lower.

The researcher, architect and reviewer roles are read-only. The implementer and tester roles can write and run the shell through the normal approval card. No child gets MCP tools, the task tools or `delegate`. Approval ids are namespaced per run, so a child's card cannot answer the parent's pending call, and a child never inherits the parent's "Allow for this session" grants. Stop cancels the stopped run and its children.

Child activity is shown under the parent's delegation card while the session is open, but it is not persisted: after a reload the child's own steps are gone.

A subagent has its own history, cancel token and activity stream. It inherits the session's provider, model, project and permission rules unless a supported explicit override is supplied. Its approvals appear inside its nested activity in the parent transcript. Only its final answer returns to the parent. Maximum nesting depth is 1; at most 4 subagents run per app. Stop cancels the relevant child or all children of the stopped parent. If isolation, cancellation, approvals and limit tests cannot pass, omit the entire subagent feature and report the permitted cut. Do not ship inactive agent chips or partial execution paths.

## Persistence and failures

Extend the existing atomic JSON session store rather than adding a database. Store turn activity, bounded outputs, the task list and the latest known usage with the session. Preserve legacy message blocks and default missing fields. A corrupt activity record becomes a readable unavailable item; it must not prevent the remaining transcript from loading. Keep live process handles out of serialized data.

Background processes are never restored after restart. Their saved running records become interrupted history entries. Session deletion cancels foreground work, pending approvals, child agents and all background commands before deleting their records. App exit performs the same process cleanup. Navigation detaches the view without manufacturing a command result or hiding a still-running job.

If a stream ends unexpectedly, keep the last valid output and show an interrupted outcome. Unknown exit status stays unknown. Registry limits, malformed tool calls, unsupported tools, missing projects and persistence failures return concrete errors. Use the existing error envelope and redaction helpers. Tests use fake local servers and isolated scratch files, never real provider endpoints or keys.

## Provider work and verification

Native encoders and incremental decoders cover Anthropic Messages, OpenAI Chat Completions, OpenAI Responses, Gemini and the Cloud Code envelope. Compatible providers use those protocol implementations. Preserve tool ids, fragmented and parallel arguments, result round trips, reasoning provenance and required opaque signatures. Chat reasoning stored before endpoint binding, whose origin is the endpoint's scheme://host[:port] and whose record names no model, is still replayed to that endpoint when the message names the same provider and model; without a message model it is shown but not replayed. Capability flags come from model metadata or known per-model protocol rules; absence of evidence remains false.

One fake-server matrix covers plain text, text then tools, parallel calls, fragmented arguments, results, tool errors, stream errors, cancellation, usage and reasoning with tools. Cover compatible Anthropic as well as native Anthropic. Provider names are not evidence that every listed model supports tools.

For models without native tools, test one shared strict fenced-JSON text protocol. Buffer possible call fences across chunks, validate size and JSON, hide protocol blocks from displayed prose and return malformed-call errors to the model. Mark this mode in model details. Antigravity ships this path only if tests against its actual message envelope demonstrate it works. Otherwise document the evidence and retain plain chat with the explicit no-tools explanation and disabled Permissions control.

The text protocol runs for a provider whose capability flag is false when a project is open. The system prompt carries the tool list and one fenced call shape. A reply is parsed only when the turn ended normally, so a call written into a reply that failed or was cancelled never runs. The stored assistant message holds the prose without the fence, the live transcript receives the same cleaned block through a `BlockDone` frame, and results go back as `tool_result` fences. On reload, a result message is recognised by its marker in `frontend/src/logic/tool_text.rs`, matched to its call and hidden, so a reopened conversation shows the tool card with its outcome instead of a bubble of JSON. A fence that is not valid JSON never reaches approval; it is recorded as `invalid_json` and answered as a tool error. Call ids restart at `text-1` each turn, and nothing keys them across turns today. No live Antigravity hub run exists yet, so that path stays documented and unverified.

At this design stage all conformance entries are unverified. Fill the final protocol table from passing tests; no live endpoint checks are claimed.

| Protocol | Tool declarations, calls and results | Stop reason for a call | Evidence |
| --- | --- | --- | --- |
| Anthropic Messages | Yes, native | `tool_use` | `src-tauri/src/conformance_tests.rs`, plus the agent tests |
| OpenAI Chat Completions | Yes, native | `tool_calls` | `crates/bh-openai/src/chat_tests.rs`, `src-tauri/src/conformance_tests.rs` |
| OpenAI Responses | Yes, native, with reasoning replay | `ToolUse` from ready calls | `crates/bh-openai/src/responses_tests.rs`, `src-tauri/src/conformance_tests.rs` |
| Gemini and Cloud Code | Yes, native, function declarations and responses, thought signature kept per model | `ToolUse` when a call part arrived | `crates/bh-gemini/src/encode_tests.rs`, `crates/bh-gemini/src/stream.rs` tests, `src-tauri/src/conformance_tests.rs` |
| Compatible providers | Through the protocol they are configured with | Same as that protocol | `crates/bh-compat/src/build.rs` |

The cross-adapter matrix lives in `src-tauri/src/conformance_tests.rs`. One scripted answer, text then two parallel calls, runs through the Chat Completions, Responses, native Anthropic and Gemini routes against a loopback server, and each route must report the same neutral text deltas, tool use blocks, tool use stop reason and, where the protocol carries it, the same usage. Every request body must also carry both tool declarations. Compatible providers use the same protocol implementations, so a route that passes covers its compatible form; the matrix does not yet run the tool error, stream error, cancellation and reasoning cases through all four routes.

## Phases and acceptance

| Phase | Deliverable |
| --- | --- |
| 1 | This design note, its approval and an implementation plan. Commit the design before product code. |
| 2 | Provider-neutral tool contract, native protocol support, per-model capabilities and the fake-server conformance matrix. |
| 3 | Chat layout, controls below the input, project header, real context data and the no-tools explanation. |
| 4 | Ordered tool cards and groups, embedded approvals, visible failures, diffs and preview scripts for two protocols. |
| 5 | Supervised commands, coalesced live output, bounded rendering and process-tree Stop/timeout tests. |
| 6 | Background registry, UI actions, model task_output/task_stop, ownership checks and cleanup. |
| 7 | Persisted todo_write, pinned activity panel and Tasks chip. |
| 8 | Shared text tool protocol and an evidence-based Antigravity decision. |
| 9 | Tested subagents and nested cards, or the explicitly documented permitted omission. |
| 10 | Safe Markdown, scrolling/unread state, message actions, per-session drafts, attachments and inline errors. |
| 11 | Complete preview states, documentation, protocol table, screenshots and gate report. |

Each phase leaves meaningful commits and matching tests. No new dependencies are approved by this design. A dependency needed for complete Markdown parsing or safe process ownership must be justified before it is added; reuse the standard library and existing crates first. No new code comments, unused controls, dead classes or lint suppression attributes.

Run the brief's fmt, strict workspace and wasm Clippy, workspace tests, comment lint, machete, deny, xtask check and production Trunk build gates. Run wasm Clippy with and without preview. Report pre-existing failures separately and fix the scoped gate failures without suppressing them. Settings files and routes must have no diff.

Verify light, dark, contrast, keyboard focus, reduced motion and widths 360, 768 and 1280. Preview fixtures must cover running output, background work, failure, edit diffs, grouped tools, pending approval, todos, context at 42%, 85% and 97%, and nested agents only when implemented. Preview data must be absent from production builds. Save the requested idle, active, card, popover and warning screenshots at 1280 and 360 in the scratch chat-shots directory. Screen-reader and real Tauri-only checks remain unverified until they are actually run.
