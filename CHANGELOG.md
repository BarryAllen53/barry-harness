# Changelog

The main changes in each version are listed below. For the latest download, visit [Releases](https://github.com/BarryAllen53/barry-harness/releases).

## [Unreleased]

Changes for the next release will be listed here.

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

[Unreleased]: https://github.com/BarryAllen53/barry-harness/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.3.0
[0.2.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.2.0
[0.1.1]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.1.1
[0.1.0]: https://github.com/BarryAllen53/barry-harness/releases/tag/v0.1.0
