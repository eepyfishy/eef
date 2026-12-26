# Node groups and presets

The coordinator keeps groups of eef nodes in `data/node-groups.json`, with
presets at three levels:

1. network defaults (every eef node),
2. each group the eef node is in, in group-id order,
3. that eef node's own override.

Under them is eef's own default, what a new eef node starts with
(`defaults` in `GET /api/commands/node-groups`). Later levels win field by
field. Resetting a value at one level makes the level above count again; when
no level sets it any more, applying sends eef's default. The same happens to
what a group gave when an eef node leaves it or the group is deleted. A field
the network never set is never sent, so what a person set at their own PC
stays. Areas (sites) stay a separate field used in
placement; a group is a named set of eef nodes that any PC can be in more
than once.

## What a preset can hold

- `notices`: the notice settings of `eefn notify settings set`: `enabled`,
  `anchor`, `box_opacity`, `hold_wpm`, `max_width_percent`, `sound_volume`,
  `quiet` (quiet-hours windows), `no_quiet`.
- `busy`: the busy limits of `eefn busy limits`: `enabled`, `cpu`, `ram`,
  `gpu`, `vram_mb`, `sustain_seconds`, `release_seconds`, `fullscreen`.

What a group's PCs may do on the network is kept with the roles
([ROLES.md](ROLES.md)), not here. A preset never grants a permission, names a file on a PC (the
network sound is separate), lists apps, or changes a remote settings mode.
The file is checked against the eef node's own command shapes when saved.

## Commands

```powershell
eef groups create games --name "Gaming PCs"
eef groups add games <node-id>
eef groups preset network defaults.json
eef groups preset games games.json
eef groups preset node:<node-id> mine.json
eef groups list
eef groups apply [--node <node-id>]
eef groups sync <node-id>
eef groups on-connect on|off
eef notify --group games --title "Server restart at 9"
```

`eef notify --group` sends one notice to each member, through each PC's
own notice settings.

`eef groups list` (`GET /api/commands/node-groups`) shows each named eef
node's groups, resolved preset and the requests applying would send. Changes
are `POST /api/commands/node-groups` with one of `create`, `rename`,
`delete`, `add`, `remove` or `preset`.

## Display names

The owner can give any eef node a name on the coordinator, kept in
`data/node-names.json`. It shows at once wherever the coordinator lists eef
nodes (`name`); nothing is sent to that PC, and the eef node's own name stays
beside it as `node_name`.

```powershell
eef nodes rename <node-id> "Living room PC"
eef nodes clear-name <node-id>
```

`GET /api/commands/node-names` lists them; `POST /api/commands/node-names`
with `{"node_id":…,"name":…}` sets one, or clears it with `"name":null`; in the
dashboards an emptied name does that.
Names are 1 to 64 characters, trimmed. Each change is a `node.renamed` event.

## Groups eef forms

Beside the owner's groups, `eef groups list` shows `capability_groups`:
groups eef forms from what each known eef node reports, read-only and
following the reports:

- `cap-nvidia`: an NVIDIA GPU is measured;
- `cap-cuda`: a CUDA driver is found;
- `cap-llamacpp`, `cap-ollama`: that model backend is installed;
- `cap-<capability>`: the eef node advertises that capability, dots as
  dashes (`cap-llm-infer`).

They pick PCs like named groups (`eef notify --group cap-cuda`,
`eef graphs propose --alternates-group cap-llm-infer`); they hold no presets.
Group ids starting with `cap-` are eef's, so an owner cannot create one.

## Syncing one node

`eef groups sync <node-id>` (`{"sync":{"node":…}}`) covers the
functions that are on or off: `notices.enabled`, `busy.enabled` and
`busy.fullscreen`. What that eef node has differently there is dropped, and
applying then sends them as its groups, every node or eef's default have
them, also where the difference was made at that PC. Volume, position, limits
and quiet hours fit one PC, so they stay its own. The dashboard's Sync now
syncs and applies.

## Applying

`eef groups apply` (`POST /api/commands/node-groups/apply`) sends each
connected eef node its resolved preset as ordinary `node.configure`
requests. Each PC's remote settings mode decides (REMOTE-SETTINGS.md):
Always applies, Prompt asks the person there, Disabled refuses. The report
lists the outcome per request; nothing is retried and an offline eef node is
reported as not connected. `eef groups on-connect on` (off by default) also
applies each eef node's resolved preset when it connects.

## Not yet

- Applying when a preset changes.
- Choosing a part's eef node by group at run time. (`eef graphs propose
  --alternates-group <id>` already lists a group's PCs as each part's
  alternates, up to 4, in the proposal the owner approves. The dashboard's PCs page can
  group by these: it creates and renames groups, and a PC joins one by being
  dragged there. Its Settings page edits the preset of the network, a group or
  one PC.)
- Capability groups formed by eef.
