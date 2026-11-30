# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- The preview build supplies two sessions with stored history and a scripted turn, so the transcript, tool cards, task chips and the context meter can be checked in a browser without the desktop app.
- The text tool round trip is covered end to end: a scripted provider answers with a fenced call, the call runs, and the next request carries the fenced result with the file's text while the answer itself no longer holds the block.
- A provider that refuses native tools can still run them through text: when the tool flag is off and a project is open, the system prompt lists the tools and the fenced call format, the agent strips each ``tool`` block out of the answer, runs the call, and feeds the results back as fenced 	ool_result blocks. A block that is not valid JSON never runs and comes back as a tool error instead of prompting for approval.
- A Tasks chip under the task list shows how many runs are going and opens them: id, tool or command name, state, size and a Stop button for a running one. It reads `tasks_list` when a turn ends or a session opens and stops through `task_stop`.
- The model can start a command in the background with `task_background`: it needs approval like any shell call, returns a task id that outlives the turn, and streams into the task registry, where `task_output` and `task_stop` reach it. The eight-task limit and the deadline still apply.
- A reply that failed or was cut off offers Try again, which resends the last prompt of that conversation with the files that went with it.
- An attachment that is too large or cannot be read now says so above the message box instead of disappearing without a word, and the notice clears on the next successful attachment or send.
- A finished answer has a Copy answer button that puts the whole reply on the clipboard.
- Attachments follow the draft: a file queued for one conversation stays with it when another session opens, and sending clears only that session's queue.
- The message box keeps a draft per conversation: switching to another session and back shows what was typed there, and sending clears only the draft of the session that sent it.
- Assistant text renders a small Markdown subset: paragraphs, bullet lists, fenced code blocks, inline code, bold and links. Only `http`, `https` and `mailto` links become anchors and they open with `rel=noopener noreferrer`; anything else, such as a `javascript:` link, stays plain text.
- The model can read the recent output of a task (	ask_output, with a tail size) and stop a running one (	ask_stop). Both only see tasks the same session started, neither needs approval, and an unknown or foreign id comes back as a tool error rather than an empty answer.
- The task list the model keeps is visible: a Tasks chip under the context meter shows how many items are done and opens the list, with the item in progress in bold and the finished ones struck through. It refreshes when a turn ends and when a session opens; it is not saved across a restart yet.
- The model gets a `todo_write` tool that replaces the task list of its session: at most 100 items, each name at most 500 characters, status pending, in progress or completed. `todos_list` returns that list for the window, a blank or over-long name is refused with a sentence, and deleting a session drops its list. The pinned panel and the Tasks chip that read it are not built yet.
- A task registry keeps the last eight tool runs of a session with the tool name, the state, the output capped at 64 KiB, and the reads and the stop through `tasks_list`, `task_output` and `task_stop`. Stopping a task cancels the command, deleting a session drops its tasks, and a task belongs to one session only.
- A command card with output carries a Jump to end button, so a long log can be read from where it stopped without dragging the scrollbar.
- The git and GitHub CLI tools stream their output into the tool card the way a shell command does, and a stop, a timeout or the deadline kills the whole process tree for them too.
- A shell command reports its output while it runs: stdout and stderr arrive as separate blocks in the tool card, the card shows the exit code and the duration, and the view keeps the last 500 lines of what the tool kept. Stop, a timeout or the deadline now kills the whole process tree instead of only the direct child. The tool context carries an output sink, and the supervisor caps each stream at one mebibyte and says when it cut the rest.
- A status bar under the transcript shows how many input tokens the last request sent and, when the model reports a context window, what share of it that is. 42% switches the meter to a notice, 80% to high and 95% to critical; cached input tokens count once, and a model that reports no window shows the token count without a percentage. The turn sends this through a `StreamFrame::Usage` frame carrying the last usage and the model's window.
- Rename a session in the rail and a project on the Projects screen. The name is trimmed, capped at 120 characters, and an empty name is refused. `session_rename` and `project_rename` are the two new commands.
- A conformance test runs one scripted answer through the Chat Completions, Responses, Anthropic and Gemini routes against a loopback server and asserts that each reports the same text deltas, tool use blocks, tool use stop reason and usage, and that every request body carries the tool declarations.
- A `tools` flag on every catalog model: true or false when the provider's own list, models.dev or a known family rule establishes it, and null when nothing does. A compatible provider's list is read from `supported_parameters`, `capabilities.tools` or `tool_call`; models.dev fills it from `tool_call`.
- Six more GitHub CLI tools: `gh_pr_checks`, `gh_pr_merge`, `gh_pr_review`, `gh_run_view`, `gh_release_list` and `gh_release_create`. Checks and release listing are read-only; merge, review and release creation need approval.
- Automatic dependency maintenance, off by default and switched on with the "Auto deps" box in the composer toolbar (`auto_update` in `settings.json`). At startup and every six hours, when a project is selected, the working tree is clean and the tree is a git repository, Barry runs the project's dependency update. If only lockfiles or manifests changed, it creates `barry/auto-deps-<minutes>`, commits, pushes to `origin` and opens a draft pull request through `gh`. Without `gh` the branch is pushed without a pull request. It never force-pushes, never merges and never commits when other files changed.
- GitHub CLI tools: `gh_status`, `gh_pr_list`, `gh_pr_view`, `gh_pr_create`, `gh_issue_list`, `gh_issue_create`, `gh_run_list` and `gh_repo_view`. They run the installed `gh`, which owns the sign-in; the app never reads a GitHub token. Creating a pull request or an issue needs approval; listing does not. Without `gh` the call fails with the install and `gh auth login` steps.
- Project checks: `project_check` runs the project's own fmt, lint, test, unused dependency or outdated dependency command, detected from `Cargo.toml`, `package.json`, `go.mod` or a Python manifest. `deps_update` updates dependencies on demand and needs approval.
- A shell setting: Auto, PowerShell 7, Windows PowerShell, Command Prompt or Bash. `run_shell` uses the chosen shell; Auto picks PowerShell 7 when it is installed, then Windows PowerShell, then Command Prompt on Windows and Bash elsewhere.
- Native git tools: `git_init`, `git_status`, `git_diff`, `git_log`, `git_add`, `git_commit`, `git_push`, `git_pull`, `git_fetch`, `git_checkout`, `git_stash` and `git_remote`. Each runs git directly with an argument list, in the project folder, without a shell, with the terminal prompt disabled and a 180 second timeout. Read-only calls run on their own; the rest show the exact command in the approval card.
- A write guard: `write_file` and `edit_file` check the result before saving. Unbalanced brackets in Rust, JavaScript, TypeScript, CSS, Go, Java, C, C++, C# and similar sources, or invalid JSON, refuse the write and leave the file as it was.
- Sessions have addresses: the window parses `/conversation/<id>`, `/projects` and `/settings`, the rail lists recent sessions with delete, and a reload lands in the same transcript.- `session_new`, `session_load`, `session_list`, `session_delete` and `session_set_project` commands. A session keeps the project it was opened in.
- The agent loop: a turn carries the project path and the seven built-in tools, runs approved tool calls, feeds results back to the model and stops at 50 iterations or 100 calls.
- `crates/bh-tools`: `read_file`, `write_file`, `edit_file`, `list_dir`, `glob`, `grep` and `run_shell`, one path guard that rejects anything outside the project root, a read-before-write rule, and diff previews.
- In-UI approvals: an approval card shows the command or the diff, with Allow, Allow for this session (shell only) and Deny, and `tool_decide` resolves it. `ask`, `allow` and `deny` permission modes are enforced.
- Attachments: paste, drop or pick an image or a text file in the composer. Images go to vision-capable models as `image` blocks; text files arrive wrapped in an `<attachment>` block.
- Tool calls and results render in the transcript, live and after a reload.
- Configurable providers: ready-made gateways (OpenRouter, OpenCode, OpenCode Go, OpenKodo on both its chat and its Anthropic endpoint, Groq, DeepSeek, Mistral, xAI, Together), two local servers (Ollama, LM Studio) and any endpoint you define yourself, as long as it speaks the OpenAI chat, OpenAI responses or Anthropic messages protocol.
- A provider definition can name a session header; the app fills it with an identifier generated once per conversation, which is what OpenCode Go requires before it routes a request.
- OpenCode is one provider again: its definition names the messages and responses endpoints as routes, and a request goes to the endpoint the model's own family needs. Open Code Go stays a separate provider.
- The model picker groups by provider instead of family, and each option names the model's family and context window.
- Switching a provider off is remembered, so a key in the environment no longer brings back a provider the user turned off.
- The model picker groups by family, so Claude, GPT, Gemini and the rest are separate groups, and it drops decision, embedding and media models that a chat window cannot use.
- A key in the environment is a key source, not a switch: a provider lists its models when the user switched it on, chose one of its models, or saved a key for it, so one `OPENCODE_API_KEY` no longer brings in both OpenCode and OpenCode Go. Settings shows such a key with the `environment` source.
- OpenCode Go routes its three API families like OpenCode does: messages to `go/anthropic`, responses and chat to `go/openai/v1`, and models no Go endpoint serves are left out.
- Each model in the list carries its provider's display name (`providerName`), whether its listed input and output prices are both zero (`free`) and an optional short `note`; OpenCode's free models note that they can answer `429` through an API key.
- Gateway reasoning streams into the reasoning pane: the gateways that report `reasoning_content` say so in their definition, so a thinking-heavy model shows its thought instead of an empty answer.
- Saving a key for a provider also switches that provider on, so its models appear without a second step.
- Per-model limits from the gateway's model list: the picker shows each context window and a turn uses the model's own output limit instead of a fixed default, and the reasoning levels the list names become the effort menu.
- Gateways that publish reasoning levels accept `reasoning_effort`, which the OpenCode and OpenKodo entries now send.
- `crates/bh-compat`: builds an adapter from a provider definition, lists that provider's models from its own endpoint, or returns the typed ids of a provider without a list endpoint, and refuses a stored key that belongs to another origin.
- Provider management in Settings: enable a provider, save or remove its key, add a provider of your own and delete one. The model picker groups its options by where the provider comes from.
- Model catalog: configurable providers list their models live; models.dev only fills in names and limits. The result is refreshed after ten minutes and starts over when the key or the address changes.
- `cargo xtask lint-secrets`, `cargo xtask selfcheck` and `cargo xtask smoke`; CI runs the offline self check.
- `providers_list`, `custom_provider_save`, `custom_provider_delete` and `provider_enable` commands, granted in the main window capability.
- `ModelInfo.stale`, the `models_refresh` and `provider_status` commands (status `ok`, `stale`, `needs_login`, `error` or `loading` with a message) and the `models-changed` event, emitted only when a background list refresh changes what a provider shows. The picker and Settings use them to show cached lists, provider states and retry. `ProviderStatus` names the provider (`providerName`).
- `%APPDATA%\BarryHarness\catalog-cache.json`: the last model list of each built-in account, read with a sign-in or an API key, and of each configurable provider, for up to seven days, keyed by a hashed account or key fingerprint and holding only model ids, names, families, efforts and limits.

