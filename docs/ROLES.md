# Roles

A role says what an eef node may do to the network. Two sides decide, and both
have to agree: the network's roles say what a PC may ask for, and each PC's own
permissions say what may happen on it. A role never opens anything on another
PC. Groups are separate: they say which PCs belong together.

The coordinator keeps roles in `data/roles.json`, highest first. For each
permission the highest role of a PC that says something decides. When none
does, `everyone` decides, which starts as eef behaved before roles.

| Permission | Covers | Starts as | Can be |
|---|---|---|---|
| `work` | asking for work on other PCs, starting and resuming it | `ask` | `ask`, `no` |
| `chat` | reading and sending chat | `allow` | `allow`, `no` |
| `automations` | saving automations | `allow` | `allow`, `no` |
| `nodes` | rating PCs with a signed request | `ask` | `ask`, `no` |

- `ask`: the owner approves, or a [standing grant](STANDING-GRANTS.md) does.
- `no`: the coordinator refuses before it acts on the request, also when it is
  signed by a principal with a standing grant.
- `allow` for `work`, so that a role alone approves it, is not built yet.

Whatever its roles say, a PC can always read, stop, pause and remove its own
work and answer notices. Taking `work` away does not end work that already
runs; stop it for that. A roles file that cannot be read refuses everything in
the table.

The coordinator's own PC has an eef node too, and `everyone` counts for it.
Before setting `everyone` to `no`, give that PC a role that says otherwise.
What the owner does in the coordinator's dashboard and with `eef` is not
limited by roles.

Commands: `eef roles list`, `create`, `edit`, `delete`, `move`, `set`, `give`
and `take` (`GET` and `POST /api/commands/roles`). Only the person at the
coordinator can change roles. Each change is a `roles.changed` event.
