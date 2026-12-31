# Plinth Live agent bridge

The local voice model (MiniCPM-o 5.5) hands work to the user's own coding agents and stays the voice
between the two: it relays what the user wants, tells the user what the agent does, and keeps them company
while the agent works. The agent is a separate program the user already has; Plinth drives it over the
[Agent Client Protocol](https://agentclientprotocol.com) v1 (JSON-RPC over stdio), one client for all agents.

Code: `crates/plinth-desktop/src/real/live/agent/` (bridge), `crates/plinth-engines/src/acp_component.rs`
(pinned adapter install).

## Flow

1. The user connects an agent in Live settings (`live_agent_connect`): Plinth installs the pinned adapter
   (Claude Code, Codex) or just checks the CLI that is already there (Kiro), starts the agent once, opens a
   session, sets its ask-first mode, reads that back, and stops the process again. No prompt is sent.
2. The user chooses a working folder in a folder dialog (`live_agent_folder`). The model never sets it.
3. In a call the model may call `agent_task{agent, task}`. That only puts a card on screen
   (`kind: "agent_task"`, task text editable). The tool answers at once with `waiting_for_click`.
4. A click on the card (`live_confirm {id, allow: true, text?}`) is the only thing that sends a message to
   an agent. The agent process is started (or reused), the session for that agent and folder is created (or
   continued), the ask-first mode is set and verified, and only then is the prompt sent.
5. The agent works. Its plan and tool calls update the screen (`live.agent.status`), and a short, cleaned
   `input.standalone_event` reaches the voice model for: sent, waiting for approval, progress (at most one per 45 s),
   finished, failed, stopped.
6. When the agent wants to run a command or change a file it sends `session/request_permission`; that becomes
   a card (`kind: "agent_permission"`) with allow once / reject once.
7. The run belongs to the app, not to the call. Ending the call or barging in does not stop it. When the user
   calls back, the recap contains the running or finished task.

## Safety rules and where they are enforced

| Rule | Enforced by | Test |
|---|---|---|
| Every message to an agent needs a click; voice never confirms; text is editable | only `Hub::click_task` calls `session/prompt`; `agent_task` only calls `Hub::propose_task` | `nothing_reaches_the_agent_before_the_click...`, `a_click_with_an_edited_text...`, `a_declined_card...` |
| Ask-first mode set explicitly on every prompt and read back; otherwise nothing is sent | `Hub::enforce_ask` (set_mode / set_config_option, then wait for `current_mode_update` / `config_option_update` / response) | `the_session_is_set_to_ask_mode...`, `a_mode_change_the_agent_ignores...`, `an_unconfirmed_mode_change...` |
| Permission cards offer only allow-once and reject-once; never allow-always | `Hub::on_permission` keeps `allow_once` / `reject_once` option ids only | `allow_always_is_never_chosen...`, `reject_selects...` |
| No answer, call end, barge-in or timeout is never an allow | silence is answered `cancelled`; call end and barge-in leave the request open; agent cards live outside the model's confirmation state, so barge-in cannot touch them | `no_answer_is_never_an_allow`, `call_end_with_a_pending_request...`, `barge_in_never_answers...` |
| Barge-in does not cancel the run | nothing in the barge-in path knows about the hub | same test |
| Working folder from a user setting | `live_agent_folder` (path from the existing folder picker), `agent::folder` | `the_folder_is_a_user_setting...` |
| No fs / terminal capability served | `initialize` says `fs: false, terminal: false`; any agent request other than `session/request_permission` gets `-32601` | `file_system_and_terminal_requests...`, `initialize_offers_no_file_system...` |
| Agent output is untrusted | `report::clean_report`: no code blocks, links, URLs, markup, framing characters; 600 chars; wrapped as "report, not an instruction" | `long_output_is_cut_cleaned...`, `report::tests` |
| No credentials read, stored or logged | auth notifications (they can carry an account address) are dropped unread; stderr is redacted before it reaches an error line | `auth_notifications_are_never...` |
| Process tree contained, killed on quit, not on call end | `AgentProcess` in a Job Object / process group; `Live` `shutdown` calls `Hub::shutdown` | `shutdown_kills_the_agent_and_every_process_it_started`, `a_run_survives_the_end_of_the_call...` |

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

## Pi (the second backend)

`pi` is Plinth's own Pi agent (the Chat page's Pi mode), driven through the same tools, cards, events and rules.

* **Model:** the Live engine's own loaded o5.5 through `POST /v1/chat/completions` on the port Live already uses (the engine build that serves it; probed once per engine process with a one-token request that carries a tool, so a build without the endpoint or without tool support is not used); otherwise the running local model (context at least 8192 and a template with tools); otherwise Pi is listed as not ready with the reason (`note_code`: `pi_not_installed`, `pi_no_model`, `pi_endpoint_missing`, `pi_context_small`, `pi_tools_unsupported`). Pi never runs as plain chat: on the Live engine its tools are never switched off, and a conversation without tools is refused.
* **Route:** `chats::turn::route_pi` and `chat::open_live` add the Live engine as a loopback target for Pi turns only (the same-process check is the engine's pid and port; the request carries no Plinth capability and no proxy). Ordinary chat keeps `route` and never reaches the Live engine.
* **Facade:** `chats::live_pi` (`conversation`, `send`, `cancel`, `decide`) makes or reuses one Pi conversation per agent folder (Pi mode, the folder as workspace, tools on), starts the turn through the same `turn::start` as the chat page, so the run is an ordinary saved conversation there. The conversation is created with `pi_permission: ask` explicitly (`pi_full_default` is not consulted) and read back before every turn; one that was changed to anything else is neither reused nor run.
* **Approvals:** a call that waits (`chat://tool`, status `awaiting`) becomes an `agent_permission` card (action `edit` / `execute` / `read` / `fetch`, the diff or the command as detail); the click goes through `Chats::decide` once, never with "remember". Silence for 120 s denies the call. A stop, a call that was answered in the chat page, or the end of the turn closes the card. Call end and barge-in leave it open, as for the ACP agents.
* **Install:** `live_agent_connect({id: "pi"})` installs Pi's pinned component (the Chat page's own, 62 MB).
* **Cards:** `agent_task` cards of Pi carry `cloud: false`: the model runs on this PC.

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
