# Roles

A role says what an eef node may do to the network. Two sides decide, and both
have to agree: the network's roles say what a PC may ask for, and each PC's own
permissions say what may happen on it. A role never opens anything on another
PC.

The coordinator keeps them in `data/roles.json`. For each permission the first
of these that says something decides:

1. what is set for that PC alone (`node:<id>`),
2. its [groups](NODE-GROUPS.md) (`group:<id>`); with more than one, the last
   group id, as for settings,
3. its roles, the highest first,
4. `everyone`, which starts as eef behaved before roles.

`eef roles sync <node-id>` drops what is set for one PC alone. Deleting a
group drops its permissions with it. Putting a PC in a group or taking it out
can change what it may do, so only the person at the coordinator changes
groups.

| Permission | Covers | Starts as | Can be |
|---|---|---|---|
| `work` | asking for work on other PCs, starting and resuming it | `ask` | `allow`, `ask`, `no` |
| `chat` | reading and sending chat | `allow` | `allow`, `no` |
| `automations` | saving automations | `allow` | `allow`, `no` |
| `nodes` | rating PCs with a signed request | `ask` | `ask`, `no` |
| `events` | reading the network's [log](LOGS.md) | `no` | `allow`, `no` |
| `ask_models` | asking the [models of other PCs](MODEL-LENDING.md#by-role) | `ask` | `allow`, `ask`, `no` |

- `ask`: the owner approves, or a [standing grant](STANDING-GRANTS.md) does.
- `no`: the coordinator refuses before it acts on the request, also when it is
  signed by a principal with a standing grant.
- `allow` for `work`: the role is the owner's yes. The coordinator approves
  each request from that PC by itself, for whatever it asks, as long as every
  part runs on a PC marked as the owner's. Work on a borrowed or unmarked PC
  still asks. Each approval has the limits and the journal entry of a standing
  grant, with `role` as its basis, and is checked again before it starts. The PC that asked starts
  it: `eefn requests plan <id> --approval` shows the digest that `eefn requests
  execute` needs.

- For `ask_models`, `ask` means as the people at both PCs chose, and `no` goes before
  their choice. `allow` covers only models on PCs marked as the owner's, and only
  where the person at each PC lets roles decide.

What a [module](MODULE-LINK.md) asks for has [lists of its own](MODULE-COMMANDS.md):
`allow` here does not say yes for it; `no` refuses it.

Whatever its roles say, a PC can always read, stop, pause and remove its own
work and answer notices. When a PC loses `allow`, also by leaving a group, what
had been approved that way
and has not started is cancelled (`withdrawn_plans`). Work that already runs
goes on; stop it for that. A roles file that cannot be read refuses everything in
the table.

The coordinator's own PC has an eef node too, and `everyone` counts for it.
Before setting `everyone` to `no`, give that PC a role that says otherwise.
What the owner does in the coordinator's dashboard and with `eef` is not
limited by roles.

A coordinator from before 0.5.0-alpha.48 does not know `ask_models`, one from before
0.5.0-alpha.42 does not know `events`, and they cannot read
a roles file that names it, so take it out of every role before going back.

A role has a name, one of eight colours or none, and `separate`: whether the
dashboard lists its PCs under its name (`eef roles edit <id> --name <name>
--separate false` turns that off). An [invite](INVITES.md) can give a role to
everyone who joins with it; deleting the role takes it out of open invites.

Commands: `eef roles list`, `create`, `edit`, `delete`, `move`, `set`, `give`,
`take` and `sync` (`GET` and `POST /api/commands/roles`). Only the person at the
coordinator can change roles. Each change is a `roles.changed` event.
