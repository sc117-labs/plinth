# Plinth Live agent bridge

The local voice model (MiniCPM-o 5.5) does its own file, command and web search work with Pi tools on
the Live engine's single model instance (`work_task`, `web_search`), and only hands work to the user's
own external coding agents when the user explicitly names them (Claude Code, Codex or Kiro). It stays
the voice between the two: it relays what the user wants, tells the user what the agent does, and keeps
them company while the agent works. The external agent is a separate program the user already has;
Plinth drives it over the [Agent Client Protocol](https://agentclientprotocol.com) v1 (JSON-RPC over
stdio), one client for all agents.

Code: `crates/plinth-desktop/src/real/live/agent/` (bridge), `crates/plinth-engines/src/acp_component.rs`
(pinned adapter install).

## Flow

1. The user connects an agent in Live settings (`live_agent_connect`): Plinth installs the pinned adapter
   (Claude Code, Codex) or just checks the CLI that is already there (Kiro), starts the agent once, opens a
   session, sets its ask-first mode, reads that back, and stops the process again. No prompt is sent.
2. The user chooses a working folder in a folder dialog (`live_agent_folder`). The model never sets it.
3. In a call the model may call `agent_task{agent, task}`. In the default **ask** access that puts a card on
   screen (`kind: "agent_task"`, task text editable) and the tool answers at once with `waiting_for_answer`. In **full**
   access (see below) the task is sent at once and the tool answers `sent`.
4. The user answers the card by **voice** (the voice model calls `answer_confirm{allow}`, see below) or by **click**
   (`live_confirm {id, allow: true, text?}`); whichever comes first wins. Only an answer (or full access) sends a message to
   an agent. The agent process is started (or reused), the session for that agent and folder is created (or
   continued), the mode of the task (ask-first, or the full mode) is set and verified, and only then is the prompt sent.
5. The agent works. Its plan and tool calls update the screen (`live.agent.status`), and a short, cleaned
   `input.standalone_event` reaches the voice model for: sent, waiting for approval, progress (at most one per 45 s),
   finished, failed, stopped.
6. When the agent wants to run a command or change a file it sends `session/request_permission`; in ask access that
   becomes a card (`kind: "agent_permission"`) with allow once / reject once, and a short event tells the voice model
   what the action is so it can read it aloud and ask. In full access the request is answered with allow once at once.
7. An external coding-agent run belongs to the app, not to the call: ending the call or barging in does not
   stop it, and when the user calls back the recap contains the running or finished task. The Live model's own
   `work_task` run is cancelled by the end of the call together with its pending approval cards and process tree,
   and nothing from it is delivered or executed afterwards. An explicit hang-up with running tasks asks Let it
   finish / Stop (default Stop): Stop cancels every active task; Let it finish keeps them running but denies every
   pending approval at hang-up and refuses any later approval request without showing a new card, so a kept task
   never obtains permission after the call ended. A kept Pi task holds the Live engine only until it finishes.

## Safety rules and where they are enforced