### Changed

- Settings is split into four tabs (providers and accounts, instructions, appearance, data and about) and saves on its own: a change is written 600 ms after typing stops, the Save button is gone, and the data tab names where the files live. The tab strip follows the ARIA tabs pattern: ArrowLeft and ArrowRight cycle, Home and End jump, focus follows the selection, the inactive panels stay hidden, and the strip wraps at narrow widths.
- When the reader has scrolled up while a reply is still arriving, the button at the bottom says New output below instead of Jump to latest, so it is clear that text is being added out of view.
- Settings no longer repeats the provider, model id, Effort and tool permission controls that the composer owns; that group is now Instructions and holds the system prompt alone. One place changes each of those, and the sentence that said permissions would be enforced once tools land is gone with the duplicated control.
- The subagent feature is omitted on purpose, with the reasons written in `docs/design/chat.md`; nothing inactive or half wired ships for it. A gate report for the chat redesign lands in `docs/reports`.
- Task records are saved to `%APPDATA%\BarryHarness\tasks.json` when a run starts, ends or is stopped, and loaded at startup: a run that was going when the app closed shows as stopped, its record survives, and the next id does not collide with the saved ones. Output itself is not saved.
- The task list is saved to `%APPDATA%\BarryHarness\todos.json` and loaded at startup, so a restart keeps the plan of every session. Deleting a session drops its entry in the same file.
- A tool card whose call carried a command shows a Copy command button next to it, so the exact line can be run again without selecting text.
- A pending approval now sits under the tool card it belongs to in the finished transcript instead of in a separate block, and Escape denies it the way n does. While a turn is still running the approval stays in its own live block so a call that has not finished still shows it.
- Tool cards sit in the transcript where their call happened: text, card, text, card in block order, with a short summary line when a turn made more than one call. A call id reused in a later step keeps its own card, a result that arrives first still gets a card, and a failed result shows as failed. The turn now sends each tool call with the block index that carried it.
- A model the catalog marks as unable to call tools now says so under the controls and leaves the Permissions control switched off, instead of offering a setting that would do nothing.
- The chat screen leads with the message box: Send and Stop share the spot beside it, and the controls follow underneath in this order: attachment, model, Effort, Permissions, and a More disclosure holding Shell and Auto deps. The header gains a Sessions button that hides or shows the rail, and the context meter sits under the controls.
- OpenAI and OpenAI-compatible providers report `tools: true` for the model families known to take tool calls (gpt-4, gpt-5, gpt-3.5, chatgpt-4, o3, o4) and `false` for everything else, so the chat and responses routes now run the tool loop. Gemini and Cloud Code already carried the full arc.
- Antigravity goes through the same catalog registry as every other provider, so its models are saved to `catalog-cache.json` under one stable key, shown as stale after a restart, and `provider_status` carries its state: `ok` with the hub's models, or `error` with a sentence asking to start the hub.
- The Claude, ChatGPT, OpenAI and Gemini model lists come only from the signed-in account or the saved API key: Anthropic active models with paging, the ChatGPT Codex list filtered by visibility, OpenAI chat models without a shutdown date, Gemini models that generate content with paging, and the Cloud Code list for a Google sign-in. The models.dev catalog and the curated default lists are no longer shown in their place; models.dev only fills in names and limits and, for OpenAI and Gemini API keys, drops models it marks deprecated.
- A sign-in token is refreshed before it is used, once per provider even under concurrent calls; a passing outage keeps a token that has not expired, a refused refresh asks for a new sign-in, and a model list request or turn answered with 401 renews the sign-in once and retries. A 403 is a refusal, not an expired sign-in.
- Signing in and out replace the stored sign-in under the refresh lock, so a refresh in flight can no longer restore a signed-out or replaced account.
- A Claude sign-in stores the account uuid (or the organization uuid) from the token response as its account id.
- The account fingerprint of the catalog cache is salted per installation, and a sign-in without an account id is never cached on disk.
- The account model list no longer waits for models.dev; it uses the copy in hand or waits at most two seconds.
- When a revoked sign-in falls back to the saved API key, the provider status says so.
- A refused sign-in is remembered until a new sign-in or other stored tokens, so its refresh token is not posted again on every call and a saved API key keeps working; a renewal refused after a 401 counts the same way.
- One model list refresh per provider at a time, and `models-changed` only for a visible change, so the UI reloading on each event no longer multiplies the refreshes.
- Stored credentials for the model list and the token refresh are read on a blocking thread instead of an async worker.
- Configurable providers (OpenCode, OpenCode Go, OpenKodo, OpenRouter, Groq, DeepSeek, Mistral, xAI, Together, Ollama, LM Studio and your own providers with a list path) no longer fall back to a fixed model list. `bh_compat::list_models` returns an error for a failed request, a refused key (401 or 403), an unreadable answer or an empty list, and the catalog treats them like the account lists: a passing failure is retried with backoff, a refused key is not, the last successful list is saved in `catalog-cache.json` under a fingerprint of the provider, its address and its key and shown as stale, and without one the provider shows no models and says why, with a retry. A local server that is not running says so. A provider without a list path still lists the ids typed for it.
- `ProviderSpec.fallback_models` is now `static_models`, used only by a provider without a list endpoint; `settings.json` files with the old name still load. Saving a custom provider with a list path no longer keeps typed ids, and the Settings field says the ids are for a provider without a list path.

