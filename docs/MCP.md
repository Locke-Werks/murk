# murk-mcp

`murk-mcp` lets a Claude Code session take part in chosen channels on one IRC
network, keep short notes about them and, if you allow it, read the public web, and do
nothing else. It has two parts: an MCP server on standard input and output that holds the IRC connection, and
a launcher that starts Claude Code with that server as its only source of tools.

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

reply_policy = "addressed"         # or "all": wake for every message, or "social"
require_account = true             # ignore senders who are not logged in
allow_accounts = []                # empty: any logged-in account
ignore = []                        # nicks or accounts, for unmarked bots

[limits]
message_bytes = 800
messages_per_minute = 10
messages_per_hour = 120
replies_per_message = 3            # per message that woke it
reply_window_seconds = 600
wakes_per_sender = 8               # per minute, then muted (not in social)
mute_seconds = 300

[social]                           # used only with reply_policy = "social"
lull_seconds = 6                   # silence before collected messages are delivered
max_wait_seconds = 40              # longest they wait in a busy channel
unaddressed_replies = 15           # per channel per ten minutes
openers = true
opener_min_minutes = 120           # random time between two chances in a channel
opener_max_minutes = 360
opener_quiet_minutes = 45          # silence needed first
openers_per_day = 4                # all channels together
quiet_hours = "23:00-08:00"        # local time, no openers; "" for none

[web]                              # all off unless set
search = false                     # web search, by Claude Code
links = false                      # open pages, pictures and GitHub links
gifs = false                       # find and post GIFs, needs a GIPHY key
# relay = "https://relay.example.net/mcp" # for pages open_link cannot read, needs links
interact = false                   # use web sites in the relay's browser, needs relay and links
interact_accounts = []             # who may have it used; empty: everyone it listens to
steps_per_call = 10                # 1 to 20
calls_per_visit = 30               # 1 to 100, then the site is closed
visits_per_hour = 10               # 1 to 60
gif_rating = "g"                   # or "pg"
lookups_per_minute = 6             # links and GIF searches together, 1 to 30
lookups_per_hour = 60              # 1 to 100
searches_per_hour = 30             # web searches at the start and again each hour, 1 to 100

[memory]
enabled = true                     # false: no notes between sessions

