# Trio Automation System Design (superpowers + GSD + ponytail)

Date: 2026-12-01
Status: Phase 1 is implemented and the automated checks pass. A live desktop check was not run.

## 1. Purpose and intent

Inside Barry Harness, when the user writes a single sentence, the right one of three skill collections (superpowers, GSD, ponytail) takes over for the kind of task, without conflicts and without asking the user to do anything. The user says what they want; the system decides which collection to use, in which phase and with which agent.

## 2. Goals / non-goals

**Goals:**
- Automatic routing: the system classifies the task kind (quick fix / feature / research / docs / release).
- Conflict-free composition: each collection sits at the level where it is strongest.
- Turned on and off with one switch under Settings > Extensions; selectable per collection.
- Phase state persists: it continues from `STATE.md` even after the session is closed and reopened.

**Non-goals:**
- Rewriting the collections' contents. All three are used with their own rules; the system only orders and assigns.
- A model-agnostic abstraction layer. Barry's own provider abstraction is enough.

## 3. Composition model: layers, at the same time

The three collections conflict because they try to do the same job. The solution: ownership by level. Each level has a single owner; the others serve it.

| Level | Owner | Supporter | Rule |
|---|---|---|---|
| Project / milestone | **GSD** | ponytail (code taste) | Spec, roadmap and phase state live in GSD artifacts |
| Feature / within a phase | **Superpowers** | — | brainstorming → writing-plans → the TDD cycle runs inside the phase |
| Code writing | **Ponytail** | — | The ladder is mandatory in every implement step; it never cuts validation |
| Research | any | `delegate_research` | The owning collection's research skill if it has one, otherwise none |
| Review | two layers | — | 1. ponytail-review (diff, code quality) → 2. requesting-code-review (spec compliance) |

**Conflict resolution** — when two collections claim the same level:

1. Planning: GSD plan-phase wins (phase/milestone level); superpowers writing-plans writes the feature plan inside the phase. They are different depths and do not overlap.
2. Verification: GSD verify closes the phase gate (human walkthrough); superpowers verification-before-completion asks for evidence before a task claim. Both run, at different points.
3. Debugging: superpowers systematic-debugging. GSD's forensics only in end-of-session analysis.
4. Code style: ponytail everywhere. Every implementing agent (subagents included) works with the ponytail SKILL.md.

## 4. Architecture

### 4.1 Components

```
┌─────────────────────────────────────────────┐
│  Extensions tab                              │
│  ┌─────────────────────────────────────┐    │
│  │ Trio Automation card                 │    │
│  │  [●] On/Off  (master switch)         │    │
│  │  [✓] superpowers                     │    │
│  │  [✓] GSD                             │    │
│  │  [✓] ponytail                        │    │
│  │  Automation level: suggest / auto    │    │
│  └─────────────────────────────────────┘    │
├─────────────────────────────────────────────┤
│  trio-router (new crate)                     │
│  - Classifier: task kind classification      │
│  - Phase state: .barry/trio/STATE.md         │
│  - Injector: adds a system prompt segment    │
│  - Gates: phase transition locks             │
├─────────────────────────────────────────────┤
│  bh-ext (existing): skill discovery + catalog│
│  agent infrastructure (phase 2): subagent    │
│  spawn                                       │
└─────────────────────────────────────────────┘
```

### 4.2 Router loop

On every user message:

1. **Classify** — message + session context → task kind (`quick-fix`, `feature`, `research`, `docs`, `release`) + active phase. A cheap model call; if that is not available, a heuristic (keywords + phase state).
2. **Update the state** — `.barry/trio/STATE.md` (compatible with GSD `STATE.md`; not written for a quick fix).
3. **Select** — from the matrix: which skills and which agent role for this kind + phase.
4. **Inject** — the selected skills + phase instruction + agent role as a system prompt segment.
5. **Lock** — phase exit gate: if the model claims "done", the gate does not pass without evidence for its condition (test result first, then a clean review).

### 4.3 Agent assignment

Two registries are produced from scanning the skill folders (on `trio refresh` or automatically when skills change):

- **Skill registry:** name, collection, triggers, the phase it is used in.
- **Agent registry:** if a skill has its own `agents/` folder, the definitions are taken from there (the collections' own subagents); otherwise it falls back to Barry's fixed role preset.

| Role | Default source | Phase used |
|---|---|---|
| Research | the collection's own agent, otherwise `delegate_research` | spec, plan |
| Architecture | `delegate_architect` | spec, plan |
| Implementation | inline or `delegate_code` (depends on the setting) | execute |
| Review | the collection's review agent, otherwise `delegate_review` | review |
| Test | `delegate_test` | execute |
| Orchestrator | main agent (the router itself) | all |

### 4.4 Settings UI

A "Trio" card in the Extensions tab. Inside: master on/off, three collection toggles, automation level (suggest / auto), an "ask the user" option. When the card is off, Barry returns to plain chat mode: no skill is loaded automatically, and the user calls them by hand with `/skill`.

## 5. Implementation phases

**Phase 1 — Base automation (without subagents):** the trio-router crate, the classifier (heuristic), the prompt injection hook, phase state, the Extensions card, packaging of the three collections. Implemented in the single main agent loop with phase tracking.

**Phase 2 — Real subagents:** a subagent spawn tool for Barry (bh-tools or a new crate): fresh context, restricted tool set, report to the parent. The router's execute phase uses them.

**Phase 3 — Learning:** GSD extract-learnings + ponytail measurements as feedback: project templates, automatic suggestions per project.

## 6. Risks and open decisions

- **Classifier accuracy:** the heuristic is cheap but error-prone; a wrong classification starts an unnecessarily heavy pipeline. Mitigation: in the "suggest" automation level the router shows its decision to the user, and it can be changed with one click.
- **Token cost:** three collections + phase artifacts enlarge the context. The router loads only the current phase's skill per phase and removes it when the phase closes.
- **GSD's dependency on Claude Code:** GSD commands (slash commands) do not carry over to Barry one to one; the business logic is taken into the router as phases, and the command surface is bound to Barry's own UI. Ctsstc's SKILL.md conversion is used as a reference.
- **User control:** even in "auto" mode the user approval gate at phase transitions cannot be turned off — a deliberate design decision: automation suggests the decision, gates keep human control.

## 7. First step

Write Phase 1's implementation plan: crate skeleton, STATE.md format, matrix schema, prompt injection point, Extensions card.