### Fixed

- Reopening a conversation showed its last answer as still generating and left its tool cards running. A turn loaded from history is now closed, each stored tool result is matched to the card that asked for it, and a message that held only a tool result no longer renders as an empty bubble.
- Compatible providers reported 	ools: false, so a gateway model such as glm, qwen or deepseek ran with no tools at all: it could not read a file, list a folder or write anything. A compatible endpoint now reports tools for any chat model, because both wire routes carry declarations and results; a native OpenAI model outside the known families still reports false, and Antigravity keeps its no-tools state because its hub refuses tool calls.
- A Gemini stream that carries an `error` object ends with that status and message, with secrets redacted, instead of a truncated-stream error that hides what the provider said.
- Starting a new chat no longer adds another empty session: an empty session for the same folder is opened instead, and a new id is made only once that session has a message.
- A link to a conversation that is no longer in the store shows a panel that says so, with a button to start a new one, instead of quietly creating a session and changing the address under the reader.
- The path guard rejects a `\\?\Volume{...}` root whose GUID is malformed, before anything touches the filesystem.
- A project is now bound to the open session when it is added, and a session without a project adopts the active project when it loads or when its next message is sent. The folder reaches the model in the system prompt instead of the model answering that it sees no project.
- The system prompt names the session's project on every turn, including providers that report no tool support (OpenAI, Gemini, the compatible gateways and Antigravity) and the "No tools" permission mode. Without tools only the project name is sent; the folder, which can contain the Windows account name, is sent only when tools are on. The name is clipped to 120 characters and the folder to 400. Before, the project line was only sent next to the tool guidance, so on those providers a new session could not say which project it was in. A session without a project says "No project is open for this session" and points to the Project bar; a project whose folder is gone is named as unreadable. Git branch and remote are not included: the branch changes as the model works and would break the prompt cache, and a remote URL can carry a token.
- The backend adopts the active project when a session is opened or its next turn starts, in one locked store step, instead of the frontend doing it with settings that may not have loaded yet.
- Choosing "No project" for a session is kept; the next load or turn no longer rebinds it to the active project.
- A session whose project was removed no longer moves to another project at the next turn. It runs without a project, and adding the same folder again restores the binding.
- Cancelling the folder dialog in Projects no longer rebinds the open session. Adding a folder that is already listed, in another spelling (trailing separator, letter case on Windows), selects the existing entry instead of adding a duplicate.
- A session is titled after its first message instead of staying "New session".
- The session list orders by the last change: each new session, message and project choice gets a change number, so a session changed in the same second as another still lists first. Older files without change numbers fall back to the order they were written in.
- A `sessions.db` or `settings.json` that cannot be read (not JSON, not UTF-8, or a read error other than a missing file) is renamed to `<name>.unreadable-<seconds>.json`, or copied there when the rename fails, instead of being replaced by an empty file on the next save. Saving settings checks this again before it writes; when the file can be neither read nor set aside, the save is refused and the file is left as it is. When `settings.json` could not be read at startup (for example while a sync or antivirus tool held it), Barry remembers that it is running on defaults: the next save reads the file again instead of writing, loads what it finds once the file is readable, and refuses the change with a message to make it again. This stops only the first save: the window keeps showing the defaults until Barry is restarted, so a second change made right after that message can still write them over the saved file. If you see the message, restart Barry before changing settings again.
- Switching to another session stops the turn that is still running in the one you leave, so its stream, approval card and "generating" state no longer leak into the next session. A load that finishes after you switched again, including back to the same session, is ignored, and sending waits until the open session has loaded, so a late load cannot replace a turn that already started.
- "Back to chat" in Projects returns to the open session instead of the most recent one, and redirects (an unknown or missing conversation address, the root address) replace the history entry, so Back no longer creates a new empty session each time.
- A toolbar change (model, effort, permissions, shell, Auto deps) that the backend refuses is rolled back in the toolbar and the reason is shown under it, instead of the toolbar showing a value the next turn does not use.
- Opening a session whose turn is still running keeps that turn instead of replacing its conversation, so the turn can still be stopped and its answer is kept.
- A symbolic link or junction to a local volume (`\\?\Volume{GUID}\`, as a folder mount point reads back) is treated as local, so a project on a mounted folder is no longer refused.
- While a conversation loads, the Send button is disabled and "Conversation is loading" is shown; the draft stays in the box.
- The path guard refuses network and device paths (`\\server\share`, `\\.\pipe`) before resolving them, and checks every symbolic link or junction on the way first: a link whose target is a network or device path, or a chain of more than eight links, is refused before it is followed. A tool call can no longer make Windows open a connection to another host by naming one or by going through a link to one.
- Sending no longer empties the message box before the turn is accepted. A refused send keeps the text and the button enabled, and choosing a project returns focus to the message box.
- The turn start is logged with the session, the project and the tool count, so a missing project shows up in `barry.log`.

### Removed

- The unused `new_chat` command, its permission and the window-to-session map behind it. The New chat menu item already opens the root route, which starts a conversation when the first message is sent.
- The fixed fallback model lists of the DeepSeek and Ollama presets.
- `ProviderInfo.hasKey`; `keySource` already says whether and where a key is found.
- The ChatGPT requests identify as Codex `0.172.0` (`codex_cli_rs/0.172.0`, the latest `openai/codex` release on 2026-11-24) instead of `0.20.0`, so the model list is not narrowed to models an old client may use.

## [0.1.0] - 2026-11-27

### Added

- Windows desktop app built with Tauri 2 and a Leptos frontend: streaming chat with visible reasoning, cancel, new chat, model picker, effort and system prompt settings, projects, chat history, system, light, dark and high-contrast themes, font scaling and screen reader announcements.
- Provider crates behind a shared `Provider` trait: Anthropic Messages API, OpenAI Responses API, Gemini API and the local Antigravity hub.
- Sign-in with OAuth 2.0 and PKCE for Claude, ChatGPT and Google accounts, a paste-code flow for Claude, automatic token refresh and credential storage in the Windows Credential Manager.
- API keys from the app settings or from `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` and `GEMINI_API_KEY`.
- `BH_GEMINI_CLIENT_SECRET` environment variable for the Google OAuth client secret, which is not embedded in the code.
- Anthropic prompt cache planning with a byte-stable request prefix and cache statistics.
- Retry with exponential backoff and jitter, `Retry-After` support, connect, first-event and idle timeouts, and https-only provider URLs except for loopback.
- `bh chat` command line for one-shot streaming chats with the Anthropic API.
- `cargo xtask check` and `cargo xtask lint-comments` repository gates, CI on Windows and a release workflow for tagged versions.

[Unreleased]: https://github.com/BarryAllen53/barry-harness/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.1.0