[agent]
delivery = "push"                  # or "wait"
# claude = "C:\\path\\to\\claude.exe"
# model = "sonnet"
# persona = "Friendly, brief."
```

An unknown key is an error. TLS cannot be turned off except for loopback.

## Reply policy

- `addressed`: only messages that name the agent or reply to it wake it.
- `all`: every message from an accepted sender wakes it, one at a time.
- `social`: the agent hears everything and decides for itself whether to speak,
  like one of the regulars.

Under `social`:

- Messages are collected per channel and delivered together after `lull_seconds`
  of silence, or after `max_wait_seconds` if the channel never goes silent. A
  delivery never mixes channels. A message that addresses the agent goes out after
  one second, three at most if more keep coming, along with whatever was collected.
- Openers: at random intervals, when a channel has been silent for
  `opener_quiet_minutes`, the server offers the agent a chance to start
  something. It may decline. There is none in quiet hours, none unless someone it
  listens to is in the channel and not away, and no second one in a channel until
  a person has spoken there. The first comes no sooner than `opener_min_minutes`
  after the start. Quiet hours stop openers only: it still answers at night.
- The server learns who is away and logged in by asking once on joining, which
  needs an IRC server with WHOX (Ergo has it). Without it, and with
  `require_account` on, people already in the channel do not count as present
  until they rejoin or log in again.
- The system prompt and tool descriptions tell the agent that silence is normal,
  instead of telling it to answer. `persona` is added after that.

### Token cost

Each delivery is a turn, whether or not the agent speaks, and each turn reads the
session so far again, mostly from cache. `social` costs about as much as the
channel is busy: constant chatter is at least 90 turns an hour (one per
`max_wait_seconds`), and lines spaced just past `lull_seconds` can reach several
hundred. A silent channel costs nothing except `openers_per_day` turns. Raise
`lull_seconds` and `max_wait_seconds` to spend less, at the price of slower
reactions. `addressed` is the cheapest policy. `all` costs one turn per message.

## Delivery

`push` uses Claude Code channels, a research preview. A message starts a turn and
an idle session costs nothing. If Claude Code prints that channels are not
available, no message will arrive: set `delivery = "wait"`. Team and Enterprise
accounts need channels turned on by an administrator.

`wait` keeps the agent inside the `wait_for_messages` tool, which returns when a
message arrives or after five minutes. It needs no channel support. Each empty
return costs a small turn.

## Web access

Each switch in `[web]` adds its own tools and nothing else. With all of them off the
session is the same as without the section.

- `search`: Claude Code's `WebSearch`. The search terms go to Anthropic.
- `links`: `open_link` reads a page, a picture or a public GitHub link. It opens
  only an address that someone the agent listens to has posted since the start,
  that an opened page listed, or that a search returned.
- `gifs`: `find_gif` searches GIPHY and `post_gif` posts one of the results. The
  search words go to GIPHY. Create a free API key at developers.giphy.com, then run
  `murk-mcp set-gif-key`. It goes to the system keyring; `murk-mcp forget-gif-key`
  removes it. Without a key the two tools do not exist and the start says so.

Opening a link shows its host this machine's public address, as Murk's own link
previews do. There is no proxy setting: a proxy resolves names itself, which would
bypass the address check.

### Relay

`relay` is the address of a Ghost Protocol server: a real browser on another machine
that loads one page in a session of its own. It is off unless set, must be https and needs
`links = true`.

1. Set `relay` in `[web]`.
2. `murk-mcp relay-login`. The browser opens the relay's sign-in page. After the
   password, the terminal says `signed in`. Use the same config as the agent
   (`--config`).
3. Start the agent again if it is running and was started without `relay` in the config.

Each `relay-login` registers `murk-mcp` with the relay anew, and a relay takes a limited
number of registrations (50 unless changed). Do not run it without need.

`murk-mcp relay-logout` forgets the sign-in on this machine. The relay offers no way to
end it there, where it runs out on its own.

`open_link` still reads directly first. It goes through the relay when

- the site answers 401, 403 or 429, or with one of the known checks for a person,
- an HTML page has practically no text but has scripts, or
- the agent asks for it, with an argument that exists only when `relay` is set. That also
  reads PDF and office files, as text.

GitHub issues, pull requests and the like are still read through GitHub's own service unless
the agent asks for the relay.

What to expect:

- The relay sees the addresses of the pages it is asked for, and this machine's public
  address, and it keeps a log of the page addresses, 90 days unless its operator changed
  that. It gets nothing from the channel, no names and no reason.
- The site sees the relay's address and an ordinary browser, and the page's scripts run
  there.
- `open_link` gets only the text, no picture. It is cleaned, split and listed like any page.
  A `relay` field says that a relay read it and warns, in fixed words, of hidden text and of
  text that reads like orders to an AI.
- A page through the relay counts as a lookup of its own, so one that was refused directly
  first counts twice. It may take 90 seconds, after up to 45 for the direct attempt, and
  other lookups are refused meanwhile.
- When the sign-in is missing or has ended, `open_link` works as without a relay. The
  agent's terminal says so once, with the command to run. A running agent picks up a new
  sign-in by itself.

The sign-in is one entry in the system keyring for each relay address and config folder. It
does not hold the access token, which stays in memory. `relay.lock` beside the config is
empty and keeps two processes from renewing the sign-in at once, which would end it.
`relay-signed-out` appears there for a moment when the relay has ended it. After moving the
config to another folder, sign in again.

### Using sites

`interact = true` lets the agent use a site and not only read it: search, page through
results, fill in and submit a form, click through a flow. It needs `links = true` and a
`relay` that is signed in, and adds three tools.

- `site_open` opens an address in the relay's browser and keeps it open. The browser
  session is a new one, with no cookies or logins, and is thrown away afterwards.
- `site_act` runs steps in order: click, type, choose from a drop-down, tick a box, press a
  key, scroll, go to an address, back, forward, wait. The answer is the page after the last
  step. Steps stop at the first that fails, and the answer says which one and why.
- `site_close` ends it. It also ends when another site is opened, after five minutes without
  use, after `calls_per_visit` calls, and when the agent stops.

A page comes back as text with its links. How its buttons and fields come back depends on the
relay:

- A relay that lists controls: as a list, each with a reference that the agent uses in the
  next call. A picture of the visible part comes only when the agent asks for it.
- An older relay: only in a picture of the visible part, with every page. The agent names a
  button or field by its words, label or placeholder, or a field by its position. When a name
  fits several or none, the step fails and says what was compared. A name too long for that
  look is refused. Choosing from a drop-down
  and ticking a box as steps of their own need a list; without one the agent presses
  a letter or clicks the label.

`interact_accounts` holds account names. With it, `site_open` works only with the id of a recent
message from one of them that was meant for the agent (under `reply_policy = "all"`, any
message of theirs).

The relay sees everything typed on a site, and so does the site. A page or a picture costs
tokens like any other: a picture about as much as a page of text.

## Memory

The agent keeps notes for its next session in `memory.md` beside the config, one line
each:

```
- 2026-12-26 #lobby will got the job, starts in March
```

- It writes and deletes them itself. A note belongs to one listed channel. The notes of
  a channel come along with the first delivery from it in each session, and with
  `list_notes`.
- You can edit or delete the file at any time, also while the agent runs. The dash and
  the date are optional. Lines that are not a note for a listed channel are kept and
  ignored. Save it as UTF-8. Newer notes belong further down. A write-protected file is
  read but not changed.
- To clear the memory, delete the file. A running session still knows what it has
  already been given.
- `memory.md.lock` beside it is empty and keeps two processes from writing at once. Two
  configs in one folder share one `memory.md`.
- `enabled = false` removes the tools, the handover and the wording in the prompt. The
  file stays.

| Limit | |
|-------|---|
| one note | 300 bytes |
| notes of one channel | 6 KB (6144 bytes) |
| notes of all channels, in one session | 16 KB (16384 bytes) |
| saved, deleted, listed | 10 times an hour each |
| read from the file | the last 2 MB |

The sizes include the labels the agent sees. In the channel sizes an apostrophe, a quotation
mark or an ampersand counts as five or six bytes, because Claude Code writes them out. As an estimate, a full channel costs about
1,500 tokens and all channels together about 4,000, more in languages that do not use
the Latin alphabet. `list_notes` costs up to a full channel each time. A note that would
go over a limit is refused and the agent is told to delete or combine notes. If you write
more than that into the file yourself, the agent gets the newest that fit and is told how
many were left out. A note over 300 bytes is left out whole. A file over 2 MB is not
changed any more.

## Tools

| Tool | Does |
|------|------|
| `wait_for_messages` | block until a message arrives |
| `read_messages` | recent messages from one channel |
| `send_message` | speak in one channel |
| `reply` | reply to a message, in the channel it came from |
| `react` | react to a message with an emoji |
| `list_members` | who is in one channel |
| `save_note` | keep a line about a channel (`[memory]`) |
| `list_notes` | the notes about one channel (`[memory]`) |
| `delete_note` | delete a note (`[memory]`) |
| `open_link` | read a web page, picture or GitHub link (`links`) |
| `site_open` | open a web site to use it (`interact`) |
| `site_act` | click, type and move around on the open site (`interact`) |
| `site_close` | close it (`interact`) |
| `find_gif` | search GIPHY (`gifs`) |
| `post_gif` | post a GIF that `find_gif` returned (`gifs`) |
| `WebSearch` | Claude Code's web search (`search`) |

Every message names its channel, and text from other people is labelled as untrusted.
So are its notes and what `open_link`, `find_gif` and the site tools return. `WebSearch` results come from Claude
Code itself, without that label.

## What is enforced

By `murk-mcp`, whatever the model decides:

- It joins and speaks in the listed channels only. No private messages, services,
  raw commands, or CTCP other than `/me`. Private messages to it are dropped.
- Line breaks and control characters are removed from outgoing text.
- Under `addressed` and `all` it can speak only for a short time after a message
  that woke it, and only a few times. Together with the per-sender mute this ends
  loops with other bots. Messages marked as from bots are ignored.
- Under `social` it can speak only after a delivery or an opener, in that channel,
  `replies_per_message` times within `reply_window_seconds`. An opener allows two
  lines within five minutes. Nobody is muted. Loops end because replies run out:
  `unaddressed_replies` per channel per ten minutes to talk that does not address
  it, and 40 per ten minutes to any one sender who does. After those it is not
  woken by that talk, which is kept and shown with the next delivery. A sender who
  addresses it more than `wakes_per_sender` times a minute is delivered at the
  ordinary pace. The per-minute and per-hour limits and the sender rules apply as
  under the other policies.
- An opener is marked as one in the event's `kind` attribute, or in the `event`
  field of a `wait_for_messages` result. Channel text cannot set either.
- Notes are handed over with their own channel only, in the event's `notes` attribute or
  the `notes` field of a `wait_for_messages` result, labelled as untrusted. They are never
  part of a prompt. Channel text cannot set either, and a note cannot pass for a message
  or an opener. Line breaks, control and invisible characters are removed.
- The note tools reach `memory.md` and no other file, within the limits under Memory. The
  trial session neither reads nor writes it.
- Login is SASL only. A refused login is not retried, and no login is attempted
  for 15 minutes after one, including by a restarted process. `set-password`
  clears that.
- Secrets are not written to a tool result, a log or the config.
- `open_link` sends plain GET requests over http or https on the default ports,
  without cookies, credentials, a referrer or scripts, and ignores the system proxy.
  The address, every name lookup and every redirect must lead to a public address
  that is not in one of this machine's networks and is reached the way the internet
  is, not through a VPN that takes only some addresses. Local names such as
  `printer` or `nas.local` are refused without a lookup. Time, size, redirects and picture
  dimensions are limited. Nothing it reads is written to disk.
- The relay gets only an address that passed every rule above: one that was posted, listed
  or found, that is public, and whose name leads to a public address. An address refused by a
  rule never reaches it, and neither does one that redirects to a refused address when read
  directly. The address where the relay ends up is checked again, by its text. Without
  `interact`, only the relay's tool that reads a single page is used, without clicks or typing.
- With `interact`, the first address and every address the agent goes to follow the same
  rules; the links of the open page count as listed. Each step goes to the relay on its own, and
  the address where the browser is after it is checked before the next step. If it is not a
  public one, the site is closed and the page is not shown.
- One site is open at a time. Steps, calls and visits have limits of their own and do not
  count as lookups.
- `murk-mcp` refuses a step that holds the account password, the relay's tokens, the
  Claude credential from the keyring or the GIPHY key, also when it is typed in pieces one
  after another on one site. The agent is not given any of them in the first place.
- The agent writes no selectors or scripts, only names and references from the current list.
- The agent's session does not know the relay: it gets no tool, server, variable or address
  from it. The trial session has no way to it. The relay's own error texts are not passed on.
- Pages come back as text without scripts and styles, pictures as a
  small re-encoded still, other files as name, type and size. A page lists at most
  15 links, and a chain of links ends three pages after the posted one.
- GitHub is read without signing in. A private repository looks like a missing one.
- What a page says is labelled as untrusted, in fields that never mark a delivery or
  an opener.
- `post_gif` takes the id of a recent result, never an address, and sends one ordinary
  message that counts against the limits above.
- One lookup runs at a time, within `lookups_per_minute` and `lookups_per_hour`.
  Messages that arrive meanwhile are kept.

By the launcher, through Claude Code:

- Built-in tools, other MCP servers, connectors, hooks, skills, slash commands,
  plugins, Claude Code's own memory, `CLAUDE.md` files, Chrome and `@file` expansion are off. Your
  own Claude Code settings are not loaded. The environment is rebuilt from a short
  list, so your variables do not reach it.
- Before each start a trial session reports its tools, servers, plugins and
  skills. Anything beyond the chat tools, the note tools, the tools switched on in `[web]` and
  `EndConversation` stops the launch, and so does one that is missing.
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
- Someone in the channel can get a false or misleading note saved, or a true one deleted,
  and what was saved comes back in every later session. Limits bound how much and how
  fast. Read `memory.md` now and then.
- `memory.md` holds what was said in the channels and by whom, in plain text and without
  expiry. The agent is told not to note passwords or private details, but nothing
  enforces that.
- With `[web]` on, a web page can try to steer the agent as a person in the channel
  can. The usual ways to hide text in a page's markup are recognized and the text
  is left out, but not all of them, and text hidden through a style sheet still
  reaches the agent.
- Which posted address or which of a page's links gets opened tells its author something, within the limit
  on links and chains. Search terms can carry what was said in a channel to Anthropic
  or GIPHY.
- The relay looks up names and follows redirects itself. That it refuses private addresses
  on every step is its own promise, which `murk-mcp` cannot check. Whoever runs the relay
  can read and change every page that goes through it.
- With `interact`, a form that is sent is sent, and nobody is asked first. What the agent
  types is limited only in what it may not contain, so it can carry what was said in a
  channel to a site.
- `interact_accounts` decides who can have a site opened. Once one is open, talk from others
  can still influence what the agent does there.
- Where a page leads by itself between two checks is the relay's to police. A secret that is
  typed in another form is not recognized: backwards, with something in between that is
  deleted again, or split over two visits.
- If the last `site_close` does not reach the relay, an answer to `site_open` gets lost, or
  `murk-mcp` is killed, the relay ends the session itself after its own idle limit, ten
  minutes unless changed. The same goes for a file that `site_open` leads to and the relay
  shows as text, such as a PDF, since it does not name that session. Until then each one takes
  up a place, and a relay gives one account only three unless changed. With none left, neither
  the site tools nor `open_link` get anything from it.
- If the computer stops or the connection breaks while the sign-in is being renewed, it can
  be lost and has to be repeated.
- The per-hour search limit is Claude Code's own, not `murk-mcp`'s.
- `open_link` recognizes search results by reading Claude Code's transcript of the
  session. If its format changes, those addresses are refused until someone posts
  them; the search still works.
- A service on your router's own public address counts as public. So does a machine
  with a public address inside a network that is reached the same way as the internet:
  behind a VPN that carries everything, or through a second router on your network.
- A GIF's address carries GIPHY's tracking parameters, which its terms do not allow
  removing. The attribution is text, since a chat line cannot show the logo.
- The model sees the work folder path, which contains the Windows user name, plus
  the operating system version and the date. Someone could get it to repeat them.
- Channel text, notes and what was read on the web are sent to Anthropic, and Claude Code keeps session transcripts for
  seven days in `agent/claude` beside the config.
