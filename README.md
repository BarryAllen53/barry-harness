# Barry Harness

[![CI](https://github.com/BarryAllen53/barry-harness/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/BarryAllen53/barry-harness/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/BarryAllen53/barry-harness)](https://github.com/BarryAllen53/barry-harness/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Barry is a Windows app for chatting with AI models and working on projects. Connect a service you already use, choose a model, and keep your conversations in one place.

Barry can answer questions, work with files in a project folder, and use additional tools when you allow it. You choose which service and model to use; their availability and charges depend on your account.

## Download

1. Open the [releases page](https://github.com/BarryAllen53/barry-harness/releases/latest).
2. Download the Windows ZIP for the release you want. The archive for version 1.0.0 is named `barry-harness-1.0.0-windows-x64.zip`.
3. Extract the ZIP and open `barry.exe`.

Barry runs on Windows 10 and 11 and needs the [Microsoft Edge WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/). WebView2 is usually already installed on Windows 11.

The latest release may not include every change described here. The latest development work is on the `main` branch.

## Get started

1. Open **Settings** and connect a service by signing in or entering an API key.
2. Choose a model from the menu above the message box.
3. Type a message and send it.
4. To work with your files, add a folder under **Projects** and select it for your conversation.

Barry supports Claude, ChatGPT, Gemini and Antigravity, as well as services such as Vercel AI Gateway, OpenRouter, OpenCode Go, DeepSeek, Groq, Refuseless, Ollama and LM Studio. You can also add a compatible service in Settings. Available models depend on the service and your account.

To use Vercel AI Gateway, [create a gateway API key](https://vercel.com/docs/ai-gateway/getting-started). Save it under Vercel AI Gateway in Settings or set `AI_GATEWAY_API_KEY` before starting Barry and enable the provider in Settings. Barry lists only the language models returned for your key. Select a model such as `deepseek/deepseek-v4.1-flash` in the model picker.

A subscription or API key may be required, and service charges may apply. An app subscription and API access are not always interchangeable. For example, OpenCode and OpenCode Go have separate entries; free OpenCode models may only be available inside OpenCode.

### Using Antigravity

Start Antigravity and sign in there first. Then choose **Antigravity** as the provider in Barry and select one of the available models. Barry connects to Antigravity running on your computer; you don't need to enter a separate API key in Barry.

### About account sign-in

Claude connects through Claude Code, which has to be installed on your computer. You sign in to Claude Code with your own account and Barry never sees or stores that sign-in; Barry only starts Claude Code to get replies, so your own Claude plan and limits apply. If Claude Code is missing, Settings shows an Install button. ChatGPT works the same way through Codex: you sign in with a code, Barry never sees or stores that sign-in, and your own ChatGPT plan and limits apply. Barry is an independent project and is not affiliated with Anthropic. Check your provider's terms before connecting an account.

Google account sign-in needs [additional setup](docs/google-sign-in.md) and a Google client secret. If you prefer, you can connect Gemini with an API key instead. When a Google sign-in expires, Barry may fall back to an available Gemini API key; this can change how requests are billed.

## Working with files

Choose a project folder when you want Barry to read or change files. Removing a project from the list does not delete its files.

While Barry is responding, press Enter to queue another message. A queued message shows as unread until the agent reads it at its next step, without waiting for the whole response to end. Once read, it moves into the conversation marked **Read**, and the rest of the response continues below it. Messages with files and messages that start with `/` wait for the next turn, and so do the ones queued after them. You can edit or remove a message until the agent has read it. If the response ends first, the message starts the next turn. Queues are kept in memory per conversation while Barry is open.

The **Permissions** menu controls tool use.

- **Default** asks before actions that need approval. Some read-only actions can run without asking.
- **Custom** blocks unmatched tools. Add rules in **Settings > Tools and safety > Custom permissions**, save, then choose **Custom**. Select Allow, Ask every time or Deny. For example, allow `run_shell` with the command `git status` and allow `read_file` with `src/*`. Leave the pattern empty to cover the entire tool. Use exact commands where possible. Patterns match supplied text and cannot constrain a script or its child processes. The local API disables tools in Custom mode.
- **Full Access** lets Barry edit files, run commands and use other available tools without ever asking, including destructive commands, settings changes and plugin installs. Security review and ask rules do not apply; only your deny rules and the sandbox do. Confirm the warning to enable this mode, and use it only with projects you trust and have backed up. To restore a dismissed warning, enable it in **Settings > Tools and safety**.
- **No Tools** prevents tool use.

Global deny and ask rules still apply in Default and Custom mode. Deny wins over Ask, and Ask wins over Allow. Changing the toolbar mode applies to new turns.

Except in Full Access, security review checks tool actions locally, including background commands and nested calls. When a tool result contains suspicious instructions, Barry can assess the risk while the next response is in progress. It can also check a proposed action before execution. These checks use the selected model in separate requests without tools. They may include a shortened operator request, an excerpt or an action target, and can incur provider charges. Barry limits these requests to six per agent turn. Connections without isolated requests use local checks and confirmation.

A security prompt applies to one action, even when the tool is already allowed for the session. If a review is unavailable or inconclusive, the flagged action requires confirmation. Review cannot grant permissions or override a deny rule. It can miss unsafe commands, so keep secrets outside the project and check the target before approving.

Review the requested action before approving it. Some models cannot use tools; choose another model if you need Barry to work with files.

You can attach files to a message, stop a response, or return to a previous conversation from the sidebar. The context indicator shows how much of the selected model's available conversation space has been used when that information is available.

Use **Settings > Context > Tool output compression** to pick a compression profile, choose which command categories may be compressed and adjust the size of searchable previews. Recognised Git, build, test, package manager, search and infrastructure commands are compressed by the open-source RTK command filters compiled into Barry; the original output stays recoverable and command results and errors never change. During a run, the model can search earlier results and expand the original indexed text. See [third-party components](docs/third-party.md).

## Coding tools

When Barry runs PowerShell, a panel opens above the message box. It shows the command, live output, exit code and elapsed time. Use **Previous** and **Next** to review up to 12 commands in the current view. **Copy** copies the command and visible output. **Hide PowerShell** keeps the command running. The panel is read-only and clears when you leave the conversation.

Ask Barry to outline a source file, locate a symbol's declaration, find its implementations or jump to its type definition. These operations use the project's language server and depend on its support for each request.

For repository work, Barry can list branches, tags, worktrees and stashes, show commit statistics, compare staged or unstaged change counts and identify who last changed a range of lines. File tools can inspect metadata, calculate SHA-256, compare two files byte by byte or extract a value from JSON. For example, ask Barry to read `/scripts/test` from `package.json`.

Barry also has ready-made tools for checking code and projects, searching Git history, changing many files at once, and working with tables, JSON, logs, web pages and packages. You can ask in your own words, for example "would this branch conflict with main?" or "which packages are unused?". See [specialised groups](docs/tool-workflows.md#specialised-groups).

## Git and pull requests

Open **Workspace** beside the conversation title. Under **Changes**, untick the files you want to leave out, write a message and commit, on a new branch if you name one. Your own Git hooks run as usual. **Push** and **Pull** appear when there is something to send or fetch. Barry never force-pushes, and a pull only goes ahead when nothing has to be merged.

Under **GitHub** you can open a pull request once the branch is pushed. This uses the GitHub CLI and its sign-in. Without it, Barry gives you a link to finish the pull request in the browser.

## Cost and spending limits

The status bar shows about how much a conversation has cost, using public prices. Requests on a plan, requests with a model that has no known price, and image and video generation are not counted, so your provider's bill is the one that counts. Set a limit per conversation or for any 24 hours in **Settings > Context**. Barry stops before the next request once the estimate reaches it.

## Conversation automations

Open **Automations** beside the conversation title. Choose a template or write a prompt, set the delay in minutes, and optionally select **Repeat**. The panel lets you edit, pause, resume or remove schedules. Editing or resuming restarts the delay.

When the conversation is open and idle in the same project, a due schedule is sent there. It waits for queued messages and pending questions. Otherwise Barry runs it on its own and saves the result as a new conversation. A missed interval runs once. The interval starts again when the prompt is sent. A one-time schedule is consumed on submission, even if the provider later fails.

To run schedules with the window closed, open **Settings > Tools and safety > Running in the background**. Barry can stay next to the clock when you close the window, and it can start hidden when you sign in to Windows. Runs without an open conversation cannot ask you anything, so tool calls that need approval are refused.

Scheduled prompts use the current model and may incur charges; spending limits apply to them too. Barry stores up to 20 prompts per project with your settings. Keep secrets out of prompts.

## Skills, plugins and services

Skills help Barry handle particular kinds of work. Plugins can add features and connections, and MCP services can make more tools available. Open **Skills**, **Plugins** or **MCPs** in the app to see what's available, or use **Settings > Extensions** to manage connections.

Under **Settings > Extensions > Connectors**, add Microsoft Learn, Cloudflare Docs, AWS Knowledge or DeepWiki for public repositories. Each connector uses a remote MCP server. Its tool calls send arguments to the service. Review what you share. Use **MCP servers** below the presets to check status, disable a connector, remove it or configure another server.

Installing an extension may need an internet connection and can run its installer. Review extensions and their permissions before using them.

Trio is an optional way to organize complex work into steps and use assistants for different roles. You can turn it on in **Settings > Extensions**. Project notes suggested by Trio are only used after you accept them.

## Your conversations and settings

Barry saves settings and conversations on your computer. Account credentials entered in Barry are stored in Windows Credential Manager. Messages and any files or tool results you choose to send are also sent to the selected service; its privacy policy and retention rules apply.

Pin or archive conversations in the sidebar, and search in titles and messages. Press Ctrl+Shift+P for the command palette and F1 for all keyboard shortcuts. You can export a conversation as Markdown, a web page or JSON, and import the JSON file later.

Deleted conversations can be restored from **Deleted sessions** in the sidebar for 30 days. Barry keeps a daily backup of the history file. If your history cannot be read and no usable backup is available, Barry leaves the file in place and shows an error instead of starting with an empty history.

If you need to back up or inspect local files, settings and history are under `%APPDATA%\BarryHarness`. The history files are `sessions.db`, `sessions.db-wal` and `sessions.db.bak`. Quit Barry before copying or replacing them, also from the icon next to the clock.

## Replies and formatting

Replies in live and saved conversations show headings, lists, tables, quotes, links and code blocks as formatted text. Each code block shows its language, detected automatically when the reply does not name one, with syntax colors and a **Copy code** button that copies the original text. Links open in your browser. Raw HTML in a reply is shown as plain text.

Mermaid diagrams and formulas are drawn. Pictures you attach, pictures tools return and picture files a reply points to are shown in the conversation; click one to see it larger. Pictures from the internet are not loaded.

## Build from source

To build Barry yourself, install Rust with `rustup`, the Visual Studio C++ build tools and [Trunk](https://trunkrs.dev). The repository specifies the Rust version and WebAssembly target.

```powershell
git clone https://github.com/BarryAllen53/barry-harness.git
cd barry-harness
cargo install --locked trunk@0.22.2
trunk build --release --locked
cargo build --release --locked --package bh-app --features tauri/custom-protocol
```

The app is created at `target\release\barry.exe`. See [CONTRIBUTING.md](CONTRIBUTING.md) for development and checks, and [docs/design](docs/design) for technical details.

## Help and contributions

- Report a problem or suggest an improvement in [GitHub Issues](https://github.com/BarryAllen53/barry-harness/issues).
- Report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).
- See [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md) if you'd like to contribute.
- See [CHANGELOG.md](CHANGELOG.md) for release notes.

Barry Harness is available under the [MIT License](LICENSE). The separate `barry-speech` program in the [speech](speech) folder is available under the [GPL-3.0](speech/LICENSE).
