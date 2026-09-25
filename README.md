# sirens

A terminal canvas any coding agent can draw on. Agents add nodes (labeled, with optional `file:line` anchors) and edges between them to sketch a system — flows, call graphs, architecture — as a single JSON file that can be rendered as a plain-text frame in chat. Later, selecting part of a drawing will show the agent the diff that selection points to. This first slice is just the drawing file and the one-frame render.

## Commands

```
sirens new <path> --title <title>
sirens add-node <path> --id <id> --label <label> [--file PATH] [--line N]
sirens add-edge <path> --from <id> --to <id> --label <text> [--style call|return] [--file PATH] [--line N]
sirens render <path>
```

`render` prints the title, each node, and each edge — call edges as `from --label--> to`, return edges as `from <..label..> to` — with `(file:line)` anchors when present. A drawing holds at most 12 nodes. Failed edits never write the file.

Not in this slice: `sirens watch` (live rataflow rendering), `sirens mcp` (running as an MCP server), and `sirens install` (agent config registration). They exit with code 2 and a clear message.

## Install from source

```
cargo install --path .
```
