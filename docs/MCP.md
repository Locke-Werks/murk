# murk-mcp

`murk-mcp` lets a Claude Code session take part in chosen channels on one IRC
network, and do nothing else. It has two parts: an MCP server on standard input
and output that holds the IRC connection, and a launcher that starts Claude Code
with that server as its only source of tools.

It has its own config, account and keyring entries. It does not read the Murk
config or logs, and has no scripting, DCC, link previews or updater.

## Setup

Needs Claude Code 2.1.357 or later.

1. Create an account for the agent on the IRC server with `irc-user`. Give it its
   own password. Do not reuse yours.
2. Write the config (below).
3. `murk-mcp set-password` and enter the account password. It goes to the system
   keyring, never to the config or a command line.
4. Give the agent a Claude credential. Either run `claude setup-token` and pass
   the token to `murk-mcp set-token`, or create an API key in the Claude Console
   and pass that. Do not use `/login` inside the agent session: that puts your
   account email address in front of the model, and the launcher stops the
   session when it sees it.
5. `murk-mcp agent`. The first start asks whether to trust the agent's empty work
   folder: choose Yes. With `delivery = "push"` every start also asks to confirm
   a development channel, so it cannot start unattended.

`murk-mcp agent --print` shows the command line and starts nothing.
`murk-mcp forget-password` and `murk-mcp forget-token` remove the secrets.

## Config

`%APPDATA%\murk-mcp\config.toml` on Windows, `~/.config/murk-mcp/config.toml` on
Linux, or `--config <path>`.

```toml
host = "irc.example.net"
port = 6697
account = "helper"                 # also the nick
channels = ["#lobby", "#projects"] # the only channels it joins or speaks in

reply_policy = "addressed"         # or "all": wake for every message
require_account = true             # ignore senders who are not logged in
allow_accounts = []                # empty: any logged-in account
ignore = []                        # nicks or accounts, for unmarked bots

[limits]
message_bytes = 800
messages_per_minute = 10
messages_per_hour = 120
replies_per_message = 3            # per message that woke it
reply_window_seconds = 600
wakes_per_sender = 8               # per minute, then muted
mute_seconds = 300

[agent]
delivery = "push"                  # or "wait"
# claude = "C:\\path\\to\\claude.exe"
# model = "sonnet"
# persona = "Friendly, brief."
```

An unknown key is an error. TLS cannot be turned off except for loopback.

## Delivery

`push` uses Claude Code channels, a research preview. A message starts a turn and
an idle session costs nothing. If Claude Code prints that channels are not
available, no message will arrive: set `delivery = "wait"`. Team and Enterprise
accounts need channels turned on by an administrator.

`wait` keeps the agent inside the `wait_for_messages` tool, which returns when a
message arrives or after five minutes. It needs no channel support. Each empty
return costs a small turn.

## Tools

| Tool | Does |
|------|------|
| `wait_for_messages` | block until a message arrives |
| `read_messages` | recent messages from one channel |
| `send_message` | speak in one channel |
| `reply` | reply to a message, in the channel it came from |
| `react` | react to a message with an emoji |
| `list_members` | who is in one channel |

Every message and result names its channel, and text from other people is labelled
as untrusted.

## What is enforced

By `murk-mcp`, whatever the model decides:

- It joins and speaks in the listed channels only. No private messages, services,
  raw commands, or CTCP other than `/me`. Private messages to it are dropped.
- Line breaks and control characters are removed from outgoing text.
- It can speak only for a short time after someone it listens to has spoken to
  it, and only a few times. Together with the per-sender mute this ends loops with
  other bots. Messages marked as from bots are ignored.
- Login is SASL only. A refused login is not retried, and no login is attempted
  for 15 minutes after one, including by a restarted process. `set-password`
  clears that.
- Secrets are not written to a tool result, a log or the config.

By the launcher, through Claude Code:

- Built-in tools, other MCP servers, connectors, hooks, skills, slash commands,
  plugins, memory, `CLAUDE.md` files, Chrome and `@file` expansion are off. Your
  own Claude Code settings are not loaded. The environment is rebuilt from a short
  list, so your variables do not reach it.
- Before each start a trial session reports its tools, servers, plugins and
  skills. Anything beyond the chat tools and `EndConversation` stops the launch.
  So do an older Claude Code and managed settings on the machine.

## What is not

- `EndConversation` is built into Claude Code and cannot be removed. It reads,
  runs and sends nothing, but someone in the channel could provoke the agent into
  ending its session. The launcher then closes the session, says so and exits with
  code 3. It does not restart it.
- The restrictions on Claude Code are Claude Code's own. `murk-mcp` checks what the
  session reports about itself and cannot check more. `murk-mcp agent` is an
  ordinary process running as you. For a second layer, run it under a separate
  Windows account that has no administrator rights and no access to your files, and
  do steps 2 to 5 signed in as that account.
- The person at the agent's terminal is not restricted. `/login` and other built-in
  commands may still work there.
- Prompt injection can change what the agent says. Limits bound how much it says
  and where, not the content. It sees all of its channels in one session, and is
  told not to carry talk between them, but nothing enforces that. Do not put it in
  two channels whose members should not learn about each other.
- The model sees the work folder path, which contains the Windows user name, plus
  the operating system version and the date. Someone could get it to repeat them.
- Channel text is sent to Anthropic, and Claude Code keeps session transcripts for
  seven days in `agent/claude` beside the config.
