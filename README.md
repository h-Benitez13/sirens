<div align="center">

```
        ·       ·       ·       ·       ·
   ╭──────────╮                  ╭──────────╮
   │  agent   ●━━━━ set status ━●  store    │
   ╰──────────╯                  ╰──────────╯
        ·       ·    sirens     ·       ·
```

# sirens

**the terminal canvas any coding agent can draw on**

Claude. Codex. Gemini. Pi. A shell script. If it can run a command, it can draw.

[install](#install) · [draw](#draw) · [the board](#the-board) · [the agent map](#the-agent-map-tuios)

</div>

sirens is a drawing your agent writes, and a board you open in the terminal. Nodes are the actors. Edges are the steps. A node can point at a file and a line. The canvas is [rataflow](https://github.com/furkankly/rataflow): a dotted board, handles, step edges, a minimap. Not a desktop app. Not a Mermaid renderer. Not a pane manager.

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

A second command, `sirens agents`, draws something else: a live map of the agents running in your [tuios](https://github.com/Gaurav-Gosain/tuios) sessions. See [the agent map](#the-agent-map-tuios).

## Install

You need Rust.

```bash
cargo install --git https://github.com/h-Benitez13/sirens
```

Or from a checkout:

```bash
cargo install --path .
```

`sirens` lands on your PATH. There is no account, no desktop app, and no Node package. The npm name `sirens` is someone else's.

## Draw

From any directory, including a Pi, Claude, or Codex session:

```bash
sirens new drawings/flow.json --title "Login flow"
sirens add-node drawings/flow.json --id form --label "Login form" --file src/login.ts --line 12
sirens add-node drawings/flow.json --id api --label "Auth API" --file src/auth.ts --line 40
sirens add-edge drawings/flow.json --from form --to api --label "POST /login"
sirens add-edge drawings/flow.json --from api --to form --label "invalid" --style return
sirens render drawings/flow.json
```

`render` prints one frame and exits. That is the command an agent should run inside its own session. It does not take over the terminal.

Tell the agent this, until the skill exists:

> Use the `sirens` CLI. Do not paste Mermaid. Write a drawing in this repo. Pass `--file` and `--line` when you can tie a node to code. Run `sirens render`. Do not run `sirens watch`.

## The board

```bash
sirens watch drawings/flow.json
```

This opens the canvas in the terminal you started it in. `q` quits. `f` fits the graph. Drag empty space to pan.

sirens does not create a pane. `watch` does not know Herdr, tmux, or iTerm. If you want the board and the chat at the same time, run `watch` in a second terminal. The host does that. sirens just draws. The one exception is `sirens agents` below, which reads tuios.

A repo is not required. A JSON file is the whole drawing. `--file` and `--line` are how a node points at code. Missing anchors do not block the canvas. They mean the drawing is not tied to a checkout yet.

## The agent map (tuios)

```bash
sirens agents
```

A read-only map of every agent pane across your [tuios](https://github.com/Gaurav-Gosain/tuios) sessions: one node per agent, grouped by session, with spawn edges and running subagents under their parent. It updates itself: it listens to tuios's event stream (`tuios subscribe`) and re-reads `list-agents` once after each burst of changes, so a new agent, a closed pane, a state change or a subagent shows up with no key press, and cards that are already on screen stay where they are. If the stream drops it reconnects and re-reads. Select a card with arrows, Tab or a click; Enter or a second click jumps to its pane. `r` forces a read, `q` quits. It needs tuios on your PATH.

| key | does |
| --- | --- |
| arrows, Tab, Shift-Tab, click | select a card |
| Enter, or a second click on the selected card, or the jump button | jump to its pane |
| `n` | select the next agent that needs input |
| `i` | show or hide message lines |
| `f` | show or hide the feed |
| PgUp, PgDn, Home, End, wheel | scroll |
| `r` | read again now |
| Esc, `q` | clear the selection, quit |

Jumping runs `tuios focus-window --session S WINDOW`, then `tuios switch-session S` if the pane is in another session. Both need tuios's `admin` grant, which only you can approve, outside tuios.

### Run it as a tuios plugin

`tuios-plugin/` is a tuios plugin that opens the map in its own workspace, so it never covers a working pane. It runs the built binary, so build first:

```bash
cargo build --release
tuios plugins install ./tuios-plugin
tuios plugins approve local.sirens-agents --grant admin   # needed to jump; run outside tuios
```

Then add a palette action for the plugin (see tuios's plugin docs). `SIRENS_BIN` points the plugin at another binary.

### Messages between agents

When one agent writes to another (`send-agent-message`, `ask-agent`), the map draws a heavy line from sender to recipient with an arrow at the recipient. It fades over 30 s and is gone at 60 s. A dashed line means tuios could not prove who sent it (the sender is only a claim). A child whose parent is in another session gets a light spawn line from the parent. The lines are routed around the cards, so they never cross one. `i` hides or shows the message lines; selecting a card keeps its lines bright and dims the others.

Under the map a feed lists the last seven interactions, newest first: how long ago, sender, recipient, `msg` or `ask`, `proven` or `claimed`, and whether the line is still on the map. Mail to the person reads `→ you` and has no line; a pane that has closed reads `(gone)`. Click a row to select its sender. `f` hides the feed, and it hides itself on a terminal under 36 rows.

What it reads: `tuios read-agent-messages --json` on one session's mail ring after that session sees news (an `agent-message` event, or an `agent-state` change, since an ask makes no event of its own). It keeps who, to whom, when and whether the sender is proven. **Message text and subjects are never read: the parser has no field for them.** It never passes `-w`, so nothing is marked read. What it cannot see: `delegate`, `fan`, `send-keys` and queued prompts leave no trace in the ring. The ring lives in tuios's memory, so history starts at whatever it holds when you open the map.

### Without a terminal

`sirens agents --file list.json` reads a saved `list-agents` JSON file instead of asking tuios. `sirens agents --once` prints one text frame and exits, with `--width N` to pick the width. Add `--mail-file ring.json` (a `read-agent-messages --json` file) and the frame includes the feed and the lines. `--debug-clicks` shows where each click landed in the hint bar.

## What an agent writes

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

`style` is `call` or `return`. A drawing holds 12 nodes. A bad edit does not write the file.

## Not yet

These commands exist so the surface is stable. They exit 2 and say so.

| command | what it will be |
| --- | --- |
| `sirens mcp` | the same program, as tools an agent can call |
| `sirens install` | register those tools with the agents already on the machine |

Selecting an edge and seeing the diff for that line is the next slice. The file already has the hook: `file` and `line`.

## Why it looks like this

Agents explain systems by pasting a diagram into chat. The diagram dies with the scrollback, and it does not point at the code. sirens keeps the drawing in a file next to the checkout. The text frame is for the agent session. The board is for you. Same file. No second app.

The blue on a selected edge, and the dotted return, are the only opinions about ink. The rest of the chrome belongs to rataflow. We did not invent another canvas.

## License

MIT.
