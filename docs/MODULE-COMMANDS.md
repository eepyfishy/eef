# Module commands

What a [module](MODULE-LINK.md) such as eve may do through the jobs it asks for,
command by command. Two lists decide, and the stricter answer counts:

| List | Says | Set by | Kept |
|---|---|---|---|
| on this node | what modules may do **on** a node, also modules that run elsewhere | the person at that PC | there, in `module-commands.json` beside its config |
| from this node to others | what a node's modules may ask **of the other nodes** | the owner at the coordinator | `data/module-commands.json` |

Work a module asks for on the node it runs on needs only the first list.

Each command is `allow`, `ask` or `off`:

- `allow`: the job starts without anyone being asked. All its parts need it.
- `ask`: the job waits for the owner's yes. Everything starts here.
- `off`: eef refuses.

The commands are a node's capabilities, such as `system.info`,
`screen.capture`, `process.exec` or `llm.infer`; files are `filesystem.read` and
`filesystem.write`. They come from what the connected nodes can do, so a new
capability is there by itself. Pipelines, workload sessions, transfers between
nodes and updates of eef are never a module's to ask for: they carry other work
inside them or change eef. A list opens nothing by itself: the node's own
permissions (`eefn permissions`) still decide what works at all.
`allow` for `process.exec` lets the module start whatever that node's own
permissions let it start.

## From one node to others

The first of these that says something decides: the node itself (`node:<id>`),
its [groups](NODE-GROUPS.md) (`group:<id>`, the last group id first), then
`everyone`, which means the owner's own nodes. After that it is `ask`.

A borrowed node starts with everything `off`, and `everyone` does not count for
it. So someone else's eve, or yours on their PC, can use only what the owner opens for that
node or a group it is in. Work for modules goes only to the owner's own nodes.
The lists are about nodes, not about who sits in front of one.

## Refused

- A module may try anything; eef refuses. The answer is the same for what is
  off, what does not exist and what is not the module's to know.
- The coordinator looks when a job is asked for, and again before each part
  starts: what was allowed may be off by then. A part that runs goes on.
- The node looks once more in its own list and refuses with
  `module_command_off`. An eef node from before these lists cannot, so there the
  owner is always asked.
- A list that cannot be read closes everything it is for.
- What was refused is in `eef commands list` and on the dashboard's Activity page, repeats on one line with a count,
  until the coordinator starts again. It shows no notice.
- [Roles](ROLES.md) count too: a node whose role says `no` to work gets none.

Uninstalling a module on a node takes back what was allowed to it there. What
was `off` stays off, because it may still ask from another node.

## Commands

At the coordinator, also in the dashboard under Settings, Nodes:

    eef commands list
    eef commands set <everyone|group:<id>|node:<id>> <module> <command> <allow|ask|off|unset>
    eef commands sync <node-id>

`GET` and `POST /api/commands/module-commands`. Each change is a
`module_commands.changed` event.

At a node:

    eefn modules commands
    eefn modules command <module> <command> <allow|ask|off>

Only there; the coordinator cannot change it, except while that PC has Bypass
everything on.

A module's program asks with `job.commands` what is open to it from its node and
gets `{"nodes": [{"node": "device-…", "commands": {"system.info": "ask"}}]}`,
without anything that is off.
