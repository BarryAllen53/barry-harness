# Extensions: MCP, skills, plugins and AGENTS.md

`crates/bh-ext` adds four surfaces to a turn without compiling new tools in: MCP servers, skills, plugin packages and project instruction files. `src-tauri` holds one `Extensions` value in `AppState`, merges what it finds into the tool list and the system prompt of every turn, and exposes two commands for the Settings screen.

## Where things are read from

Discovery runs on every turn, so a changed file is visible on the next message. A project switch changes the project roots and leaves nothing behind from the previous one.

| Surface | Global | Project | Notes |
| --- | --- | --- | --- |
| AGENTS.md | `%APPDATA%\BarryHarness\AGENTS.md` | `<project>\AGENTS.md` and subfolders | Depth 6, `.git`, `node_modules`, `target`, `dist`, `build` and `.barry` are skipped. |
| Skills | `%APPDATA%\BarryHarness\skills` | `<project>\.barry\skills`, `<project>\skills` | A folder with `SKILL.md`, or a single `.md` file. |
| Plugins | `%APPDATA%\BarryHarness\plugins` | `<project>\.barry\plugins` | A folder with `plugin.json`. |
| MCP servers | `settings.json` and plugin manifests | same | A plugin server whose id repeats one from settings is skipped. |

A project skill or plugin replaces a global one with the same name. MCP servers are the exception: settings win, and a plugin server keeps a non-repeating id.

Caps: 32 AGENTS.md files of 32 KiB each and 96 KiB in total, 200 skills with a 500 character description and a 200 KiB body, 32 plugins, 32 MCP servers with at most 500 tools each.

## AGENTS.md and the system prompt

Each file becomes a `SystemSegment` with `Stability::Project`. The segment text starts with the path and its scope, so a nested file says which folder it applies to. A file over the limit is cut at the last newline that fits and the segment says it was cut.

Skills add one more project segment: a list of `- name: description` entries with an instruction to read the body through the `skill` tool. The body stays out of the prompt until the model asks for it.

Segment order is static settings, the tool guidance, the extension guidance, the project segment, then the extension project segments. `bh-anthropic::plan_cache` puts the cache breakpoint after the last `Project` segment, so a changed project file invalidates that suffix and nothing before it.

## The `skill` tool

`skill` takes `{ "name": "<skill name>" }`. It is read only, so it runs without an approval card. An unknown name comes back as a tool error that lists the installed names.

## MCP client

Two transports share one request path:

```text
Manager::sync(specs, cwd)
  start changed or new servers, stop removed ones
  initialize -> notifications/initialized -> tools/list (cursor pages)
  keep ToolSpec per remote tool, alias map exposed -> (server, tool)

Manager::call(exposed, arguments, cancel)
  look up the alias, clone the connection handle, release the lock
  tools/call with the spec timeout
  render content blocks into one text result
```

- stdio: the client spawns the command in the project folder, writes newline-delimited JSON to stdin, and reads stdout on a task that resolves request ids. The child is killed when the connection is dropped. stderr is logged and the last 2 KiB is kept for the error message. On Windows a `.cmd` or `.bat` launcher is resolved on `PATH` and run through `cmd.exe`, so a command like `npx` starts by name.
- Streamable HTTP: one POST per message, `application/json` or `text/event-stream` in the answer, `mcp-session-id` remembered from the response headers. Redirects are not followed. A body over 8 MiB is refused.
- The client speaks the legacy `initialize` handshake. When a server rejects it with an unsupported-version error, the connection switches to per-request `_meta` and skips the handshake.
- `tools/list` follows `nextCursor` up to 20 pages. `tools/call` renders text blocks, keeps up to four png, jpeg, webp or gif images of at most 5 MiB of base64 each as image parts of the tool result, marks audio and unsupported images as omitted, prints resource URIs, and caps the text at 100 KiB. A server `isError` result becomes a tool error with the text intact. The Anthropic route sends the images as tool_result image blocks; the OpenAI and Gemini routes can only carry text in a tool result, so they get a note saying an image was returned.
- A server's `instructions` from `initialize` become one project segment of the system prompt, capped at 8 KiB, so a server that documents its own tools is readable by the model.
- Cancellation sends `notifications/cancelled` with the request id and returns an error result; the turn keeps its own cancel handling.
- A server that cannot start is recorded with its message and retried after 30 seconds. Starting is bounded by a 30 second budget on the first sync and 10 seconds after that, so a cold package download gets room and a slow server cannot hold up later turns. Servers start one after another inside that budget.

Tool names are `mcp__<server>__<tool>`, with every character outside `[A-Za-z0-9_]` replaced by `_`, cut to 64 characters, and a numeric suffix when two names collide. The alias map means dispatch never parses a name, and a name that is not in the map is treated as an unknown tool.

## Approval and trust

Tool definitions, arguments and results from a server are untrusted text. They never reach a shell or a path. An MCP call goes through the same approval card as a shell command and shows the server, the tool and the arguments. The skill tool is the only extension tool treated as read only. In `allow` mode every tool runs without asking; in `deny` mode no tool runs.

Plugins do not carry executable code. A manifest names skill folders, instruction files and MCP server definitions, and every path is canonicalized and checked against the plugin folder before it is read. A manifest that fails validation is kept in the list with its reason and contributes nothing.

## Catalog and screens

The header opens three screens: Skills, Plugins and MCP servers. Each has the same three tabs.

