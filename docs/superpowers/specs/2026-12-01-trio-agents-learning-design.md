# Trio Phase 2 and Phase 3 design

Date: 2026-12-01
Status: The user approved the design on 2026-12-01. No further intermediate approval is expected for the plan and the implementation.
Implementation status: Implemented on the `trio-automation` branch on 2026-12-01; approved after three review rounds. Accepted deviations and unverified points are in the plan's Execution record section.

## Purpose

Phase 2 binds the roles the router selects to real model calls that run in a separate context. Phase 3 uses the measurements of completed work and the project notes the user approved in later work. The existing Phase 1 behaviour and the phase approvals are kept.

## Chosen approach

Two approaches were considered:

1. Every subagent uses the chat's selected model. No separate model setting is needed; a model cannot be chosen per role.
2. A provider and model are chosen for each role. Extra settings are needed; research and review can run on different models.

The user chose the second approach. The existing provider records, model lists and credential store are used. No new provider connection type or second API key store is added.

The user chose that Suggest mode follows the existing permission mode: Suggest only names the flow; Ask requests normal tool approval, and Allow does not request a separate delegation approval. A role assignment or Auto mode does not raise tool permissions.

The user left the details of project templates to the implementer. My preference is project workflow templates. Generating a new project skeleton is not needed for Trio automation in existing projects.

The working limits and the learning flow below are the proposals submitted for design approval.

## Phase 2: real subagents

### Role and model settings

A subagent switch and a model choice for the five roles are added to the Trio card under Extensions: research, architecture, implementation, review and test. Interface text stays in English.

Each role uses the existing provider list and that provider's model list. A role without an assignment uses the chat's selected provider and model. If the user made an explicit assignment, a connection or credential error does not silently switch to another model. The error is reported to the main agent and the user.

Settings load old config files with serde defaults. Provider keys and model names are stored; credentials are not copied into the Trio settings.

### Running

The main agent is offered a subagent tool that takes a role and a task summary. The existing agent loop runs with a new `ProviderRequest` and a new message list. The parent chat history, hidden reasoning content and other subagents' messages are not carried over automatically.

A subagent starts with its own task, the project path, the role instruction and the selected skill names. If the collection has an agent definition for the role, it is read safely from inside the skill directory. Without a definition the fixed role instruction is used. An agent definition cannot change tool permissions, the provider or the working budget.

In the first implementation a subagent call is a tool call that waits for its result. The run is followed in the existing Tasks view and can be stopped. The main model does not continue the same tool call before the result arrives. No separate operating system process or new server is started. At most four subagents run at the same time across the app; the cap is kept as in the existing chat design.

The subagent report returns to the main agent as a tool result. The report's success, error and cancellation states are kept apart. The report does not stand in for verified evidence; the main agent checks results and file changes.

Each run carries its own id, parent run id, message list, cancel token and activity stream. This run context is passed to the existing agent loop; no second tool execution loop is written. This meets the run identity prerequisite of the earlier chat design.

The subagents' detailed model messages are not added to the main model's chat history. The user sees the subagent's progress and approval cards under the parent agent's delegation activity. The Tasks output also shows the role and the final report. Each subagent's approval id carries the run id. The provider's own tool call id is not changed. So even when the same provider produces the same call id, parent and subagent approvals do not collide. New activity fields load with serde defaults for old records.

A subagent cannot read or stop its own, the parent's or other subagents' task records and background jobs. In the first implementation task management tools are not offered to subagents, and forced calls are refused. Shell commands are not turned into background jobs independent of the subagent; they are followed in the foreground within the subagent's time and cancellation limits. So a test command can run and its output is not lost.

### Permissions and limits

