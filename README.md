<div align="center">

```
        ·       ·       ·       ·       ·
   ╭──────────╮                  ╭──────────╮
   │  agent   ●━━━━ set status ━●  store    │
   ╰──────────╯                  ╰──────────╯
        ·       ·    sirens     ·       ·
```

# sirens

**a live map of the agents you are running, and a canvas any of them can draw on**

[install](#install) · [the agent map](#the-agent-map) · [drawings](#drawings) · [development](#development)

</div>

sirens is two terminal tools that share one idea: the picture should live next to the work, not in chat scrollback.

| command | for | what you get |
| --- | --- | --- |
| [`sirens agents`](#the-agent-map) | you, with several agents running in [tuios](https://github.com/Gaurav-Gosain/tuios) | A map of every agent pane: who started whom, who is working, who needs you, who is messaging whom. Click a card to jump to its pane. |
| [`sirens new`, `add-node`, `add-edge`, `render`, `watch`](#drawings) | an agent explaining a system | A drawing the agent writes as a JSON file, printed as text in its chat, opened as a board in yours. |

Not a desktop app. Not a Mermaid renderer. Not a pane manager. It reads tuios and draws; the only thing it ever does to your panes is focus one when you ask.

## Install

You need Rust 1.88 or newer.

```bash
cargo install --git https://github.com/h-Benitez13/sirens
```

or, from a checkout:

```bash
cargo install --path .
```

`sirens` lands on your PATH. There is no account and no Node package (the npm name `sirens` is someone else's). The agent map also needs [tuios](https://github.com/Gaurav-Gosain/tuios) on your PATH; it was built against 0.13.3.

## The agent map

```bash
sirens agents
```

One card per agent pane, grouped by session. A card shows the agent's name and state, and the subagents it is running sit under it. It updates itself: no refresh key, and no polling of tuios.

Excerpt of `sirens agents --file tests/agents_fixture.json --once --mail-file tests/ring_fixture.json --width 100` (synthetic data, so you can reproduce it):

```text
 snapshot · 17 agents · 6 sessions · ▲ 2 need you                                         agent map
╭─ session · alpha ────────────────────────────────────────────────────────────────╮
│                                                                                  │
│ ┌ ● Orchestrator ──────┐                                                         │
│ │ working              │┏━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓                         │
│▶│ ▸ 9 children         │◀━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓┃                         │
│╏│                      │                              ┃┃                         │
│╏└──────────────────────┘                              ┃┃                         │
│╏  ┌─────────▲━━━┓─────────────────────────┐           ┃┃                         │
│╏  │         ┗━━━▼                         ▾           ┃┃                         │
│╏  │ ┌ ● Login redirect fix ┐  ┌ ○ Billing page tests ┐┃┃                         │
│╏  │ │ working              │  │ idle                 │┃┃                         │
│╏  │ └──────────────────────┘  └──────────────────────┘┃┃                         │
                                                      ⋮
────────────────────────────────────────────────────────────────────────────────────────────────────
  nothing selected

 RECENT INTERACTION metadata only, message bodies are never read · delegate, fan and send-keys le…
   1s ago  msg Closed pane (gone) → Orchestrator                                   claimed ○ faded
   2s ago  msg Research → you                                                      proven  ○ faded
   3s ago  ask Orchestrator → Beta lead                                            proven  ● on map
   4s ago  msg Carryover from alpha → Orchestrator                                 proven  ● on map
   5s ago  msg Scratch analysis → Orchestrator                                     claimed ● on map
   6s ago  msg Login redirect fix → Orchestrator                                   proven  ● on map
   7s ago  msg Orchestrator → Login redirect fix                                   proven  ● on map
```

### Reading it

| you see | it means |
| --- | --- |
| `●` `○` `✓` `▲` | working, idle, done, needs input |
| square card, round card | an agent pane, a running subagent |
| thin line with `▾` | spawned by the card it leaves |
| heavy line with an arrow | a message or ask, sender to recipient |
| dashed heavy line | the sender is only a claim: tuios could not prove who sent it |
| `● live` / `○ reconnecting` | the link to tuios (`snapshot` for a saved file) |

A card that changes, or appears, flashes for a moment. Cards already on screen never move when another agent starts or stops.

### Keys and mouse

| input | does |
| --- | --- |
| arrows, Tab, Shift-Tab, click | select a card |
| Enter, a second click on the selected card, or the jump button | jump to its pane |
| `n` | select the next agent that needs input |
| `i` | show or hide message lines |
| `f` | show or hide the feed |
| PgUp, PgDn, Home, End, wheel | scroll |
| `r` | read again now |
| Esc, `q` | clear the selection, quit |

Jumping runs `tuios focus-window --session S WINDOW`, then `tuios switch-session S` when the pane is in another session. Both need tuios's `admin` grant, which only you can approve, outside tuios.

### Messages between agents

When an agent writes to another (`send-agent-message`, `ask-agent`) the map draws a heavy line from sender to recipient. It starts bright, fades over 30 s and is gone at 60 s. Lines are routed around the cards, so one never runs through a card. Select a card and its lines stay bright while the rest dim. A child whose parent is in another session gets a light spawn line from that parent.

Under the map, a feed lists the last seven interactions, newest first: age, sender, recipient, `msg` or `ask`, `proven` or `claimed`, and whether its line is still on the map. Mail to the person reads `→ you` and draws no line. A pane that has closed reads `(gone)`. Click a row to select its sender.

### What it reads, and what it does not

- **Message text is never read.** The parser keeps who, to whom, when and whether the sender is proven. It has no field for the body or the subject, and a test feeds it a ring full of sentinel text to prove none of it reaches a struct, a debug string or a frame.
- **Nothing is marked read.** It reads each session's mail ring with `tuios read-agent-messages --json` and never passes `-w`.
- **Read-only, enforced in code.** The only tuios verbs it can run are `list-agents`, `list-windows`, `subscribe`, `read-agent-messages`, and, for a jump, `focus-window` and `switch-session`. A test pins the list.
- **It cannot see everything.** `delegate`, `fan`, `send-keys` and queued prompts leave no trace in the mail ring, so an empty feed does not mean no coordination. The ring lives in tuios's memory, so history starts with whatever it holds when you open the map.

### How it stays current

It subscribes to tuios's event stream. A burst of events (twenty in a few milliseconds is one burst) becomes one `list-agents` read, and the affected session's mail ring is read once. An `agent-state` change also triggers that read, because an ask makes no event of its own. If the stream drops, it reconnects from the last event it saw and reads again.

### Run it as a tuios plugin

`tuios-plugin/` opens the map in its own workspace, so it never covers a working pane. It runs the built binary, so build first:

```bash
cargo build --release
tuios plugins install ./tuios-plugin
tuios plugins approve local.sirens-agents --grant admin   # needed to jump; run outside tuios
```

Then add a palette action for the plugin (see tuios's plugin docs). `SIRENS_BIN` points the plugin at another binary.

### Without a terminal

```bash
sirens agents --file list.json                      # a saved `tuios list-agents --all-sessions --json`
sirens agents --file list.json --once --width 100   # print one text frame and exit
sirens agents --file list.json --once --mail-file ring.json   # include the feed and lines
sirens agents --debug-clicks                        # show where each click landed
```

## Drawings

A drawing is a JSON file an agent writes. Nodes are the actors, edges are the steps, and a node can point at a file and a line. The canvas is [rataflow](https://github.com/furkankly/rataflow): a dotted board, handles, step edges, a minimap.

```
  Login flow

  Nodes:
    form — Login form
    api — Auth API

  Edges:
    form --POST /login--> api
    api <..invalid..> form
```

That text frame is what shows up in the agent's own chat. The board is the same file, opened beside it.

### Draw

From any directory, including inside a Claude, Codex or Pi session:

```bash
sirens new drawings/flow.json --title "Login flow"
sirens add-node drawings/flow.json --id form --label "Login form" --file src/login.ts --line 12
sirens add-node drawings/flow.json --id api --label "Auth API" --file src/auth.ts --line 40
sirens add-edge drawings/flow.json --from form --to api --label "POST /login"
sirens add-edge drawings/flow.json --from api --to form --label "invalid" --style return
sirens render drawings/flow.json
```

`render` prints one frame and exits. That is the command an agent should run inside its own session; it does not take over the terminal. Tell the agent this, until the skill exists:

> Use the `sirens` CLI. Do not paste Mermaid. Write a drawing in this repo. Pass `--file` and `--line` when you can tie a node to code. Run `sirens render`. Do not run `sirens watch`.

### The board

```bash
sirens watch drawings/flow.json
```

This opens the canvas in the terminal you started it in. `q` quits, `f` fits the graph, drag empty space to pan. `watch` does not create a pane and does not know tmux, tuios or iTerm. To see the board next to the chat, run it in a second terminal.

### The file

```json
{
  "title": "Login flow",
  "nodes": [
    { "id": "form", "label": "Login form", "file": "src/login.ts", "line": 12 }
  ],
  "edges": [
    { "from": "form", "to": "api", "label": "POST /login", "style": "call" }
  ]
}
```

`style` is `call` or `return`. A drawing holds 12 nodes. A bad edit does not write the file. A repo is not required: a JSON file is the whole drawing. Missing `file` and `line` anchors do not block the canvas; they mean the drawing is not tied to a checkout yet.

## Not yet

These commands exist so the surface is stable. They exit 2 and say so.

| command | what it will be |
| --- | --- |
| `sirens mcp` | the same program, as tools an agent can call |
| `sirens install` | register those tools with the agents already on the machine |

Selecting an edge and seeing the diff for that line is the next slice for drawings. The file already has the hook: `file` and `line`.

## Development

```bash
cargo test                      # includes the agent map, against a fake `tuios`
cargo clippy --all-targets
UPDATE_GOLDEN=1 cargo test      # rewrite the golden frames after a deliberate layout change
```

All fixtures under `tests/` are synthetic. The stream tests run the real reader and loader threads against a fake `tuios` script, so they cover bursts, noise, gaps, reconnects and the child process being killed. `SIRENS_TUIOS` names another binary to use in place of `tuios`.

## Why it looks like this

Agents explain systems by pasting a diagram into chat. The diagram dies with the scrollback and does not point at the code. sirens keeps the drawing in a file next to the checkout: the text frame is for the agent session, the board is for you, same file, no second app.

The agent map answers a different question, "what are all my agents doing right now", and it draws straight into the terminal buffer rather than through rataflow, which has no per-session boxes or stable card positions. The blue on a selected drawing edge, and the dotted return, are the only opinions about ink on the board. The rest of that chrome belongs to rataflow. We did not invent another canvas.

## License

MIT.
