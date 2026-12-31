# Changelog

The main changes in each version are listed below. For the latest download, visit [Releases](https://github.com/BarryAllen53/barry-harness/releases).

## Unreleased

### Added

- Windows CI checks the chat layout across phone, tablet and desktop sizes, verifies the fluid spacing scale and compares light, dark and high contrast screenshots. Failed checks produce a reviewable report.

### Changed

- Settings has a new layout: a grouped sidebar with Connections, Conversation, Device and System sections on the left, a sticky title with a short description for the active section, and one scrolling column of cards on the right. Switches, inputs and nested provider panels now share the same styling in light, dark and high contrast themes. Compact screens keep the section picker.
- Light and dark themes now use locally bundled Slate and Teal colors from Radix Colors. The session list, message actions and composer have clearer visual priorities.
- Context details start collapsed. Open **Context details** below the message box or in **Controls** on compact screens.

### Fixed

- Chat keeps space for messages when the workspace is open or the window is short. Compact navigation now responds to both width and height.
- Long project and branch names wrap in the workspace. The project selector no longer repeats the selected project name.
- Message actions wrap between buttons on phones, long commands stay readable, and transparent images have a contrasting background in dark mode.
- Project cards keep their Rename and Remove buttons on one line on phones, and project paths no longer show the Windows extended-length prefix.
- Code highlighting loads from the application root even when a conversation has its own URL.

## [1.0.0] - 2026-12-26

### Added

- Settings > Context now has a **Tool output compression** section. Recognised Git, Rust, JavaScript, Python, Go, container, build, search, listing, package manager and log commands are compressed by the open-source RTK command filters compiled into Barry, with a smaller generic fallback for other long output. Six profiles (Disabled, Conservative, Balanced, Aggressive, Maximum, Custom) set the defaults, and command categories, native filters, fallback, recovery and savings tracking can be changed one by one. Every result keeps its exit code and failure details, the original text stays in the searchable run index, and the model can compare original and compressed sizes by tool, category and latency. See [third-party components](docs/third-party.md).
- Compression profiles set the minimum saving and preview size: Conservative needs 30 percent, Balanced 20 percent, Aggressive a tenth and Maximum 5 percent. The run index holds up to 16 MiB of source text, is private to each run, clears when a new context starts and excludes images, private reasoning and recall results. Compression stays local with no external services, telemetry, shell hooks or downloads; token figures in statistics are estimates from bytes.
- Local previews default to 12,288 bytes and accept 2,048 to 131,072 bytes. Summary browsing groups four sources at a time, selective summaries require local indexing and never shorten user messages, and batched cleanup processes four eligible turns together while protecting the last two. Automatic compaction keeps its own threshold and recent token allowance.
- Searchable tool previews, expandable history, selective summaries and batched cleanup moved to the **Context management** group in Settings > Context and keep working as before.

- Remote supports direct HTTPS by domain, IPv4 or IPv6, plus loopback-only modes for reverse proxies, HTTPS tunnels and SSH forwarding. Server addresses are saved and used in pairing links. Direct HTTPS accepts port 443 or 1024 through 65535, while reverse proxy, HTTPS tunnel and SSH forwarding modes keep Barry on IPv4 loopback and show the upstream or loopback address to use. Barry does not change DNS, firewall rules, routers, SSH servers or tunnels, and changing mode or address may require a new root certificate.

- Remote now generates a public root certificate and a separate HTTPS server certificate. Desktop users can trust or remove the current root for their Windows account and export the public certificate for another device. The root signing key is discarded after signing. The server certificate is valid for 365 days and is checked at startup and when rebinding. A new address list or renewal creates a new root, and turning off Remote does not remove Windows trust; Remove Windows trust removes the current root. Older self-signed server identities are replaced on the first start after the update.

- Compact screens open directly into the conversation. Sessions, new chats, conversation controls and the main menu are available from the top navigation. Settings use a section picker on smaller screens.
- Remote dictation uses the browser microphone and the speech model installed on the Barry computer. Audio is sent over HTTPS for local transcription, the temporary audio file is removed after processing, and the resulting text stays in the draft until sent.
- The agent receives the current client type for messages, steering instructions and side questions. Switching between the desktop app and a browser does not change stored message text.
- Remote access is available under **Settings > Remote**. Choose a user name and password, then open the HTTPS address on this computer or another device on the same network. You can pair a browser with a single-use QR code, choose a network adapter and sign out individual browsers. Browser sign-in sessions expire after 12 hours, or last up to 30 days with Stay signed in on this device. Pairing codes expire after five minutes or one use, and only the newest code works. Turning off Remote, changing credentials or choosing Sign out every browser revokes all sessions; revoked sessions stop receiving response delivery while work already running on the desktop may continue.

- Barry can work in several conversations at once. Start a task, open another conversation and carry on there. The sidebar shows which ones are working, waiting for you or finished.
- Commit, push, pull and open a pull request from the Workspace panel. Pick the files, write a message and choose a new branch if you want one. Barry never force-pushes. Pull requests use the GitHub CLI, or open in your browser when it is not installed.
- See what a conversation costs. The status bar shows the total of the whole conversation, and pointing at it shows what the last message cost. The statistics window adds the last 24 hours. Requests on a plan such as Claude, ChatGPT or Vercel Token Pass are not counted.
- Costs now follow the prices of the provider you use:
  - When the provider reports what a request cost, as OpenRouter and Vercel AI Gateway do, Barry shows that amount.
  - Otherwise Barry uses the provider's own price list, with separate prices for input, output, cached input, cache writes and long requests. If the provider publishes no prices, a public list is used.
  - Higher prices at busy hours, such as those of OpenCode Go, are counted.
  - Prices are checked again every half hour while Barry is open.
- Set a spending limit per conversation or for any 24 hours in Settings > Context. Barry stops before the next request once a limit is reached. Limits also cover `barry exec`, `barry measure`, scheduled prompts, side questions with `/btw` and work done through a code editor.
- Pictures show up in the conversation: the ones you attach, screenshots and other pictures tools return, and picture files a reply points to. Pictures from the internet are still not loaded.
- Mermaid diagrams and mathematical formulas in replies are drawn instead of shown as code.
- Keep Barry running next to the clock when you close the window, or let it start with Windows. Automations then run even when no conversation is open. Each result is saved as a new conversation, and you get a notification.
- Accept or refuse a file change piece by piece instead of all at once.
- Barry can debug programs: it stops at a line, steps through and reads variables. It works with JavaScript, TypeScript, Python, Go, Dart and compiled programs. Apart from JavaScript, TypeScript and Dart, the debugger for the language has to be installed.
- Barry can look into SQLite files and PostgreSQL databases. It can only read, so your data does not change.
- Hooks can now also run when a conversation or child agent starts, when Barry is about to ask for permission, when a turn or child agent ends, and before and after older messages are summarised. See [hooks](docs/tool-workflows.md#hooks).
- `barry tools` shows how often each tool was used and how often it failed, and lists the ones that were never used. Add `--days 7` for the last week. The statistics window lists unused tools too.
- `barry measure --tools` checks whether Barry offers the right tools for 67 example requests in English and Turkish. It runs on your computer and costs nothing.
- When a command does something a built-in tool does better, Barry tells the model which tool to use. When a call fails, the answer names the missing field or suggests a fix.
- Barry finds the right tool more often. It now understands what your request is about, in English and Turkish, and offers the model only the tools that fit. The others stay one search away, so a long tool list no longer gets in the way.
- Barry can work with more kinds of files and programs:
  - Read and write Excel, Word and PDF files, and read PowerPoint slides and Parquet tables.
  - Draw charts from tables, and diagrams of a database or of how the folders of a project depend on each other.
  - Read and query MySQL and MariaDB databases. As with the others, your data does not change.
  - Look at Docker containers and their logs, and start or stop them.
  - Run commands and copy files on another computer over SSH, with a key you already set up.
  - Install, open and try an app on an Android phone or emulator.
  - Record the screen, and read the text in a picture.
- Barry can help more with finding problems:
  - Find the commit that broke something, without touching your files.
  - Show which functions take the most time and whether a program keeps using more memory.
  - Explain why a GitHub workflow failed, and read and answer review comments on a pull request.
  - Measure how fast a page loads and watch whether an address stays up.
  - Settle merge conflicts one at a time, and stage only some of the changes in a file.
  - Show what changed between two versions of a package, and the licences of all packages.
- See the whole Git history in Workspace > History. Search the messages, open a commit and read what it changed.
- Branch a conversation from any message or answer. The original stays as it is.
- Ask two models the same question and see the answers side by side, with time, tokens and cost. Use `/compare` or the command palette.
- Let Barry use a cheaper model for short, simple questions or when a spending limit is close. You choose the model in Settings > Context, and the answer says when it was used.
- Put conversations in folders and give them tags. Sort the list by folder, or type `#` and a tag in the search box.
- Have an answer read aloud, or let Barry read every answer when it finishes. It uses the voices installed in Windows.
- `/share` writes a short summary of the conversation that you can copy and send. Folder names of your computer are left out.
- Give a project its own model, effort and permissions. Tick "Own settings for this project" under the message box.
- Get notifications on your phone through the free ntfy app. Set it up in Settings > Notifications.
- Change the task list yourself: add, edit, reorder or remove steps, even while Barry is working.
- Run an automation when a file or folder changes, not only at set times.
- The statistics window shows what you spent in each of the last eight weeks and which conversations cost the most.
- `barry measure` gives a model twelve small tasks with known answers and compares the result with the last time. Use it to see whether a model or a change made things better or worse. See [measuring a model](docs/tool-workflows.md#measuring-a-model).
- When a reply finishes, its thinking, commands and other steps now fold into one closed row that says how long Barry worked, how many tools it used and how many files it changed. While Barry is still working, the row stays open and counts the time. The final answer stays in view below it. You can keep the steps open in Settings > Appearance.
- Reading a conversation is easier:
  - Messages keep their real time after a restart, and a line shows where a new day starts. Messages from before this version have no saved time.
  - Press Ctrl+F to find words in the conversation, and Alt+Up or Alt+Down to move between your messages.
  - Copy your own message, put it back in the message box to edit and send again, quote an answer or a part of it, or copy the whole conversation.
  - Long code blocks start folded, long lines can wrap, and tables can be copied as CSV.
- Finding a conversation is easier:
  - Pin the ones you use most and archive the ones you are done with. An archived conversation comes back when you write in it.
  - The list is grouped by date, shows when each conversation was last used and can be sorted by last use, creation or name.
  - Search now looks inside messages as well as titles.
  - Deleting a conversation shows an Undo button for a few seconds.
  - Ctrl+Page Up and Ctrl+Page Down move between conversations.
- Writing a message is easier:
  - Type `@` to pick a file from the project, and press Up in an empty box to bring back an earlier message.
  - Unsent text is still there after you restart Barry.
  - Save messages you use often and insert them with one click.
  - See the number of words and about how many tokens your message has.
  - A very long paste becomes an attached file. You can still insert it as text.
  - Move a queued message up, or choose to send with Ctrl+Enter.
- Press Ctrl+Shift+P for a command palette that reaches every main action and conversation, and F1 for the list of keyboard shortcuts.
- Focus mode hides everything except the conversation, and you can choose a wider conversation in Settings > Appearance.
- The window title shows when Barry is working or needs your answer.
- A statistics window shows messages, working time, tool calls and tokens, for this conversation and for all of them, with the last 14 days and the most used tools.
- Export a conversation as a web page or as JSON as well as Markdown, and import a JSON export as a new conversation.
- New commands: `/compare`, `/share`, `/import`, `/copy`, `/find`, `/pin`, `/archive`, `/prompts`, `/stats`, `/focus` and `/shortcuts`. If you made your own command with one of these names, rename its file. See [conversation commands](docs/tool-workflows.md#conversation-commands).
- Barry has more than 230 new built-in operations in 23 groups, so it can answer many questions directly and does not need to write a script first. See [specialised groups](docs/tool-workflows.md#specialised-groups).
  - Code and projects: find leaked secrets, injection risks and swallowed errors, spot files without tests, circular imports, unused packages, missing translations and accessibility problems.
  - Git: see which files change most and who knows them, find when a line appeared, and check whether a merge would conflict before you start it.
  - Files: replace text in many files at once, move or sort lines, change one JSON value without touching the rest, find duplicates, look inside ZIP files and read the end of a very large log.
  - Data, logs and text: filter, join and compare tables, query and validate JSON, YAML and TOML, group repeated log messages, test patterns and convert text.
  - Web and packages: check headers, broken links and API responses, look up real package versions and known vulnerabilities. These ask for permission before they go online.
  - Exact answers for arithmetic, dates, schedules, units, versions and colour contrast.
- Barry now presents 509 built-in operations as 123 model tools. The 83 grouped tools accept an `action` and keep the original permission IDs, approval prompts and legacy calls. See [tool workflows](docs/tool-workflows.md#grouped-tools).
- Native and text-only agents now see a compact guide to available tools and actions. Large searchable catalogs load up to 40 schemas based on the current task, recent calls and searches by group name or original tool ID.

- Barry Harness adds the BarryHarness GitHub account as a co-author on new commits, including squash and merge commits and schedule changes. See [commit attribution](docs/tool-workflows.md#commit-attribution) for shell support.
- Choose Default, Custom, Full Access or No Tools. Custom accepts per-tool and command rules. Full Access asks for confirmation and offers a resettable warning preference.
- Inspect code with 19 additional tools for context selection, dependency analysis, structural edits, review, tests and performance comparisons. Supported source edits can trigger independent review and project checks within the current permission policy. Review can incur additional model usage.
- Show an audio or video player inside the conversation. Ask Barry to play a local recording or clip, a web address, or a chosen part of it by giving a start and end time, and the reply includes a player the user starts at that point. The player appears between the paragraphs where it fits the reply, not only at the end. Files from any folder on the computer play while Full Access is on, and local files stay on the computer.
- Barry now recovers from more small mistakes the model makes. Tool names and field names used by other coding agents are understood, numbers and lists sent as text are converted, and a wrong tool name gets a suggestion.
- When a file is not found, Barry suggests similar names, the same file elsewhere in the project or the nearest existing folder.
- When an edit does not match, the error now shows the closest lines, or says that the change is already in the file. Differences in trailing spaces and curly quotes no longer stop an edit.
- Long replies that reach the model's output limit now continue on their own, up to two times in a row.
- Custom agents accept a `steps` value that limits how many rounds they can work before they report back.
- Ask Barry to connect an MCP server and it does. The server is saved in your settings, starts right away, and its tools work in the same reply. You see the command or address before you allow it. You can also ask Barry to change, turn off or remove a server.
- Change Barry's settings by asking for it in your own words, for example "use the dark theme" or "make this my default model". The Settings screen updates at once. Changes to permissions, the sandbox and other safety settings always ask you first.
- Start a child agent with the model you name, for example "start the reviewer with this model". That applies to the one run. Say "from now on" and Barry saves it as the model for that agent.
- Ask Barry to create, change or delete custom child agents. Before an agent is saved, you see its full instructions and Barry always asks you.
- Install plugins made for Claude Code and repositories that only hold skills. Barry downloads the plugin first and shows you its files, how its skills and instructions begin, and the exact programs or addresses it would use. Nothing is switched on until you allow it, and Barry always asks, even with Full Access. If a file changes while you decide, nothing is installed. Downloads stop at 128 MB or after two minutes. You can also ask Barry to remove a plugin.
- Skills can have a separate version for each model. Barry picks the right one on its own: when DeepSeek 4.1 runs, it gets the instructions written for DeepSeek 4.1, and every other model gets the normal ones. You can say "install this skill and adapt it to my models" and Barry does the rest. This also works for child agents and when a fallback model takes over.
- Ask Barry to create, change or remove skills, for one project or for all of them. You see every line before it is saved.
- Write standing rules that apply to every model or only to the ones you name, for example "when Claude runs, keep answers short".
- Ask Barry to make your own slash commands.
- Save sets of settings under a name and switch between them by asking, for example "switch to my night profile". You see what changes first.
- Ask Barry to connect a model server on your computer, such as LM Studio or Ollama, or another compatible service. Keys are still entered only by you, in Settings.
- See what Barry changed about itself and undo it. This covers settings, agents, skills, rules, slash commands, profiles and custom providers.
- Barry can work in an interactive terminal: it starts a program, reads the screen, types and presses keys. Use it for installers that ask questions, menus and interactive consoles. Opening a terminal and typing into it follow the same permission rules as shell commands. The terminal is not available while the command sandbox is on.
- Use Barry inside code editors that support the Agent Client Protocol. Set `barry acp` as the agent command and your editor shows the replies, tool calls, file changes, task list and permission questions. See [editor connection](docs/tool-workflows.md#editor-connection).
- Ask Barry to make a short video from a description, or from a picture in the project. It works with a Gemini API key, or with OpenRouter and similar providers that offer video models. Barry asks first because videos cost money, makes the video in the background and tells you when it is saved.
- MCP servers can ask you a question while one of their tools is running. The question appears in the conversation, and the time you take to answer does not count against the tool's time limit. Questions that ask you to type a password, key, token or card number are refused, both from servers and from Barry itself.
- Browsers signed in to remote access stay signed in when Barry restarts. Changing the user name or password still signs out every browser.
- Tools that an MCP server adds or removes while it is running show up on your next message, without a restart.
- Dictation is much faster in 70 languages, including Turkish and English, and needs a download of about 40 MB instead of 585 MB. Choose your language in Settings > Dictation to install it. Whisper still covers the other 29 languages, and an existing Whisper setup keeps working until you switch.
- Transcribing a recording now uses the languages you installed for dictation, so Whisper is no longer needed for them.
- Get a Windows notification when Barry waits for permission to run an action. Turn it on or off under Settings > Notifications, together with the reply, question and failure notifications.
- Choose how context compaction works in Settings > Context: turn automatic compaction on or off, pick the share of the model window kept free before compacting, and set how much recent conversation stays word for word beside the summary. The existing token cap moved into the same tab.
- When a request is rejected as too long, older context is compacted once and the request is retried automatically. The summary request itself is trimmed to the model window, and a repeated compaction updates the existing summary instead of starting over with a fuller handoff that also records the objective and requirements.
- Tool descriptions now say which job each tool is for, which tool to prefer and when not to use it, so the agent picks the right tool instead of guessing from the name. The system prompt also includes a short "choose the tool by job" guide.
- Parameter descriptions on tools are kept exactly as written in the request instead of being stripped when short, and `tool_search` accepts task words such as "run tests", "search web" or "take screenshot" as well as exact tool names.
- Context details now show the tokens used by the whole conversation: requests, uncached input, cache reads and writes, output and cache hit rate. Helper agents, summaries and the automatic title are counted too. Requests made before this version cannot be added.
- Queued messages are read at the agent's next step again, as they were before, instead of waiting for the whole response to end. A message stays in the queue until the agent has really received it, so none are lost. Messages with files or slash commands still start the next turn.
- With the professional coding standard on, Barry finishes the whole request in one turn. It waits for builds, tests and deployments it started, reads the result and carries on, instead of telling you that the rest comes later. Before a turn ends, it checks whether anything you asked for is still open. It still stops when it needs something from you, and it never publishes or deploys anything you did not ask for. The check uses one small extra request to your model after a turn that used tools.
- The professional coding standard has many new rules: how to think a problem through, find the real cause of a bug, protect saved data, design clear interfaces, build every state of a screen and test what you will really use.
- Barry now opens websites in a browser instead of only reading or searching their text. It uses the built-in browse server, which works in your own browser, or its own browser when that is not connected, and it opens web pages it builds to check them. When a page cannot be read as text, Barry is pointed to the browser.
- Barry uses your skills, MCP servers and plugins on its own when they fit the task. The model now sees what each MCP tool does, not only its name.
- The context percentage now includes the latest reply, and the panel names the latest request separately from the conversation totals.

- Run shell commands in a restricted Windows token from Settings > Tools and safety. Turn on Command sandbox to deny administrator rights and other users' files to commands Barry starts.
- Format edited files automatically. Turn on Format files after Barry edits them and Barry runs the formatter for the project after each successful file change. A formatter.json in the project or in the app data folder maps file extensions to commands; common languages work when their formatter is installed.
- Mask secrets before they leave the computer. With Mask secrets on, API keys, tokens and private keys in messages and tool results are replaced with a placeholder before a request is sent to the model provider; the conversation on screen stays the same.
- Keep web tools off private and local networks, with an allow list of host names that may still be reached. The rule covers page fetching, search and the browser tools.
- Write an audit log of tool decisions, settings changes, sign-in changes and automation runs, and read the latest lines with barry audit.
- Keep turns out of saved history with zero data retention. When on, turns are not written to the session file, automatic memory pauses and idle cache warming stops.
- Require organization single sign-on. Enter an OpenID Connect identity provider URL, a client ID and scopes in Settings, then sign in from the Providers tab. While the requirement is on, API keys cannot be entered by hand and model providers use the organization token.
- Connect to MCP servers that sign in with OAuth. Tick the OAuth box when adding a web server and sign in from the browser. The sign-in refreshes itself when it expires.
- Read prompts offered by MCP servers, so a prompt from a connected server can be listed and filled in from a conversation.
- Ask for a specialist of your own. Drop a Markdown file with a name, description, role, optional tools and optional model into .barry/agents in the project or the agents folder in the app data folder, and the delegate tool can use it by name.
- Run schedules while the app is closed. Turn on background automations in Settings > Tools and safety to let one-time and recurring prompts run from the Windows sign-in task even when the Barry window is not open.
- Warm the prompt cache while idle. When the setting is on, Barry refreshes the cached prompt prefix in the background so the next message starts faster.
- Run a one-off task from a terminal with barry exec, and print shell completions for PowerShell, bash, zsh, fish and elvish with barry completions. Use --json or --stream-json for machine-readable output and --allow-tool to permit named tools without a prompt.
- Read CLAUDE.md and GEMINI.md alongside AGENTS.md, both in the project and in the global instructions folder, so instructions written for other tools still apply.
- Read live and saved replies with Markdown headings, nested lists, tables, quotes, links, and syntax-highlighted code blocks with a copy button.
- Keep security review active in Allow tools. Barry checks for suspicious instructions, sensitive transfers, destructive commands and permission changes before letting risky actions proceed.
- Connect to Vercel AI Gateway in Settings and choose from the language models available to your API key.
- Choose the reasoning levels advertised by each model. Barry now reads Vercel AI Gateway and OpenRouter effort lists and preserves Minimal, Extra high and Max in Responses API requests.
- Set a persistent goal with `/goal`, check results against the target and resume paused work.
- Review a `/batch` plan before starting independent tasks in separate Git worktrees. Use `/fork` with a prompt to run a conversation copy in the background.
- Use `/architect` to plan with the configured architect and apply changes with the implementer model.
- Inspect estimated context costs with `/context`, change the summary threshold with `/autocompact` and ask a private side question with `/btw` without saving it to the transcript.
- Watch a project file for new instructions with `/watch` and review the request before sending.
- Dictate editable messages with the microphone beside the composer or `/voice` on Windows x64. Settings > Dictation manages the local model, microphone, language detection, punctuation, hesitation filtering, vocabulary, recording time and CPU usage.
- Start an authenticated loopback API with `barry serve` for local session management, streaming turns, tool decisions and cancellation.

- Permanently delete a conversation from the trash with the Delete button next to Restore. Barry asks for confirmation and removes the conversation from the recovery backup.
- Type `/` at the start of a message to browse commands. Filter by name, navigate with the arrow keys, select with Enter, complete with Tab or dismiss with Esc.
- Use `/new` to start a conversation, `/compact` to summarize the current conversation and `/settings` to open settings.
- Create, inspect and delete individual tracked tasks. Link prerequisites, inspect the dependency graph and prevent cycles or premature completion.
- Start a fresh context with a handoff summary, inspect child model assignments, coordinate child tasks in JavaScript and submit a final answer directly.
- Rename a conversation, move it to a known project for its next turn or switch to a linked checkout for the current run.
- Create, list, update, pause and delete schedules from a conversation. One-time and recurring prompts share the Automations panel and run while the conversation is open and idle.
- Monitor secure public WebSocket feeds as background tasks, inspect unread messages and retrieve earlier conversation text by page.
- Review extension suggestions without installing anything. Request desktop notifications, search installed plugins and skills, inspect connections, wait for a server, read recent MCP events and search the public server directory.
- Report review findings with file locations and severity. Comment on pull requests, resolve review threads, rerun jobs and dispatch remote workflows.
- Create, inspect, revise or remove UTC schedules for remote workflow dispatch with revision checks and approval before committing changes.
- Save a project file through the desktop file picker or share an HTML file or onboarding guide through an unlisted link with approval.

### Fixed

- Long text pasted into the message box stays in the draft instead of turning into a text attachment.

- Remote access now protects connections with HTTPS. Compare the certificate fingerprint with the desktop before signing in. Existing HTTP bookmarks must be updated.
- Interrupted responses, invalid command results and session storage errors are reported. Active response streams stop delivering data when access is revoked. Live updates reconnect and refresh sessions, settings, models, extensions and active tasks after interruptions. Command requests time out after two minutes and response streams after five minutes without data. Status polling preserves edits and stops when the panel closes, and terminal output sent during a disconnect is not replayed.
- Editing the port or user name survives status refreshes. Pairing links count down and disappear when used, replaced or expired.

- Rewinding a conversation now also undoes files that commands changed, not only the ones Barry edited itself. Files your `.gitignore` leaves out and files over 10 MB are not covered.
- The `/rewind` list shows only the messages you wrote. Before, the results of tools were listed there as if you had typed them.
- The command sandbox now really keeps commands inside the project. A command can read other files, but it can only change files in the project, a temporary folder and a few package caches.
- History is kept in a real database, so long conversations save faster and a crash no longer risks the whole file. Your old history is moved over the first time you start this version.
- Automations that ran after sign-in no longer lock your history while Barry is open.
- Opening Barry a second time brings the running window to the front instead of starting a copy without history.
- The branch picker in the project bar now appears only for projects linked to a GitHub repository, so local folders and other Git remotes no longer show it, including in the browser.
- File searches now follow your project's `.gitignore`, so generated files no longer crowd the results. Folders such as `build` and `dist` are searched when your repository keeps them.
- When a search finds nothing, Barry also looks in hidden folders such as `.github`, and says which folders it left out. Files such as `.env` are never opened by this second look.
- Barry can search for plain text, so brackets and dots no longer need special treatment.
- Barry can make a small, exact edit without reading the whole file first. Replacing or deleting a whole file still needs it to be read.
- After a restart, Barry remembers which files it already read in a conversation instead of asking to read them again.
- Longer files are read in one go, up to 2000 lines or 50 KB, instead of many small pieces.
- Project checks and tests now work when the project is in a subfolder, and for Flutter and Dart projects. When there are several projects, Barry picks one by name.
- Thinking can now be turned off for the Refuseless models that allow it, such as DeepSeek V4.1 Flash. Before, the choice was missing and these models always thought first.
- Remote access: the browser sign-in screen now closes after signing in, and the interface stays in English so automatic page translation can no longer freeze the chat title, project selector and session details.
- The end of a long command output is no longer lost, so the error at the bottom reaches the agent. Very long output keeps its start and its end, and the saved copy can be read without another approval.
- A command that runs out of time or is stopped now takes the programs it started down with it.
- Background tasks keep reporting output after the first 1 MB.
- Barry warns the model when the same tool call keeps failing the same way, and stops the turn after six attempts.
- Remote access no longer serves files from outside the app folder, counts every sign-in attempt even when many arrive at once, and closes open pages when a browser is signed out or remote access is turned off.
- An MCP server on the web that restarts or forgets the session is connected again on its own instead of failing until Barry restarts.
- Lists of MCP resources and prompts that span several pages are now read to the end.
- Patches keep the line endings of lines they do not touch, add new lines at the end of the file when no position is given, and no longer trip over blank lines between files.
- Web pages in older encodings such as Windows-1254 show Turkish and other accented letters correctly.
- More reserved network addresses are blocked for web tools.
- A scheduled prompt whose project was removed no longer runs without a project, and a repeating one always waits at least a minute.
- Generating a picture no longer waits forever when the provider stops answering, and it can be stopped.
- Settings > Remote now says when the port could not be opened instead of showing the server as running.
- Long test runs now continue in the background, so you can keep chatting while they finish. The Tasks panel updates as soon as a task starts, ends or is stopped.
- Background tasks stay available to the agent when many tools are installed.
- Closing Barry, installing an update or deleting a conversation now stops its background tasks. Stopping a task also works when commands run in the sandbox.
- Hide recognized API keys in background task output and finish notices.
- PowerShell commands that fail are no longer reported as successful.
- Show the full message of a failed tool call wherever the app reads an error as text.
- Long lines in search results now say how many characters the line has and which read_file call shows the rest of it.
- Say plainly that a search result does not count as reading a file, when an edit asks for the file to be read first.
- Automatic review now covers larger edits, waits longer for an answer, and marks evidence that was cut short. Candidate findings are checked against the source with whitespace ignored, and the reviewer is told to reject pattern counts and style notes.
- Show a commit range such as HEAD..origin/main with git_log, and note in the shell tool that PowerShell does not accept @{u}.
- Builds no longer print a manifest warning about a missing lints table for the Windows input helper.
- Storage tests use a unique temporary name, so a leftover file from an earlier run cannot make them fail.
- Keep up to three recent tool images per conversation within a combined 6 MiB encoded size limit. Barry removes older tool previews from saved conversations and outgoing requests while preserving user attachments, source files and tool text.
- Show the HTTP status and available provider error message when a request fails. Oversized requests now include specific guidance.
- Keeping notes from being wiped by accident. Rewriting memory in full now refuses when it would drop existing notes unless the model confirms on purpose, and every change that removes text keeps the previous notes in a backup file next to the memory.
- Stop asking for a security confirmation on ordinary edits and searches in Full Access. Destructive commands, permission changes and transfers of sensitive files still ask once.

- Keep follow-up messages visible until their turn. Steer now waits for receipt by the running agent and preserves the queued message if the response closes first.
- Show the agent every permitted tool name on large catalogs, prioritize requested and recently used tools, and load matching schemas without exceeding the native tool budget when switching providers or searching repeatedly.
- Count cached reads and writes once in prompt totals across Chat Completions and Responses. Keep earlier counts when Gemini or Chat Completions streams send partial usage updates. Both usage panels now distinguish partial hits from 0% and 100%.
- Reuse stable Anthropic system instructions while reserving space for the current conversation tail and retaining the previous prefix on long turns.
- Enable automatic prompt caching on Vercel AI Gateway when compatible provider cache hints are enabled.

- Reject malformed notebook cells without interrupting the session or changing the file.
- Assign unique IDs to new cells in Jupyter notebooks using format 4.5 or later.
- Keep task prerequisites linked when saving tasks whose IDs are normalized.
- Report each test run's exit code and flag changes between runs even when both runs fail.
- Show the pytest "no tests collected" hint only when the default pytest command exits with code 5.
- Stop stalled Claude sessions, cancel pending writes and apply the requested output limit when starting Claude Code.
- Prevent duplicate or unreadable Antigravity updates from keeping a stalled response alive.
- Limit ChatGPT and Antigravity reply text locally using an estimated token count when the service does not expose an output limit.
- Respect model catalog entries that disable native tool calls and use text-based tools in project chats.
- Keep OpenCode and OpenCode Go API routes with their cached models across restarts and discard obsolete routes on refresh.
- Preserve OpenRouter reasoning details across tool calls for the same model and endpoint.
- Apply Gemini thinking levels or budgets and request summaries when enabled. Request OpenAI reasoning summaries and honor Ollama reasoning effort.
- Accept supported high effort levels on Claude 4.6, 4.7 and 4.8 models.
- Use the current OpenKodo API address for new keys while keeping saved keys bound to their original host.
- Stop ChatGPT requests during startup and report a timeout after five minutes without response progress.
- Apply request timeouts to Codex writes and release pending requests on failure or cancellation.
- Prevent ChatGPT from starting a conversation when Barry cannot verify which Codex MCP servers to disable.
- Respect the reasoning summary setting on every ChatGPT turn, including follow-up messages.
- Distinguish ChatGPT account timeouts, connection failures and canceled workspace switches from sign-in errors.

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