- A subagent inherits the parent's project boundary, permission mode and cancellation. It cannot request wider permissions.
- The research, architecture and review roles use only the file read, list, search and skill read tools. Shell, write and MCP tools are not given to these roles. The restriction is enforced in the tool execution layer, not only in the tool schema.
- The implementation and test roles use the existing permission/approval mechanism. No new automatic permission path is added.
- A subagent cannot start another subagent. Nesting depth is one.
- A parent turn starts at most six subagent calls. Each subagent uses at most eight model turns, sixteen tool calls and 180 seconds of active working time. Time spent waiting for human approval does not count. Provider response and tool execution time count.
- The total tool call budget of the parent turn and its subagents does not exceed the existing 100-call limit. Subagents together can use at most 64 tool calls; they cannot exhaust the main agent's budget by themselves. Subagent output uses the smaller of the model's supported limit and 8192 tokens.
- If the existing Tasks capacity is full, a new run returns an error; no running work is cancelled to make room.
- If the Trio or subagent switch is off, the subagent tool is not offered, and a forced call is not run.

Phase approval is taken only from the user's main chat message. A subagent report or text a subagent wrote does not count as phase approval. The existing in-project phase files are not a security boundary; a process with project write access can change them.

## Phase 3: project learnings and measurements

### Data boundary

The Trio card has a separate learning and measurement switch. It is on by default; it does not run while the Trio master switch is off. When the user turns this switch off, learning and measurement collection stops without deleting records.

Data is kept only in the open project's `.barry/trio` directory. Global skill files, `AGENTS.md` and instructions in the user's account are not changed. No new training or embedding service is used.

Measurements include model calls, tool calls, duration, reported token usage and the run outcome. If the provider does not report a usage field, the field is stored as unknown; no zero or estimated cost is written. Subagent usage is stored separately. If a total is shown, the same usage is not counted twice. The chat's context meter shows the latest main model request; subagent tokens are not added to it.

Code change measurements can rely on the state of the existing git working tree before and after. They are named working tree differences; changes by other processes are not presented as the subagent's gain. Without a baseline no savings percentage or ponytail gain is calculated.

### Learning flow

After a successful verification the main agent can extract short learning suggestions, using the installed GSD learning skill if it is present. If it is not installed, it produces the same record format with the existing role instruction. The skill name is verified against the registry; a skill name that does not exist is not invented.

A suggestion consists of a short project rule, the related phase and the evidence reference it rests on. Raw chat transcripts, tool output, credentials and file contents are not copied into a learning record automatically. The text to be saved is shown to the user.

New suggestions stay pending. The user accepts or rejects them from the Trio card. Only accepted records are used as project suggestions in later work. A phase approval does not count as accepting a learning suggestion that was not shown to the user.

Suggestions can be a project rule or a workflow template. A workflow template is a short checklist tied to a task kind and a phase. It has at most eight steps; the total text limit is still 500 characters. A template is not used in later work until the user accepts it. Templates do not create new project files and do not run shell commands.

Project rules and workflow templates are selected by task kind and phase. They are added only to the main agent's prompt, in a segment bounded as data. The main agent can pass the relevant points into a subagent's task summary. The model is not asked to run commands automatically or to change permissions. At most three records, 1200 characters in total, are sent.

At most 100 run summaries and 100 learning records are kept. Each suggestion text is at most 500 characters. Duplicate suggestions are merged. A corrupt record or a write failure does not stop the chat; the error is visible and the existing file is not silently replaced with an empty one.

While Trio is off, no automatic learning extraction, metric writing or suggestion injection happens. While the learning switch is off, existing records are not deleted; no new suggestions or automatic context are added.

## Acceptance criteria

- With two fake providers assigned to different roles, a test shows the right model is called and history is not carried over.
- A subagent uses the real provider interface and the existing tool loop; adding role text alone does not count as implemented.
- A test shows that forced write, shell, MCP and subagent calls of a read-only role are blocked.
- User approval, cancellation, timeout, full Tasks capacity and the total call budget are tested.
- A subagent failure does not bring down the main turn. A user cancellation reaches a running subagent.
- Old config loading and role assignment save/load tests pass.
- Tests show learning records do not leave the project, pending records do not enter the prompt and accepted ones are selected within the budget.
- Corrupt record, concurrent write, unknown usage and duplicate suggestion tests pass.
- While Trio is off, the previous prompt and file side effects do not change.
- Workspace tests, fmt, warning-free clippy and the production frontend build pass. The new flow passes an independent review.

## Out of scope

A separate agent server, a multi-level agent tree, a new credential store per role, automatic global skill editing, model training and unmeasured cost savings claims are not added in these phases.
