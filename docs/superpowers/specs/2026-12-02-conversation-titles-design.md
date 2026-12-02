# Conversation titles written by the model

Date: 2026-12-02
Status: The user asked for the most sensible option and left the choice to the implementer. This short design records the choice.

## Intent

A conversation is named after its first 60 characters of the first prompt today, so the sidebar shows half a sentence ("Selam, şu sorunu çözer misin? Conversation'lar…"). The name should describe what the conversation is about, written by the model once the first reply exists.

## Goals

- The first completed exchange of a conversation produces a short title, in the user's language, written by the same provider and model as the chat.
- A title the user typed is never replaced, before or after the first message.
- When naming fails, is stopped, or times out, the conversation keeps the title it already has. Nothing blocks the reply.
- The sidebar and the chat heading pick the new title up without a restart.

## Non-goals

- No new settings screen and no separate "title model". One small extra call per conversation uses the selected model.
- No retroactive naming of conversations that already have messages.
- No offline heuristic naming. The prompt-derived title stays only as the immediate fallback while the turn runs.
- The extra call is not counted in the conversation's usage display.

## Approaches considered

1. **A separate small request after the first reply** (chosen). Reliable; costs one extra call with no tools and a tiny output budget. The title arrives a moment after the reply, so the sidebar needs a change event.
2. **A `name_conversation` tool offered to the model during the turn.** No extra call, but models forget it or call it before they understand the task, and it adds a tool the approval path must exempt. Rejected as unreliable.
3. **Naming inside the reply's system prompt** (for example "start your answer with a title"). Pollutes the reply and the transcript. Rejected.

The implementer's calls: the current provider and model, a 20 s timeout, at most 60 characters, and an event (`sessions-changed`) that asks the frontend to re-list conversations.

## Design

**Storage (`bh-store`).** A session records where its title came from: `title_source: "auto" | "user"`, default `auto`, so old files read as automatic. `rename_session` marks `user`. `append_message` only writes the first message's title while the source is `auto`, which also fixes a rename made before the first message being overwritten. `auto_title(session, title)` replaces the title only while the source is `auto` and returns whether it did.

**Naming (`src-tauri/src/titles.rs`).** Before a turn starts, `first_exchange` answers whether this is the session's first prompt and whether its title is still automatic. After the turn settles, `name` returns at once unless `should_name` holds (a first exchange that closed with `CloseReason::Completed`); it then resolves the provider and `apply` reads the first user message and the first assistant message from the store and sends one request with a naming system prompt, no tools, effort `None` and a small output budget. The reply text is cleaned into a title (first non-empty line, no quotes or markdown, no trailing punctuation, single spaces, at most 60 characters). The title is saved through `auto_title`, and `sessions-changed` is emitted when it changed.

**Frontend.** `ipc::listen_sessions_changed` refreshes the session list, the same way `models-changed` already refreshes the model catalog.

**Ordering.** The turn settles first, so the reply is never delayed by naming. A conversation stopped or failed mid-reply is not named.
