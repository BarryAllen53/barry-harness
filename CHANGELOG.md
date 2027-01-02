# Changelog

The main changes in each version are listed below. For the latest download, visit [Releases](https://github.com/BarryAllen53/barry-harness/releases).

## Unreleased

### Changed

- Full Access no longer asks for permission at all, not even for risky commands, settings changes or plugin installs. Turning it on now shows a much stronger warning. Rules that block a tool and the sandbox still apply.

### Fixed

- Barry no longer goes back to an older request after finishing your latest one.
- Queued messages show whether they are unread or read. Once Barry reads one, it appears in the conversation where it was read and the reply continues below it, so you no longer need to send it again. A message queued just as the response ends is also read.
- Read aloud reads only the final answer instead of everything Barry wrote along the way. It picks an installed Microsoft voice for the language of the answer, and tells you when that language has no voice.
- Screen readers now say "Send message", "Stop generating" and "Queue message" as separate words.

## [1.0.0] - 2027-01-01

The first stable release of Barry Harness.

### Added

- **Work in several conversations at once.** Start a task, switch to another chat and pick up where you left off. The sidebar shows which chats are working, waiting for you or finished.
- **Remote access.** Use Barry from a browser on another device over HTTPS. Pair with a one-time QR code, choose a network adapter and sign out browsers individually. Sessions expire after 12 hours, or last 30 days with "Stay signed in". Works directly, behind a reverse proxy, through an HTTPS tunnel or SSH forwarding. Barry creates its own root and server certificates, and you can trust or remove the root with one click.
- **See what you spend.** The status bar shows the cost of the whole conversation, and clicking it shows what the last message cost. Prices come from your provider when it reports them (OpenRouter, Vercel AI Gateway), otherwise from the provider's own price list or a public one. Busy-hour pricing is included. Set a spending limit per conversation or per 24 hours; limits cover `barry exec`, `barry measure`, scheduled prompts, `/btw` and editor use too.
- **Git right in the app.** Commit, push, pull and open a pull request from the Workspace panel (never force-pushes). Browse the full history, search commit messages and inspect changes. Branch a conversation from any message, compare two models side by side with `/compare`, and use a cheaper model for simple questions.
- **Pictures, diagrams and media in replies.** Attached images, screenshots and tool-returned pictures show up in chat. Mermaid diagrams and math render. Audio and video players appear inline in the reply.
- **Files and data.** Read and edit Excel, Word, PDF, PowerPoint and Parquet files; draw charts and dependency diagrams; read MySQL/MariaDB, SQLite and PostgreSQL databases without changing data. Control Docker containers, run commands over SSH, work with Android devices, record the screen and read text from images.
- **Debugging help.** Step through JavaScript, TypeScript, Python, Go, Dart and compiled programs and inspect variables. Find the commit that broke something without touching files, profile slow functions and memory use, explain failed GitHub Actions runs, measure page load speed and uptime, resolve merge conflicts one by one and stage only some changes in a file.
- **A bigger toolbox.** More than 230 new built-in operations in 23 groups (code and security review, Git insights, bulk file edits, data and log processing, web and package checks, exact calculators) are offered as 123 grouped model tools, so Barry answers more questions directly and picks the right tool more often, in English and Turkish.
- **Smarter conversations.** Completed steps fold into one summary row, long code blocks start folded, and you can copy or quote messages, edit and resend your own message, jump between your messages with Alt+Up/Down and find text in a chat with Ctrl+F. Pin, archive, group, tag and sort chats, put them in folders, undo deletes, save reusable prompts, use `@` to pick project files, and keep unsent text after a restart.
- **Command palette and shortcuts.** Ctrl+Shift+P reaches every main action and conversation, F1 lists shortcuts, Focus mode hides everything but the chat, and the window title shows when Barry is busy or needs you.
- **Power features.** Connect or change MCP servers, agents, skills, slash commands, profiles and settings just by asking; Barry shows what will change first, and you can undo it. Install Claude Code plugins and skill packs after reviewing exactly what they run. Create your own agents and slash commands, add standing rules, and switch named settings profiles. Run one-off tasks with `barry exec`, start a local API with `barry serve`, and use Barry inside code editors through ACP (Agent Client Protocol).
- **Skills for every model.** Skills can be tailored per model, so each model gets the instructions written for it. Barry also reads `CLAUDE.md` and `GEMINI.md` alongside `AGENTS.md`.
- **Background and automation.** Keep Barry running in the tray or start it with Windows so scheduled prompts run without an open window. Trigger automations when a file or folder changes, and get phone notifications through ntfy.
- **Safety and privacy.** Mask API keys and private keys before anything leaves your computer, keep web tools off local and private networks (with an allow list), run commands in a restricted Windows token, write an audit log (`barry audit`), pause history saving with zero data retention, and sign in with organizational SSO. Permission modes cover Default, Custom, Full Access and No Tools.
- **Dictation rebuilt.** Faster dictation in 70 languages (including Turkish) with a ~40 MB download per language. Transcription uses your installed dictation languages, and the old Whisper setup keeps working. Remote dictation uses your browser's microphone.
- **More everyday wins:** accept or refuse file changes one by one, use an interactive terminal for installers and menus, generate short videos (with a cost prompt first), get hooks for more events, share a summary with `/share`, use new commands (`/goal`, `/batch`, `/fork`, `/architect`, `/context`, `/autocompact`, `/btw`, `/watch`, `/new`, `/compact`, `/settings`), export and import chats, open a statistics window, edit the task list while Barry works, set per-project models and permissions, and format files automatically after edits.

### Improved

- Settings has a new layout with grouped navigation, a sticky section header and card sections, plus simpler controls on small screens. Light and dark themes now use locally bundled Radix Slate and Teal colors.
- Context details start collapsed and now count the whole conversation's tokens, including helper agents and summaries. Context compaction is configurable, retries once when a request is too long, and updates an existing summary instead of starting over. Tool output compression shrinks long command results locally with six presets and keeps the original text searchable.
- Small screens open straight into the conversation, with navigation in the top bar. Chat stays visible when panels open or the window is short; long project names wrap, and project actions stay on one line.
- Tool output is easier to read and more reliable: long results keep their beginning and end, failed commands report real exit codes, and error messages suggest fixes.
- The professional coding standard finishes the whole request in one turn, waits for builds and tests, checks that nothing asked for is left open, and adds rules for design, data safety and testing.
- Barry now opens websites in a real browser, uses your skills, MCP servers and plugins when they fit, and understands what each MCP tool does.
- Long replies continue automatically at the model's output limit, and Barry recovers from common model mistakes such as wrong tool or field names, numbers sent as text and near-miss edits.
- Vercel AI Gateway support, per-model reasoning levels, real context windows, images in tool results, faster prompt caching, and better error handling across providers.

### Fixed

- Interrupted responses and storage errors are now reported, background tasks stop when a chat closes, long command output keeps its last lines, and remote access no longer serves files outside the app folder and locks out sessions when access is revoked.
- Rewinding a conversation now undoes file changes made by commands too (ignored files and files over 10 MB are not covered).
- History is stored in a real database, a second Barry launch brings the running window to front, project checks work in subfolders and for Dart/Flutter, file search follows `.gitignore`, and background task output stays in sync.
- Fixed MCP server reconnection, paging through MCP resources and prompts, notebooks, patches with mixed line endings, and pages in encodings such as Windows-1254.

## [0.9.0] - 2026-12-21

See [Tool workflows and new commands](docs/tool-workflows.md) for setup instructions and required inputs.

### Added

- Keep the PowerShell panel collapsed until you open it manually with the new appearance setting. Command output and the Changes tab continue to update in the background.
- Rank source declarations with local embeddings and keyword overlap. Set BARRY_EMBED_MODEL to a model served by the local embedding endpoint.
- Apply reviewed language server edits across files and edit, insert or move declarations by symbol. Preview changes with dry_run.
- Save and inspect checkpoints and restore one text file using the digest from the preview.
- Bind a child agent to a linked checkout, reuse it on continuation and set a time limit.
- Discover, filter and repeat project tests, compare elapsed times, detect changing outcomes and request coverage from supported runners.
- List Windows processes and measure CPU, working set, private memory, threads and handles.
- Capture browser viewports, compare web sources, extract links and PDF pages, and restrict search queries by domain.
- Edit images with reference files and optional PNG masks on supported providers. Generated files use new paths.
- Play local audio, transcribe recordings locally and record Windows playback to WAV with explicit approval.
- Trace keyboard focus, inspect live regions and read visible speech viewer text with approval.
- Inspect browser accessibility trees and heap usage, set mobile or desktop viewport dimensions and clear overrides.
- Run synchronous JavaScript in Code Mode with a 32 MiB runtime limit, a two-minute deadline and up to 32 permission-checked tool calls. Batch up to eight independent reads at once.
- Map source declarations, likely entry points, dependencies and transitive impact from project symbols. The map respects project exclusions and reports partial scans.
- Query workspace symbols, parameter signatures, diagnostics, code actions, call and type hierarchies and language server capabilities. Preview rename and formatting edits.
- Create linked Git worktrees, compare tracked changes, fast-forward completed branches and remove clean checkouts while preserving their branches.
- List and monitor background tasks without consuming their output. List active child agents, retrieve their reports and request cancellation.
- Search saved conversations within the current project and read message excerpts. Search memory and update or remove unique passages.
- Search several web queries together, filter fetched text and continue reading at a character offset.
- Address attached browser tabs by ID, open, focus, reload or close them, navigate history, inspect visible controls and resource timings, and wait for, hover over, scroll to or send keys to a selected element.
- Inspect keyboard focus and locate unnamed focusable Windows controls.
- Analyze audio levels and silence, compare recordings, normalize, trim and convert audio, and resize, crop, compare and convert still images using FFmpeg. Media exports require a new destination.
- Compile NVGT and BGT scripts, run games, bundle NVGT assets and search locally extracted NVGT help.
- Installed skills, plugins and Browse MCP are visible by default. The extension view refreshes their status automatically.
- ChatGPT now shows five-hour and weekly Codex usage and reset times in context details when available.
- Switch ChatGPT workspaces through browser sign-in from account settings. This updates the shared Codex session.
- The ChatGPT picker includes hidden chat models reported by Codex, labeled as hidden. Availability depends on your workspace.

### Changed

- Retry transient language server content changes on navigation queries within the original deadline.
- Scope tool discovery to the current run. Large native tool catalogs load selected families on demand.
- Validate patches and text edits without writing files. Optionally require the original SHA-256 digest for individual and multi-edit operations.
- Reject ambiguous attached tab selection and require an explicit tab ID before closing a tab.
- Save memory changes atomically and enforce the Windows control scan limit across sibling elements.

### Fixed

- Tool calls now follow the fallback model's capabilities and retain images across retries. Text-based calls require a closed `tool run` fence, use distinct IDs and get one correction attempt for malformed batches.
- Continuing a delegated task now reaches the original agent. Completed parallel results survive cancellation, waits return unread output immediately, and sleep responds to cancellation.
- File edits handle mixed line endings. Writes and notebook changes use staged replacements and check for stale content. Patches respect anchors, insertion order and end-of-file matches, and attempt rollback if a file cannot be installed.
- Browser pages and screenshot coordinates are isolated by conversation. Desktop typing verifies focus before sending input.
- Batch reads report an error when no files could be read. Diagnostics filter failed checks by the requested path.

- File writes and edits now accept nested JavaScript and TypeScript template literals, including interpolations inside expressions, while still rejecting unbalanced delimiters.
- Large file reads now page within the tool output limit. Follow-up reads can retrieve lines omitted from earlier results, including batched reads.
- Reusing a conversation summary or trimming the same history no longer clears current file reads. Rewinding or deleting a session clears stale read and context data. Read tracking and file locks now have bounded memory use.
- Switching to a fallback model now refreshes cache settings and token estimates. Compatible endpoints retain their cache capabilities, and provider-managed caches no longer advertise client-controlled keys.
- Cache usage reports now include writes missing from partial lifetime breakdowns, keeping input totals and hit rates accurate.

- Deleting a session releases its persistent shells. Cancellation and timeouts now cover waiting for a shell and sending a command.
- Shell output stays bounded even without line breaks. Final text and error output stay with the right command, and truncation reports account for UTF-8 boundaries.
- Creating a chat reuses an empty conversation atomically without copying the entire message history. Late list responses no longer undo recent changes in the sidebar.
- Markdown exports reserve a unique filename before writing and handle Windows device names.
- Changing an MCP server configuration or project clears its old connection cooldown.
- Images keep their original positions in multi-turn conversations sent through the CLI.
- GitHub links encode special characters in branch names.
- Catalog diagnostics omit raw request errors. Dependency checks now test updates against the latest main branch.
- Fixed ChatGPT getting stuck on “Checking Codex” when the installed Codex CLI no longer recognizes a feature flag. Failed checks now show the error and a “Check again” button.

## [0.8.0] - 2026-12-20

### Added

- Write diagnostics in the background, group repeated warnings, and search all retained logs for recent problems. New installations use Normal logging and keep three archives by default.
- Combine model request timings in one diagnostic entry and mask recognized credentials before writing logs. Tool details are optional.

- Show how many input tokens were reused or written during an agent run and explain when changes to instructions, tools, models, or history interrupt prompt reuse.
- Reuse completed local sessions and send only new input when the previous conversation matches. Hosted response storage is a separate opt-in setting.
- Apply cache settings by provider, protocol, and model across the built-in presets. Supported models can opt into longer retention of up to 12 or 24 hours.
- Optionally refresh a five-minute cache once during a long tool operation. Refreshes can incur additional input charges and are disabled by default.


## [0.7.0] - 2026-12-11

### Fixed

- Providers that are simply not signed in, such as Codex or Claude Code, are no longer written to the log as warnings at every start. They are logged only at the debug level.
- Changing a setting no longer fails with "Barry Harness could not reach its backend". The log, slash command, rewind, fork and export commands were missing from the window's permissions, so every call to them was refused. A test now checks that every command has a permission.
- A reply no longer stops dead after a background task such as a build. Barry now tells the model to carry on with its work when a task finishes instead of only reporting the result, and automatic continuation allows 25 background wake-ups instead of 4. If the limit is reached, a visible notice appears in the chat.
- With the Claude provider, the context details now show the real model (for example `claude-sonnet-5-5` instead of `sonnet`) and the real context window, which was wrongly fixed at 200,000 tokens. They also show how much of your 5-hour and weekly Claude limits is used and when each one resets. These two rows appear only for Claude.
- Claude can now read screenshots and other images. They are passed to Claude Code instead of being dropped.

- CI no longer fails on `cargo deny`: `serde_json` is updated to 1.0.157, which fixes RUSTSEC-2026-0649 and RUSTSEC-2026-0650.

### Changed

- Adding an API key is now easier to find. Every service, such as Refuseless or OpenRouter, has its own entry in Settings > Providers with a badge that shows whether a key is saved, a clearly labelled API key box and a link to the service's website. To add a service that isn't listed, you now only need its name, address and key. Barry creates the ID itself, and the technical options are under "Advanced settings".
- Barry now spends far fewer tokens. A single tool result is capped at 24 KB (the head and tail are kept, with a note saying how much was omitted), so a huge `tree`, a skill, an MCP result or a failed web page can no longer add tens of thousands of tokens that are then resent on every step. Results of `tree`, `read_many_files`, `web_fetch` and `web_search` from earlier turns are now shrunk to a short stub like file reads already were, and identical repeats are not sent twice.
- When a tool result is cut at the 24 KB limit, the full output is now saved to `%APPDATA%\BarryHarness\tool-output` (kept for 7 days) and the note tells the model where to read the rest, instead of losing it.
- Tool definitions sent with every request are smaller: parameter descriptions that only restate the parameter name are dropped, while those with defaults, limits or examples are kept.
- The debug log now records the size of every request by category (system prompt, tool definitions, messages and tool results), so you can see where tokens go.
- The Settings screen is reorganized. The Providers tab has a separate expandable menu for Claude, ChatGPT, Anthropic API, OpenAI API, Google and More providers, with each provider's sign-in and API key inside its own menu. Instructions now holds only instructions and context. New tabs: Tools and safety (tool rules, hooks, web search, administrator shell), Memory and cache (memory, fallback models, prompt cache) and Agents (Trio). Extensions keeps MCP servers, instruction files, skills and plugins.

### Added

- Refuseless is now available as a provider. Add your API key in Settings, under Providers, to use its models. Each model shows only the reasoning levels it supports, and Barry knows which ones can read images.
- Professional coding standard, in Settings > Instructions. When it is on, every provider (Claude, ChatGPT, Gemini, the API providers and the rest) and every helper agent follows one strict set of coding rules: finished code only with no comments, placeholders or drafts, careful error handling and security, tests for every change, no leftovers, and a run of the build and tests before reporting back. Your project's own rules still come first. It is off by default.
- Branch picker next to "Project for this session". When the chosen project is a Git repository, a Branch list appears and switching it checks out that local branch for the project. If uncommitted changes block the switch, Barry shows a warning and stays on the current branch.
- ChatGPT now works through Codex on your computer. Sign in with a code from Settings > ChatGPT, and your own ChatGPT plan is used. If Codex is not installed, Settings shows an Install Codex button instead. The model list comes from Codex, and chat, tools and approvals all stay inside Barry.
- Claude now works through Claude Code on your computer. Sign in to Claude from Settings > Claude, and your own Claude plan is used. If Claude Code is not installed, Settings shows an Install Claude Code button instead of a sign-in button. The model list comes from Claude Code, and chat, tools and approvals all stay inside Barry.
- A built-in `barry-harness` skill teaches the agent where skills, plugins, MCP servers, `AGENTS.md`, project memory and project checks live and how to create them, including that global skills sit outside the project and need `run_shell` to write.
- Your own slash commands. A markdown file in `.barry/commands` (this project) or `%APPDATA%\BarryHarness\commands` (every project) becomes a `/command` in the message box, with `$ARGUMENTS` and `$1` to `$9` for what you type after it. Typing `/` lists the commands, and Tab completes the first one.
- `/review` reviews your uncommitted changes, a commit (`/review commit <id>`) or a branch (`/review branch <base>`) without changing any file, and `/init` creates or improves the `AGENTS.md` of the project.
- `/rewind` goes back to an earlier message. You can rewind the conversation, the files, or both. Barry keeps the original of a file before the first write, edit, patch or notebook change of each message. Changes made by shell commands are not tracked, and kept copies are removed after 30 days.
- `/fork` continues from the current conversation in a new one, and `/export` saves the conversation as a Markdown file in your Downloads folder.
- Hooks. `%APPDATA%\BarryHarness\hooks.json` can run your own commands before a tool runs, after it ran, when you send a message and when a response ends. A hook receives the event as JSON, and exit code 2 or a `block` answer stops the action and tells you why. Hooks from a project's `.barry\hooks.json` only run when `trustProjectHooks` is true in your own file.
- A `.barryignore` file in the project folder, written like `.gitignore`, keeps files away from Barry. They cannot be read and they do not appear in `grep`, `glob`, `list_dir`, `tree` or `codebase_search`.
- Fallback models in Settings. When the chosen model is rate limited, over its quota, overloaded or unreachable before it answers, Barry continues the same turn with the next model on your list.
- A much fuller log. Every line now says where it came from, and the lines of one message turn carry the session, provider and model. Each turn ends with a summary of how it finished, how many model and tool calls it made, how long it took and how many tokens it used. Every failed tool call names the tool and what it worked on. Every failure is explained in plain words with a way to fix it, next to the provider's own error text. A crash of any part of Barry, in the app or in the window, is written with its place in the code. Errors from the window itself, such as a failed action or a script error, now reach the same file. Keys, tokens and passwords are hidden, and file contents are never written.
- A Logs tab in Settings. Choose the detail level (only errors, errors and warnings, normal, detailed or everything), whether tool calls and window errors are recorded, how big one log file may grow and how many older files are kept. The tab also opens the log folder, deletes older log files and lists the most recent problems, newest first. Changes apply at once.
- Barry can remember things about you across projects, not only about one project. Notes start with a tag (`[user]`, `[feedback]`, `[project]` or `[reference]`), and a new Settings switch turns the automatic saving off.

### Removed

- The old Claude sign-in that identified itself as Claude Code is gone, and any sign-in saved by it is removed when Barry starts. The Anthropic API key option stays.
- The old ChatGPT sign-in that identified itself as Codex is gone, and any sign-in saved by it is removed when Barry starts. The OpenAI API key option stays.

### Changed

- `project_check` overrides in `.barry/checks.json` can also name the folder to run in, and a Python project with no tests found now points you to the override.
- The reviewer helper can now run commands, so it can run your tests itself.
- MCP servers declared by a plugin inside a project folder no longer start on their own, because opening a downloaded project must not run its commands. Add the server in Settings, or install the plugin globally, to run it.
- The approval for installing a plugin now shows the address or folder, and only https, http, ssh and git addresses are accepted.
- The built-in browser opens only http and https addresses and refuses link-local and cloud metadata addresses. `web_fetch` checks every redirect and every address a name resolves to, not only the first one.
- Tool arguments sent as text or as decimals, such as `"true"`, `"50"` or `5.0`, are understood instead of being ignored.
- A tool rule can start with `?` to always ask first, even when tools are allowed, and a rule pattern accepts `*` and `?` anywhere instead of only at the end. An ask rule beats an allow rule, and a deny rule still beats both.

### Fixed

- Commands run through `run_shell` keep Turkish and other non-English letters in the command itself, in file names, in commit messages and in the output. A failing command now reports its real exit code, and a command with a syntax error fails cleanly instead of leaving the shell stuck.
- Valid code is no longer refused when a write is checked: a `/**` comment containing `src/**`, a JavaScript regular expression such as `/[^/]+$/`, C `#if` and `#else` branches and a macro glued to a string no longer look like unbalanced brackets.
- `apply_patch` asks for the same read-before-edit check as the other edit tools, checks the syntax before it writes and keeps CRLF line endings.
- The Stop button now interrupts `task_wait` and the Node.js `execute` tool, and `execute` handles long scripts and long output.
- The token counter in the chat no longer drops to zero when you send the next message. It keeps the last count until the new reply reports its own.
- The input token count now includes cached tokens, so it matches the cache figures shown next to it.
- Long chats are no longer summarised too early. Barry now remembers how many tokens the last reply reported instead of guessing again at the start of each message.
- Messages that change the task type no longer throw away the cached system prompt and tools. The text that depends on your latest message now sits at the end of the prompt, so the stable part can be reused.
- `project_check`, `deps_update` and the language servers start on Windows when their program is a `.cmd` file such as `npm`, `npx` or `gradle`.
- When your message could not be saved, the real reason is shown instead of a generic internal error.
- `git` shows file names with non-English letters as they are, and `git_checkout` can switch to a branch that exists only on `origin`.
- `memory_write` refuses an unknown mode instead of wiping the memory file, and tasks with the same title get separate ids in the tracker.
- `web_search` no longer treats a results page that mentions the word anomaly as a bot check, and decodes `&amp;` and numeric entities correctly.
- `view_media` accepts more MP4 files and AAC audio, and the language server tools handle paths with non-English letters.
- `computer_type` no longer types into the focused window when the control you named is missing, `computer_wait` honours the name you give it, and coordinate clicks work on controls without their own window.
- Skills with non-English names are listed instead of being skipped, a skill description written over several lines is read in full, and the `skill` tool also finds a skill when the name is typed with different capitals or spaces.
- MCP servers that ping Barry or send requests with text ids get an answer, and several servers start at the same time.
- `list_mcp_resources` and `read_mcp_resource` follow the permission mode and your tool rules.
- Files Barry has already read stay known across turns, so an edit no longer asks for a second read unless the file really changed.
- `memory_read` and the memory shown at the start of a session come from the same file, and an empty memory now says that project instructions are loaded separately.
- Shell commands written for bash, such as `if [ ... ]; then ... fi`, run in bash when it is installed instead of failing in PowerShell.
- `graphify` queries find the project graph even when the shell is in a subfolder.
- Choosing Claude now sticks. The choice used to switch back to Anthropic every time Barry started, and an older saved Claude choice is moved to the new Claude connection, so the model name and the effort picker show up again.
- The log no longer grows without limit. It rolls over at 5 MB by default and keeps five older files.
- A Claude model that offers no effort levels, such as Haiku 4.5, no longer shows a made-up list of them.

## [0.6.0] - 2026-12-05

### Added

- Windows notifications tell you when a reply is ready, when a question is waiting for an answer and when a turn fails, including the first line of the answer. They stay quiet while the Barry window is in front, and Settings > Notifications controls each case, the sound and how much text the notification shows.
- A background command now wakes the session when it finishes. Barry writes a one-line description of what the command does, the Tasks panel shows that line with the command and how long it has been running, and the reply can end as soon as the command starts. When the command lands, Barry picks the work back up with its exit state and the last part of its output, up to four times in a row without a message from you.
- Settings > Extensions offers Bing as a search provider; the default asks DuckDuckGo first and falls back to Bing.
- Barry now writes in a natural, human voice by default. Replies, summaries, commit messages and release notes use plain language, match the language you write in, and skip filler and stock phrases. Code and commands are never changed. You can turn this off in Settings, under Instructions.
- A new Keep replies simple setting makes Barry lead with the result and leave out debugging steps, logs and technical detail unless you ask for them. Problems and risks are still reported. It is off by default.
- Queued messages can be steered into the running response from the queue list, and text queues are offered to the agent at its next safe step automatically.
- While a question is waiting for an answer, including a subagent question below its Stop button, only the question input is shown; the main composer returns after the question is answered or dismissed.
- Prompt caching across providers. Anthropic gets cache breakpoints on the tools, the stable system prefix and the conversation anchor and tail, with one-hour retention for the stable prefix when enabled. OpenAI requests carry a stable, opaque `prompt_cache_key` per conversation so related requests keep hitting the same cache shard; compatible endpoints do not receive the field. Gemini keeps using its automatic prefix cache.
- Settings > Extensions has a Prompt cache group to turn caching off or to drop the one-hour retention for short sessions.
- The Context panel and the session details now show a Cache hit rate row next to the cache read and write tokens.
- `web_search` searches the web through DuckDuckGo without an API key, or through a local SearXNG endpoint, with its own Settings > Extensions group.
- Files can be read as PDFs with `read_document`; `read_many_files`, `tree`, `codebase_search`, `memory_read`, `memory_write`, `current_time`, `sleep`, `tool_search` and `get_context_remaining` cover the rest of the loop.
- A built-in headless browser reads JavaScript pages and can click, fill and evaluate: `browser_open`, `browser_read`, `browser_click`, `browser_fill`, `browser_evaluate`.
- Windows desktop control through UI Automation: `computer_windows`, `computer_read`, `computer_click`, `computer_type`, `computer_key`, `computer_focus`, `computer_scroll`, `computer_wait`. Controls are found by accessible name or automation id instead of raw coordinates.
- Language server tools find definitions, references and hover types through the installed rust-analyzer, typescript-language-server, pyright, gopls or clangd.
- A durable task tracker (`tracker_read`, `tracker_write`, `tracker_update`) keeps tasks and notes in `.barry/tracker.json` across turns and restarts.
- `enter_plan_mode` switches the conversation to plan mode from the next turn, and `request_permissions` asks once for a set of tools instead of stopping at every approval card.
- `plugin_list` and `plugin_install` show installed plugins and install one from a git URL or a local folder.
- `delegate_continue` continues a finished child agent with its conversation and tool results kept.
- `generate_image` creates a picture with the configured OpenAI or Gemini image model after an approval card and saves it inside the project.
- `execute` runs a standalone JavaScript program with Node.js in the project folder, with a timeout and output cap.
- `grep` and `glob` accept `case_sensitive`, `context_lines`, `limit`, `include_hidden` and `respect_git_ignore`.
- A built-in `computer-use` skill is installed by default and its full text is loaded into the system prompt at the start of every Windows session. It covers coordinate mapping, real clicks, foreground checks, Chromium accessibility limits and CDP.
- Durable memory is loaded into the system prompt at the start of a turn, and the agent is told to save useful preferences, decisions and environment facts with `memory_write` without waiting to be asked.
- `browser_attach` drives a Chrome or Edge started with `--remote-debugging-port=9222`, which is the reliable path for web pages whose UI Automation tree is empty.
- Screenshots now report the exact scale from the sent image to the screen, and `computer_click` accepts pixels in that image space by default instead of silently mixing them with screen pixels.
- `computer_click` uses real `SendInput` mouse events, checks the pointer position before pressing, and reports a blocked click instead of a false success. `computer_focus` uses SetForegroundWindow and reports when Windows refuses.
- The built-in browser now keeps one page open, so `browser_read`, `browser_click`, `browser_fill` and `browser_evaluate` continue on the same page and keep its state instead of relaunching Chrome. Navigation stops after 15 seconds and a whole browser call after 60 seconds, so a page that never finishes loading returns an error instead of hanging the agent.
- `computer_click` refuses image coordinates when there is no screen screenshot, or when the point is outside it, instead of silently clicking the wrong place. Window screenshots say that their pixels are not mapped.
- `read_document` keeps PDF lines readable, refuses a crashing PDF with a clear error, and plugin installs refuse symlinks, stop a hung git clone after 120 seconds and cap local folders at 2000 files or 64 MB.
- Project memory stops at 64,000 characters and append no longer adds a blank line to a new file.
- Every process Barry starts stays hidden on Windows: the Node.js `execute` runner, language servers, git and git clone, plugin installs, MCP servers, tool hooks and shell commands no longer flash a console or terminal window.
- The Node.js `execute` runner also sets `windowsHide` on every `child_process` call it starts, so a script that spawns npm, git or another console program does not pop a window either.
- OpenAI cache writes are now read from `cache_write_tokens` and its 30-minute and 12-hour split, subtracted from the uncached input, and shown in the cache row instead of being reported as zero. Cache hit rate still uses the full input as the denominator, matching the provider formula.
- Anthropic cache planning uses the documented minimum prefix for each model (512, 1024, 2048 or 4096 tokens) and replaces an unreachable conversation anchor with a midpoint breakpoint when more than 18 blocks separate it from the new tail.
- Compatible gateways that report DeepSeek-style `prompt_cache_hit_tokens` or Anthropic-style `cache_read_input_tokens` and `cache_creation_input_tokens` now show their cache reads and writes instead of a permanent zero.
- Trimming older tool output from the context now also clears the read-cache ranges for that conversation, so a later `read_file` returns the file again instead of saying the earlier output is still current when it was removed.
- `project_check` now handles Gradle and Android projects through the project wrapper: `test` runs `gradlew test` and `lint` runs `gradlew lint`. Formatter and unused-dependency checks report that no Gradle task is configured.
- The OpenAI tool-result image note now says the picture is attached in the next user message, so the model does not treat it as an unreadable placeholder.
- Settings > Prompt cache has a "Send cache hints to compatible endpoints" switch, off by default. When on, Anthropic-compatible gateways receive cache breakpoints and OpenAI-compatible gateways receive the stable prompt cache key. Endpoints that reject unknown fields return a 400, so the switch stays off unless the gateway is known to forward cache hints.

### Changed

- Web search asks DuckDuckGo the way a browser does, and when it answers with a bot check, Bing answers instead. The result line names the engine that answered.
- `task_background` takes an optional description and tells the model the reply can end right after the call instead of waiting for the command.
- Older successful tool results are kept whole up to 8 KB, and a read that was trimmed can be fetched again instead of returning a stale range note.
- `run_shell` now uses a 300 second default timeout, keeps its last working directory across a timeout, and retains a timed-out task record until its output is read.
- Background commands run from a temporary script, so quotes, backslashes and Windows paths are no longer rewritten by shell escaping.
- Shell file reads, text searches and name-only listings are refused consistently; listings that need sizes or timestamps still work.
- `task_output` and `task_wait` return only output added since the previous read, with `full=true` for a trailing snapshot.
- `project_check` supports NVGT runners and a `.barry/checks.json` override for any project.
- `graphify` commands through `run_shell` honour their `--budget` for JSON output, and automatic graph context is truncated into valid JSON.
- Tool descriptions now name their real limits, defaults, required arguments and side effects. This covers file reads and searches, shell timeouts and working directories, screenshots, background tasks, git and GitHub actions, project checks, MCP resources, subagent delegation, learning records and agent messages.
- Shell commands now run in one persistent shell per conversation, so variables, functions and the working directory survive between calls and no new shell starts for every command.
- File searches skip common generated folders, `diagnostics` uses the faster cargo check for Rust, transient tool records are no longer written to disk, and already-normalized pictures are not decoded again on later turns.
- `task_wait` wakes on new task output or on exit, and its description says so.
- Provider requests now retry a lost connection with exponential backoff: gaps start at 2 seconds and grow to 10 seconds over 10 retries, an unresolved network path keeps retrying for up to an hour with a 30-second cap, timeouts are limited to 3 retries, and a provider `retry-after` is honoured up to 15 minutes.
- The agent message tool documents its accepted targets (`parent`, `session`, `run:<id>` and `session:<id>`).
- `AGENTS.md` files are read from the project root first, then subfolders, and only then the global configuration file.
- Context compaction starts with a 15 percent buffer (at least 16k tokens), keeps about 15k tokens of recent conversation, and summarizes from the full conversation so the provider cache prefix can be reused.
- The commit self check now runs `cargo machete` and `cargo deny`, so unused dependencies and license problems fail CI instead of the tools being installed and skipped.
- The built-in browser uses `chromiumoxide`; the previous `headless_chrome` build dependency pulled in GPL-3.0 code that the license gate rejects.
- The version is now 0.6.0.

### Fixed

- A reply that is still being written no longer counts as finished. Sending another message is queued for the running reply instead of being refused, the Stop button stays available, and a finished background command waits for the reply to end instead of starting a second one.
- Administrator mode detects the Windows `sudo` that ships with the system but is switched off, so commands run with normal rights instead of failing with an access error.
- `web_search` no longer answers "No web results found" when an engine actually refused the request; it names what each engine did and only says there are no results when a page really had none.
- A search page that comes back in a shape Barry cannot read is now reported as an unreadable result page instead of "no results found".
- A background command that finishes while a reply is still being written now waits for that reply to end and then wakes the session, instead of being dropped.
- A background command that could not be started no longer wakes the session with its own error, because the error was already shown in the reply.
- A queued message that starts its own reply no longer shows "The response stream was interrupted": when a reply cannot start, the reason is now the message you see.
- A stopped background command no longer wakes the session.
- `read_file` says when a path was not found and shows the absolute path it tried.
- `grep` says where it searched and how many binary or oversized files it skipped.
- `multi_edit` rejects unknown arguments and reports malformed edit items clearly.
- A file written by Barry is fresh for the next write, and a stale write names the last read or write and the size change.
- PowerShell `cd` also updates the .NET current directory, so `[IO.File]` reads the right file.
- `read_external` reads an approved local file outside the project without copying it in.
- The router treats conversion and migration requests as feature work instead of documentation changes.
- `git` tools explain that a folder is not a repository instead of returning a raw exit 128.
- The steer hint and button no longer stay active after a response ends, and a failed or interrupted stream clears the generating state.
- Pictures sent to a model are checked against their real content, not their file extension, so a text file named `.png` now raises a clear tool error instead of a provider `UnsupportedImageFormat` failure halfway through a turn.
- Every outgoing picture is fitted to the provider limits: it is decoded, resized to at most 2000 pixels on the longest edge and re-encoded as PNG or JPEG. GIF and WebP files are converted to those formats, and pictures already stored in a conversation are repaired before the next request.
- Vision support now follows the model list instead of being guessed, so image attachments and tool pictures work on every vision-capable model across OpenAI, Anthropic, Gemini and compatible gateways. A model that cannot see pictures receives a short note instead of an image it rejects.
- Gemini receives tool result pictures inside the function response, as its API expects.
- `task_wait` now returns as soon as a background task writes new output or exits, instead of sleeping until its timeout even when output is already available.
- The project chosen for a conversation is saved as the active project, so a new chat and the next launch keep it instead of falling back to the first project.
- Files attached to a message are saved with the message, stay available on later turns and after a restart, and appear in the sent message instead of only in the composer.
- Pasting a file that only appears as a clipboard file entry now attaches it, and video, audio and other binary files are saved under the project's `.barry/attachments` folder so `view_media` can open them.
- `view_media` also opens audio files and names nearby files when the requested path does not exist, including a note for files pasted into the chat.
- Screenshots are written to the system temporary folder and removed when the turn finishes.

### Removed

- The separate `bh` command-line client is gone. Barry is the desktop app only, and the release archive no longer carries a second executable.

## [0.5.0] - 2026-12-04

### Added

- A token rate indicator next to the context bar shows tokens per second while a reply is streaming and the average for the turn once it finishes.
- Messages can be queued while a reply is running. The send button becomes Queue, queued messages can be edited or removed before they are read, and each one starts the next turn automatically.
- An optional administrator mode runs shell commands through the system elevation helper (gsudo or sudo). It is off by default.
- The assistant can ask one or more questions with single or multiple choices or a free-form answer. The card steps through the questions, supports Back and Skip, Select all for multiple choice, and the Next button becomes Send once every question is visited.
- Pending questions and the last token usage are kept when a conversation is closed or the app is restarted.
- The status bar and the Session and Activity panels show the provider's real usage: message counts, context limit, total, input, output, reasoning and cache tokens, usage percent, and the session's first and last activity.
- Settings > Instructions has a context budget field, so compaction can start at a chosen token count instead of the automatic 80 percent of the model window.
- A Plan switch next to the permissions keeps a turn read-only until the plan is approved: Barry investigates, presents the plan, and only starts changing files after the approval.
- Barry can look at images and short videos with `view_media` (PNG, JPEG, GIF, WebP, MP4, WebM, MOV). Images reach every provider that accepts them, videos where the provider supports video, and the rest get a clear note.
- `web_fetch` reads public pages and returns readable text; local and private network addresses are refused.
- A `screenshot` tool captures the whole screen, one monitor, one window or a region and sends the picture to the model. It asks first, warns that the capture shows whatever is visible, and shrinks large screens to a model-friendly size.
- On routes that cannot carry a picture inside a tool result, pictures a tool returns are sent in a follow-up message instead, so the model actually sees a screenshot rather than a note that one exists.
- `apply_patch` changes several files in one step from a patch, and every file is checked before anything is written.
- `notebook_edit` changes Jupyter notebook cells and clears stale outputs when a code cell is replaced.
- Background commands accept input with `task_input` and can be waited on with `task_wait` instead of being polled.
- `list_mcp_resources` and `read_mcp_resource` read the resources and templates connected servers expose.
- Tool rules (`run_shell(git *)`, `!run_shell(rm *)`) and a pre-tool hook command can allow, refuse or check a tool by name and pattern.
- Shell commands keep their working directory for the rest of the conversation.
- A Compact context button in the context details, and an item in the File menu, summarize older messages whenever you ask.
- Trio settings can let every assistant edit files and run commands, keep the per-role limits, or make every assistant read-only.
- Agents can send messages to the main agent, another running agent, their whole session, or another session. A live inbox in the chat shows delivered messages.

### Improved

- Shell commands start hidden, so a PowerShell window no longer flashes while the agent works.
- The remaining Turkish interface text and documentation examples are now in English.
- Status changes such as thinking, running a command and approvals are announced for screen readers.
- The thinking level selector now follows the selected model and is hidden when the model advertises no levels or no model is selected.
- Opening a conversation, or creating a new one, focuses the message box.
- The session list shows only the selected project's conversations, has a search field, and picks up a new AI title without restarting the app.
- The conversation area's accessible name follows the generated title instead of staying "New chat".
- The in-window shortcuts work without the native menu, and AltGr is left to the keyboard layout instead of being treated as a shortcut.
- The standalone executable opens its bundled interface, and the default window fits smaller screens.
- Independent delegate calls issued in one response now run at the same time instead of one after another.
- Child agents use the model's real output and context limits, keep working when a reply reaches the output limit, and always return a diagnostic instead of an empty report.
- Tool arguments that arrive with raw newlines, Windows paths, inner quotes or triple quotes are repaired before a tool runs.
- File tools serialize writes per path, so parallel assistants cannot silently overwrite each other's changes.
- The context details and the workspace Session and Activity panels update in place, so the reading position and focus stay put while a reply streams or a project refresh lands.
- Message, user and assistant counts refresh while a reply is still running instead of waiting for the turn to end.
- Stored messages tell the window to refresh the session list at once, so the context details and conversation list follow a turn without polling.
- The token rate measures decode speed the same way as the desktop harness: output tokens over the span from the first streamed token to the end of the request, with a lower bound so a very short reply cannot show an absurd number.
- Settings writes are batched, so typing a long instruction no longer saves the whole file and re-renders the app on every key.
- Context compaction waits before retrying after a failure, scales its summary size and time limit to the model and the amount of text, starts from the input tokens the provider reports against the model's real context window, and asks for the lowest reasoning effort the model supports.
- The first message of a conversation no longer waits for slow services: connected MCP servers start syncing when the app opens, a turn waits for them at most 1.5 seconds, and the Graphify project context is limited to 1 second.
- Streamed updates are applied once per screen refresh and finished tool output is no longer copied again, so long replies keep the window smooth.

### Fixed

- The standalone executable opens its bundled interface without asking for a local server.
- Commands that need administrator rights now report a clear message when no elevation helper is available instead of failing with an access error.
- GitHub tools now run the real `gh` command, and git add, pull and checkout handle their arguments correctly.
- A turn that ends before a tool call runs now records a result for it, so the conversation can continue without reopening.
- Routes without native tool support keep their fenced tool history as text instead of sending invalid native tool calls back.
- Background commands are shown in the approval card, are no longer stopped after two minutes, and report a failed start.
- File tools match CRLF line endings, edit JSONC files, and accept quoted strings in script files.
- Search results no longer hide skipped files, and dead MCP servers are restarted on the next sync.
- The context meter keeps the last real usage instead of being cleared by a context-only frame, and providers that report usage only when a message stops are counted.
- A delayed or dropped stream packet no longer holds back every later token and usage update for the rest of the turn.
- Long sessions stay responsive: session commands run off the main thread, the store keeps one backup copy instead of writing the file twice, and usage is no longer saved after every model request.
- Long command, git and GitHub output keeps both its start and its end instead of losing the tail, and an overlong GitHub body or read limit is refused instead of being cut silently.
- Background task output, provider errors, catalog output, skill and MCP descriptions, and the new-file diff preview now say when something was shortened instead of hiding it.
- Opening Settings no longer makes the window unresponsive: reading and writing settings, credentials, providers, projects, tasks, to-dos and the update status now run off the main thread.
- A reply that finishes while another screen is open no longer crashes the interface, so Settings and the other screens can always be left again.
- Agent messages only appear in the conversation they were sent to, so changing conversations no longer mixes them or loses them.
- Settings can be left from the bottom of the page as well as from the top, and a save no longer interrupts typing with an announcement.
- A queued message now starts as soon as the reply you stopped has really finished, so stopping a reply no longer leaves the next one unsent.
- Images attached to a message or returned by a tool are now shown to the OpenAI and Gemini routes instead of being dropped.
- A large screenshot is reduced and re-encoded before it is sent, and every provider that accepts images receives attachments instead of only one route.
- Reasoning now closes before the answer text or the first tool call on the OpenAI, compatible, Gemini and Antigravity routes, so it no longer stays open while the reply is being written.
- Each tool result is saved as soon as its call finishes, stopped and closed turns record an accurate message, and running turns are cancelled when the app is closed.

## [0.4.0] - 2026-12-03

### Added

- Barry can now update itself. A banner tells you when a new version is available and installs it from inside the app. In Settings > About, a Check for updates button and a switch for automatic checks let you control it. This works for the installed version, which is now offered as an installer next to the ZIP.
- A subagent panel in the header shows every subagent with its role, model, prompt and the files it edited, and lets you stop it.
- New keyboard shortcuts: Ctrl+K opens skills, Ctrl+B shows or hides the sidebar, and Ctrl+Shift+A opens subagents.
- A panel shows the changes in the open project.
- The recommended skills (Superpowers, Ponytail, GSD and Graphify) are installed automatically the first time Barry opens. Git is not needed.

### Improved

- Barry works faster on coding tasks. It builds a better map of your project from your request, skips files it has already read, reads several files at once and clears old results sooner.
- There are no longer limits on how long Barry can keep working, how many agents it can use or how long a message can be.
- Commands, connected services and Graphify no longer open console windows in the installed app.

### Fixed

- Conversation names now change in the sidebar right away instead of after a restart.

## [0.3.0] - 2026-12-02

### Added

- Conversations are named automatically after the first reply. A name you type yourself is never replaced.
- Barry can now make several changes to one file in a single step, so long edits take fewer steps.
- Barry is asked to say what it is about to do before it runs tools.

### Improved

- Reasoning now appears at each point where it happened, with its own time, between messages and tool steps. Reopened conversations show the same layout.
- The reasoning level can be set to any level the model offers, including Max. Barry keeps your choice when you switch models and only adjusts what it sends.
- Long results from project checks keep the end of the output, so error messages are no longer cut off.
- A conversation that was closed in the middle of a tool step can now be continued.

### Fixed

- The reasoning level no longer shows Low after you set it to High.
- Subagents no longer turn reasoning off when the chosen level is not available.
- Saved conversations open again after you restart Barry. Conversations that used tools or showed reasoning could fail to open, even though they were still saved.
- When a conversation cannot be opened, the message now says so instead of blaming the connection.
- Barry no longer leaves an empty reply after running commands. If an answer does not arrive, Barry tries once more, then shows a message with a Try again button.
- Stopping a long-running command no longer leaves an empty reply in the conversation.
- Replies from some connected services are no longer lost when the service skips its normal ending.
- Gemini reasoning is now saved with the conversation, so it is still there when you reopen it.
- Reasoning from a response that was stopped partway is kept.

## [0.2.0] - 2026-12-02

### Added

- Restore conversations deleted within the last 30 days from the sidebar.
- Use skills, plugins and MCP services to give Barry more ways to help. Manage them from their own screens or in Settings.
- Browse recommended extensions and install or remove them from the app.
- Let Barry follow instruction files in your projects and shared settings.
- Use the optional Trio feature to organize work into steps, assign assistants to different roles and review suggested project notes.
- Keep a project map up to date as files change.

### Improved

- Settings save as you make changes. Closing Barry waits for any pending settings save to finish.
- Long sign-in details are kept securely so they can be read after restarting. Saved task lists and conversations are better protected when a write fails.
- Settings, connection messages and other parts of the app now use simpler language.
- Longer tasks can continue through more model and tool calls. Temporary connection problems are retried more often.
- The context indicator uses the selected model's listed limit when available and explains where the limit came from.
- Tool cards update as work progresses and show more of their contents. Reasoning text is kept when a response finishes.
- Conversations are protected with a backup and a lock that prevents two copies of Barry from writing to the same history at once.
- If the history file is damaged and no usable backup is available, Barry leaves it untouched and shows an error.
- Older conversations are no longer hidden after the first 200 in the sidebar.

### Known limitations

- Activity from Trio assistants is visible during the conversation but is not saved for reopening.
- Service limits and interrupted responses may still require you to try again.

## [0.1.1] - 2026-11-30

### Added

- Connect more services, including OpenRouter, OpenCode, OpenCode Go, DeepSeek, Groq, Ollama and LM Studio, or add a compatible service yourself.
- Choose a project folder so Barry can work with its files. Permission settings control whether tools can be used.
- Review tool actions and results in the conversation. Barry can read and change files, run commands, and use supported Git and GitHub tools.
- Attach images or text files, copy an answer, and try a response again.
- Keep separate drafts and attachments for each conversation.
- See task lists, follow running work and stop a task when needed.
- Rename conversations and projects, and return to an earlier conversation from the sidebar.
- See context usage when the service provides it.
- Choose a shell and, optionally, enable automatic dependency updates. When enabled, Barry can push an update branch and open a draft pull request.

### Improved

- Model lists reflect the connected account or service. A saved list can be shown when a refresh fails.
- Settings save automatically and are easier to navigate with a keyboard.
- Tool results and approvals appear alongside the relevant conversation steps.
- Conversations and project choices are more reliable when switching between them or restarting the app.
- Long conversations and smaller windows are easier to navigate.
- Improved sign-in refresh, connection errors and protection against overwriting newer settings.

### Fixed

- Fixed cases where tool cards appeared empty or continued to show work as running after it finished.
- Fixed cases where changing settings and leaving quickly could lose changes or close the app.
- Fixed the permission setting that still asked about shell commands when tools were already allowed.
- Fixed project selection and file access problems, including some Windows folder paths.
- Fixed cases where switching conversations could show the wrong tasks or response.

## [0.1.0] - 2026-11-27

The first release of Barry Harness for Windows.

- Chat with Claude, ChatGPT, Gemini and a local Antigravity installation.
- Sign in or connect supported services with API keys.
- Choose a model, adjust appearance, and keep conversations on your computer.
- Use the included command-line client with the Anthropic API.

[1.0.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v1.0.0
[0.9.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.9.0
[0.8.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.8.0
[0.7.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.7.0
[0.6.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.6.0
[0.5.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.5.0
[0.4.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.4.0
[0.3.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.3.0
[0.2.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.2.0
[0.1.1]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.1.1
[0.1.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.1.0