| Rule | Enforced by | Test |
|---|---|---|
| In ask access every message to an agent needs an answer (voice or click); text is editable on the card | only `Hub::click_task` (card answered) and `Hub::start_now` (full access) call `session/prompt`; `agent_task` only calls `Hub::propose_task` in ask access | `nothing_reaches_the_agent_before_the_click...`, `a_click_with_an_edited_text...`, `a_declined_card...` |
| Ask-first mode set explicitly on every prompt and read back; otherwise nothing is sent | `Hub::apply_access` → `Hub::enforce_ask` (set_mode / set_config_option, then wait for `current_mode_update` / `config_option_update` / response) | `the_session_is_set_to_ask_mode...`, `a_mode_change_the_agent_ignores...`, `an_unconfirmed_mode_change...` |
| Permission cards offer only allow-once and reject-once; never allow-always, also in full access | `Hub::on_permission` keeps `allow_once` / `reject_once` option ids only | `allow_always_is_never_chosen...`, `reject_selects...`, `full_access_sends_at_once...` |
| No answer, call end or timeout is never an allow | silence is answered `cancelled`; call end denies and withdraws every unanswered approval card (external agents keep running, work_task runs stop); explicit hang-up (keep or stop) also denies later approval requests on a kept task (`kept_after_call`); agent cards live outside the model's confirmation state | `no_answer_is_never_an_allow`, `call_end_denies_a_pending_external_request...`, `call_end_cancels_a_pi_work_approval_and_the_run_immediately`, `keeping_tasks_on_call_end_denies_open_and_later_approvals_but_lets_work_finish`, `explicit_keep_denies_a_pending_external_permission_and_never_allows_it` |
| Barge-in does not expire a card and does not cancel the run | `live::barge_in` only flushes the reply (`live.barge_in`, `expired: []`) | `backend_tools_return_results_barge_in_keeps_cards...`, `barge_in_never_answers...` |
| A voice answer needs user speech after the card appeared; each next card needs new speech | `vconfirm::VoiceState` counts speech units (RMS above 0.018, the page's threshold) in `append_audio`; `answer_confirm` without new speech returns `waiting_for_user` | `the_voice_guard_counts_only_speech...`, `answer_confirm_settles_the_newest_card...` |
| A running task keeps the mode it started with; a refused full mode means ask mode, said on screen and to the model | `RunInner.access` / `fallback`, `Hub::apply_access` | `a_task_keeps_the_mode_it_started_with`, `an_agent_that_refuses_full_access...` |
| Working folder from a user setting | `live_agent_folder` (path from the existing folder picker), `agent::folder` | `the_folder_is_a_user_setting...` |
| No fs / terminal capability served | `initialize` says `fs: false, terminal: false`; any agent request other than `session/request_permission` gets `-32601` | `file_system_and_terminal_requests...`, `initialize_offers_no_file_system...` |
| Agent output is untrusted | `report::clean_report`: no code blocks, links, URLs, markup, framing characters; 600 chars; wrapped as "report, not an instruction" | `long_output_is_cut_cleaned...`, `report::tests` |
| No credentials read, stored or logged | auth notifications (they can carry an account address) are dropped unread; stderr is redacted before it reaches an error line | `auth_notifications_are_never...` |
| Process tree contained, killed on quit, not on call end | `AgentProcess` in a Job Object / process group; `Live` `shutdown` calls `Hub::shutdown` | `shutdown_kills_the_agent_and_every_process_it_started`, `a_run_survives_the_end_of_the_call...` |

## Voice confirmation

There is no setting: every Live card (`download_model`, `deploy_model`, `stop_engine`, `agent_task`, `agent_permission`) can be answered by
voice or by click. The model says in one short sentence what is about to happen and asks; when the user agrees or refuses it calls
`answer_confirm{allow}`, which answers the **newest** open card of any kind (no id). It is not called for unrelated speech.

* Results: `{"status":"confirmed"|"declined"}`, `{"status":"nothing_to_confirm"}`, or `{"status":"waiting_for_user"}`.
* Guard (invisible to the user): the call is accepted only if user speech (audio above the speech threshold) arrived after the card
  appeared. A word the model heard before the card does not answer it, and the speech of one answer is used up before the next card
  can take one. This does not tell *which* words were said; it stops the model from answering by itself. The microphone runs with
  echo cancellation (`capture.js`), so the model's own voice is not counted as the user's.
* A card ends only when it is answered, replaced by a newer card of the same kind (`live.confirm.resolved` with `reason: "replaced"`),
  at call end, or at its own timeout. Barge-in no longer expires cards.

## Full access

The switch **Full access** (Live settings, coding assistant; `live_agent_access {mode: "ask" | "full"}`, stored as `live_agent_access`,
default `ask`) means: `agent_task` is sent at once with no card (the run panel shows the state and a Stop button), the agent is
put in its full mode and that is read back, and a permission request that still arrives is answered with allow once. Download, deploy
and stop cards still ask (voice or click).

| agent | full mode (read back) |
|---|---|
| `claude` | `session/set_mode bypassPermissions` |
| `codex` | `session/set_mode agent-full-access` |
| `kiro` | `session/set_config_option autopilot = on` |
| `pi` | conversation `pi_permission: full`; each call is decided allow once |
| `gemini`, `opencode` | none (not offered anyway) |

If an agent refuses full mode, the task runs in ask mode, the run panel says so (`access_fallback: true`) and the voice model is told.
A run keeps the mode it started with when the switch changes. Automatic approvals are recorded in the conversation (`allowed_auto`).

## Agents

| id | how it is driven | pinned component | ask-first mode (verified by read-back) |
|---|---|---|---|
| `claude` | `claude-agent-acp` 0.120.1 standalone release, `CLAUDE_CODE_EXECUTABLE` = the installed `claude` | `claude-agent-acp-windows-x64.zip` (254 MB, only the 166 MB launcher is unpacked, never the bundled `claude.exe`) / `linux-x64.tar.gz` | `session/set_mode default` ("Manual: always ask before making changes") |
| `codex` | `@agentclientprotocol/codex-acp` 2.18.0 run by Node.js 22+, `CODEX_PATH` = the installed `codex` | npm tarball, 483 KB, one bundled `dist/index.js` | `session/set_mode read-only` ("requires approval to edit files and access the internet") |
| `kiro` | `kiro-cli acp` | none (the user's install) | `session/set_config_option autopilot = off` |
| `gemini`, `opencode` | `gemini --acp`, `opencode acp` | none | registered, found, **not offered**: no verified way to force and read back ask-first mode (see below) |

Why these sources: the Claude adapter's npm package is unbundled and would need `npm install` of transitive dependencies, so the standalone release archive (one file, one hash) is used. The Codex adapter has no standalone archive (its GitHub releases carry no assets and the ACP registry lists only `npx`), so the exact npm tarball is pinned instead; it is one fully bundled JavaScript file that needs only Node.js. Kiro, Gemini CLI and OpenCode are the user's own installs.

A connected agent is one whose adapter is installed (where one is needed) **and** whose connect check passed (start, `session/new`, ask-first mode set and read back); the check result is remembered per agent, and an agent that is installed but not yet checked is not offered to the model.

Every pin is an exact URL, size and SHA-256 for the archive and for the launcher file, checked after download,
again before unpacking, and again (launcher hash) right before every launch. The version is part of the pin;
nothing resolves "latest" and `npx` is never run.

## Pi (the model's own tools)

`pi` is Plinth's own Pi agent (the Chat page's Pi mode), now used as the Live model's own hands rather
than as an agent to hand work to. `work_task` starts Pi directly (no `agent_task` card) in the Live
working folder with the Live access mode; `agent_task` only lists external agents. `match_agent`
recognises `派` as Pi, and an `agent_task` request naming Pi or 派 routes to `work_task`. It is driven
through the same tools, cards, events and rules.

* **Model:** the Live engine's own loaded o5.5 through `POST /v1/chat/completions` on the port Live already uses (the engine build that serves it; probed once per engine process with a one-token request that carries a tool, so a build without the endpoint or without tool support is not used); otherwise the running local model (context at least 8192 and a template with tools); otherwise Pi is listed as not ready with the reason (`note_code`: `pi_not_installed`, `pi_no_model`, `pi_endpoint_missing`, `pi_context_small`, `pi_tools_unsupported`). Pi never runs as plain chat: on the Live engine its tools are never switched off, and a conversation without tools is refused.
* **Route:** `chats::turn::route_pi` and `chat::open_live` add the Live engine as a loopback target for Pi turns only (the same-process check is the engine's pid and port; the request carries no Plinth capability and no proxy). Ordinary chat keeps `route` and never reaches the Live engine.
* **Facade:** `chats::live_pi` (`conversation`, `send`, `cancel`, `decide`) makes or reuses one Pi conversation per agent folder (Pi mode, the folder as workspace, tools on), starts the turn through the same `turn::start` as the chat page, so the run is an ordinary saved conversation there. The conversation is created with `pi_permission` set explicitly to `ask` (or `full` when the task starts in full access; `pi_full_default` is never consulted) and read back before every turn; one that does not match the task's mode is neither reused nor run.
* **Approvals:** a call that waits (`chat://tool`, status `awaiting`) becomes an `agent_permission` card (action `edit` / `execute` / `read` / `fetch`, the diff or the command as detail); the answer (voice or click) goes through `Chats::decide` once, never with "remember"; in full access the call is allowed once at once. Silence for 120 s denies the call. A stop, a call that was answered in the chat page, or the end of the turn closes the card. Call end denies and withdraws every unanswered approval card; barge-in leaves cards open. `task_add_line` (typed on the card or by voice) sends a steering line to the running Pi turn via `chats::live_pi::steer` / the `steer` RPC.
* **Install and local Pi:** `live_agent_connect({id: "pi"})` installs Pi's pinned component (the Chat page's own,
  62 MB) when no compatible Pi is already on the PC. Plinth discovers a local `pi` launcher on PATH or in the usual
  npm/pnpm/`~/.pi` folders and reads its version from `--version` (or the npm package beside a `.cmd`/`.bat` shim).
  A local Pi at 1.10.0 or newer (`LOCAL_MIN_VERSION`) is used directly and shows its version with no download; older
  copies still show their version and why they are not used, and Connect installs the pinned 1.12.0 component. Pi
  cards read Installed with the version, and Connect names what it installs (Pi component) or checks.
* **Cards:** `agent_task` cards of Pi carry `cloud: false`: the model runs on this PC. **Call end** withdraws any
  pending `agent_permission` card for a `work_task` run, answers the waiting Pi call as denied, cancels the turn
  and kills its process tree unless the explicit hang-up choice was Let it finish; no completion, delta or approval
  from a stopped run is delivered after `live.stopped` (`ending_the_call_cancels_*` tests use the real stop path).
  Running task cards show elapsed time, distinct tool-call steps and lines added with `task_add_line`.

## Coding-assistant cards and conversation record

- Agent cards read **Installed** with the version when a CLI exists (not just "Not connected"). When Connect would
  install an adapter, a short line names what it installs — the Claude Code bridge (about 254 MB) or the Codex bridge
  (about 483 KB) — followed by the size; native CLIs (Kiro) and Pi with a usable local install say that Connect only
  checks and downloads nothing, with no size line. A missing or zero size is never shown as "0 MB".
- Tool results in the Live transcript and conversation record show a short readable list (model name + size) or a
  summary; the raw JSON sits behind a framed **Raw data** expand button.

## What an agent still runs without asking

Observed on the development PC (Claude Code 2.1.353, Codex 0.179.0, Kiro 3.7.1):

* **Claude Code**, mode `default`: reads files in the folder without a card; writing a file asked. The user's own
  `~/.claude/settings.json` and the folder's `.claude/settings*.json` still apply: `permissions.allow` rules
  auto-approve what they match, hooks run (here: the Orca hooks), MCP servers the user configured start. The user's
  `permissions.defaultMode: "dontAsk"` is not honoured by the adapter (it falls back to `default`, logged on stderr).
* **Codex**, mode `read-only`: reading files ran without a card; creating a file asked (a PowerShell command card).
  The PC's own default was `agent-full-access` (`sandbox_mode = "danger-full-access"` in `config.toml`), which is why the
  mode is set explicitly. Still applies: execpolicy rules, hooks (`hooks.json`), the `notify` program and the MCP servers
  of `config.toml` (here `node_repl` and the bundled plugins start with the session).
* **Kiro**, `autopilot = off`: writing a file asked twice ("Write File", then "Review changes"). Kiro's own trusted-tool
  list and any "always allow" the user saved in Kiro earlier still apply (not exercised here).

* **Pi** `ask`: `read` and `ls` inside the agent folder run without a card (observed: reading a file asked nothing); a read outside the folder, every write, edit and command, and a web search ask. This is a confirmation gate, not a sandbox: Pi runs with its own isolated home and no user configuration, but a file inside the folder is read without asking, and the project's context files it finds there go into its prompt.

OpenCode's `build` mode allows edits and shell by default, and ACP has no way to read back an inline permission config, so it is
not offered. Gemini CLI 0.74.1 starts with `--acp` but needs a sign-in before `session/new`, so its modes could not be verified here.

## UI contract

See the pull request description for the exact JSON of every command and event.