- **Official and recommended** is a compiled-in catalog in `crates/bh-ext/src/catalog/mod.rs`. Today it holds four skill sets, all marked recommended: superpowers, ponytail, GSD and graphify. Install downloads the upstream repository as a zip archive over HTTPS (`https://codeload.github.com/<owner>/<repo>/zip/<commit>`; every entry is pinned to one reviewed commit SHA, so a change upstream reaches users only through a new release), so git is not needed. `catalog/archive.rs` unpacks only the entry's `repo_path` folder into `.bh-catalog\.staging-<id>`: entries that are absolute, climb out with `..`, carry a backslash, a colon or a Windows device name such as `CON`, `NUL`, `COM1` or `LPT1` (with or without an extension), or are symlinks are skipped, the download is capped at 200 MiB and the unpacked size at 500 MiB. Every folder that has a `SKILL.md` is then moved into `%APPDATA%\BarryHarness\skills`. A folder that already exists and is not listed in that entry's own record is never replaced: the install stops before touching anything and says so. A folder the record does list is swapped crash-safely: the old one is renamed into the staging folder, the new one is renamed in, and the old one is deleted with the staging folder at the end; any failure puts every old folder back. At the start of each install, leftovers from an interrupted one are cleaned and a set-aside folder whose place is empty is restored. A failed download or a bad archive leaves nothing behind. The same `%APPDATA%\BarryHarness\.bh-catalog\<id>.json` record lists the installed folder names, and graphify also runs `uv tool install graphifyy`. When `uv` is missing the skills still install, the command line tool is skipped and the result says so; install `uv` and press Install again to add it. The first-run pass uses the skills-only install and never runs `uv`; the command line tool belongs to the Install button. Remove deletes exactly the folders in that record.
- Installs run one at a time. A failure to reach GitHub is reported as `Could not download <name>. Check your internet connection.`; any other failure names the entry and the reason. Each outcome is written to `barry.log` with the entry id.
- **All available** lists everything discovery currently sees, from every source.
- **Yours** lists the entries a project or the global folder brought in, and leaves the recommended ones out.

browse is a built-in plugin: `plugins::builtin()` returns a manifest with no files, whose one MCP server is `browse`. When `%USERPROFILE%\.local\bin\browse.exe` exists the server command is that binary with `mcp`; otherwise it is `npx -y @opencode/browse mcp`. The server therefore appears under MCP servers and Plugins without a settings entry, and a settings entry with the same id wins over it.

Commands: `catalog_list`, `catalog_install`, `catalog_remove`. None of them run a shell; each program is spawned directly with its arguments, under a timeout, with stdout and stderr captured.

The catalog needs network access, and nothing else on the machine: no git. The screen shows the error next to the entry instead of failing the app.

### First launch

Twenty seconds after the window opens, `extensions::spawn_first_run` calls `catalog::seed::run` in the background, so startup never waits for it. Every entry marked `recommended` that is not installed yet is installed; one that is already installed is only recorded. `%APPDATA%\BarryHarness\.bh-catalog\.first-run.json` lists the ids that were dealt with, and an id on that list is never installed automatically again, so a skill the user removes stays removed. An id is left off the list only when GitHub could not be reached; the pass then repeats every ten minutes, up to six passes, and again on the next launch. A download over the size caps is not recorded either, but the pass does not repeat within the session, so it is tried again on the next launch only. Any other failure, including a skills folder the catalog did not create, is logged, recorded and left to the Install button. The record is written to a temporary file and renamed into place. After a pass that installed something the app emits `extensions-changed` and an open Skills, Plugins or MCP servers screen reloads itself.

## Automation

`graphify_auto` (Settings, Extensions, Automation; on by default) keeps a project's code graph current without model tokens.

- After every turn, `graphify::schedule` looks at the session's project. With no `graphify-out/graph.json` it runs `graphify update <project>` when a code file exists; with a graph it runs the same command only when a code file is newer than the graph and than the code a completed run already covered, because a successful rebuild of unchanged content can leave `graph.json` untouched. A scan caps at 20 000 directory entries and skips `.git`, `node_modules`, `target`, `dist`, `build` and `graphify-out`.
- Runs are per project, never two at once, at most one a minute, detached from the turn, capped at 300 seconds, with stdout and stderr logged. A missing `graphify` command is logged and skipped. The update is AST only; documents are not re-extracted, which is why it spends no tokens.
- The command is resolved from `%USERPROFILE%\.local\bin\graphify.exe` when present, else from `PATH`.

For a project with tools enabled, each turn automatically queries `<project>/graphify-out/graph.json` using the user's request and a bounded output budget. The model receives the result as untrusted project data and is instructed to verify relevant source files. A potentially stale graph is identified; a missing graph, failed query, cancellation or timeout is reported instead of pretending the graph was used. When automatic updates are enabled, a missing graph is created before the query when possible, with a 30-second time limit. The model can run further Graphify commands when needed.

MCP servers, skills and plugins need no extra hook: discovery and server sync already run on every turn, and the browse server is built in. The installed graphify 0.9.124 has no MCP server mode, so graphify stays a command line tool here.

## Settings and commands

`settings.json` gains `mcp_servers`, validated on load and save with the same rules the UI applies: lowercase ids, http or https urls, header and environment names that are valid tokens, no control characters, a timeout between 1 and 600 seconds. Header and environment values may contain `${NAME}`; the client reads the variable at connect time and refuses the server when it is unset, so a token can stay out of the file.

Two commands back the Extensions tab:

| Command | Purpose |
| --- | --- |
| `extensions_get` | Lists instruction files, skills, plugins and servers with live status. Starts nothing. |
| `mcp_sync` | Starts and stops servers to match settings plus plugin manifests, then returns the same view. |

## Known gaps

- The 2026-07-28 metadata branch is covered by unit tests only; no real server speaks it here yet.
- Sampling is not implemented and gets a method-not-found answer. Resources, prompts, questions from a server (elicitation) and changed tool lists are supported.
- Servers start one at a time within the sync budget, so the first slow server delays the rest.
- The Sync button resolves the project from the active project in settings; a turn always uses the project bound to its session.
