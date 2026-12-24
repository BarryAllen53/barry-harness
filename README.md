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

Barry supports Claude, ChatGPT, Gemini and Antigravity, as well as services such as OpenRouter, OpenCode Go, DeepSeek, Groq, Refuseless, Ollama and LM Studio. You can also add a compatible service in Settings. Available models depend on the service and your account.

A subscription or API key may be required, and service charges may apply. An app subscription and API access are not always interchangeable. For example, OpenCode and OpenCode Go have separate entries; free OpenCode models may only be available inside OpenCode.

### Using Freebuff

Freebuff currently rejects chat requests from Freebuff2API 1.0.3 with HTTP 410. The router can list models even when chat is unavailable. Use another provider or the official Freebuff client until a compatible router is available.

Barry connects through [Freebuff2API](https://github.com/yuzu-octopus/freebuff2api), a third-party router that handles your Freebuff credentials and processes your conversations. Review its code and Freebuff's terms before connecting.

On Windows x64 with Node.js and npm, select **Settings → Freebuff → Connect Freebuff**. Barry installs a private copy of Bun, the CLI and the router, then uses your existing session or starts sign-in. Complete any browser prompt. Barry generates and saves the router key and refreshes the model list. The router stops when Barry exits. Barry restarts the managed router on launch while Freebuff is enabled. Remove the saved key to stop it.

To run your own router instead, follow these steps.

1. Follow the router's setup guide and configure your Freebuff account in the router. Bind it to `127.0.0.1` on port `8787` and set a unique `ROUTER_KEY`.
2. Start the router and keep it running while using Freebuff.
3. Open **Settings → Freebuff** and save the router key. Alternatively, set `FREEBUFF_ROUTER_KEY` before starting Barry and enable Freebuff in Settings. Never enter your Freebuff account token in Barry.
4. Choose a model from the list. If the list fails to load, check that the router is running at `http://127.0.0.1:8787/v1` and that the keys match.

### Using Antigravity

Start Antigravity and sign in there first. Then choose **Antigravity** as the provider in Barry and select one of the available models. Barry connects to Antigravity running on your computer; you don't need to enter a separate API key in Barry.

### About account sign-in

Claude connects through Claude Code, which has to be installed on your computer. You sign in to Claude Code with your own account and Barry never sees or stores that sign-in; Barry only starts Claude Code to get replies, so your own Claude plan and limits apply. If Claude Code is missing, Settings shows an Install button. ChatGPT works the same way through Codex: you sign in with a code, Barry never sees or stores that sign-in, and your own ChatGPT plan and limits apply. Barry is an independent project and is not affiliated with Anthropic. Check your provider's terms before connecting an account.

Google account sign-in needs [additional setup](docs/google-sign-in.md) and a Google client secret. If you prefer, you can connect Gemini with an API key instead. When a Google sign-in expires, Barry may fall back to an available Gemini API key; this can change how requests are billed.

## Working with files

Choose a project folder when you want Barry to read or change files. Removing a project from the list does not delete its files.

The **Permissions** menu controls tool use:

- **Ask first** asks before actions that need approval. Some read-only actions can run without asking.
- **Allow tools** lets Barry use available tools without asking each time. This can include changing files and running commands.
- **No tools** prevents tool use.

Review the requested action before approving it. Some models cannot use tools; choose another model if you need Barry to work with files.

You can attach files to a message, stop a response, or return to a previous conversation from the sidebar. The context indicator shows how much of the selected model's available conversation space has been used when that information is available.

## Coding tools

When Barry runs PowerShell, a panel opens above the message box. It shows the command, live output, exit code and elapsed time. Use **Previous** and **Next** to review up to 12 commands in the current view. **Copy** copies the command and visible output. **Hide PowerShell** keeps the command running. The panel is read-only and clears when you leave the conversation.

Ask Barry to outline a source file, locate a symbol's declaration, find its implementations or jump to its type definition. These operations use the project's language server and depend on its support for each request.

For repository work, Barry can list branches, tags, worktrees and stashes, show commit statistics, compare staged or unstaged change counts and identify who last changed a range of lines. File tools can inspect metadata, calculate SHA-256, compare two files byte by byte or extract a value from JSON. For example, ask Barry to read `/scripts/test` from `package.json`.

## Conversation automations

Open **Automations** beside the conversation title. Choose a template or write a prompt, set the delay in minutes, and optionally select **Repeat**. The panel lets you edit, pause, resume or remove schedules. Editing or resuming restarts the delay.

Schedules run while Barry has that conversation open and idle in the same project. They wait for queued messages and pending questions. A missed interval runs once when the conversation is available again. The interval starts again when the prompt is sent. A one-time schedule is consumed on submission, even if the provider later fails.

Scheduled prompts use the current model and tool permissions and may incur charges. Barry stores up to 20 prompts per conversation in local WebView storage. Keep secrets out of prompts. Deleting the conversation removes its schedules.

## Skills, plugins and services

Skills help Barry handle particular kinds of work. Plugins can add features and connections, and MCP services can make more tools available. Open **Skills**, **Plugins** or **MCPs** in the app to see what's available, or use **Settings > Extensions** to manage connections.

Under **Settings > Extensions > Connectors**, add Microsoft Learn, Cloudflare Docs, AWS Knowledge or DeepWiki for public repositories. Each connector uses a remote MCP server. Its tool calls send arguments to the service. Review what you share. Use **MCP servers** below the presets to check status, disable a connector, remove it or configure another server.

Installing an extension may need an internet connection and can run its installer. Review extensions and their permissions before using them.

Trio is an optional way to organize complex work into steps and use assistants for different roles. You can turn it on in **Settings > Extensions**. Project notes suggested by Trio are only used after you accept them.

## Your conversations and settings

Barry saves settings and conversations on your computer. Account credentials entered in Barry are stored in Windows Credential Manager. Messages and any files or tool results you choose to send are also sent to the selected service; its privacy policy and retention rules apply.

Deleted conversations can be restored from **Deleted sessions** in the sidebar for 30 days. Barry keeps a backup of the previous history file. If your history cannot be read and no usable backup is available, Barry leaves the file in place and shows an error instead of starting with an empty history.

If you need to back up or inspect local files, settings and history are under `%APPDATA%\BarryHarness`. The history files are `sessions.db` and `sessions.db.bak`. Close Barry before copying or replacing them.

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

Barry Harness is available under the [MIT License](LICENSE).
