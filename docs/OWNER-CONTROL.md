# The person decides

eef provides mechanisms. Policies (when a PC is busy, where work is placed,
when it yields, what is granted automatically) are defaults that the owner,
eve or any other granted client may replace. Two rules hold for all of them.

## Any automatic decision can be overridden

Whatever eef or a client decided on its own, the person can override it:

| Decision | How to override it |
|---|---|
| Whether a PC is busy | `eefn busy set|clear` on that PC, or the coordinator's `/api/commands/node/busy` ([NODE-TRUST.md](NODE-TRUST.md#overrides)) |
| Where a part runs | name the eef node in the part; placement only chooses when the part does not |
| Yielding to the person at a PC | `yield_to_user: false` on the part; Stop on the graph |
| Automatic grants | revoke the standing grant, narrow the safe list, or turn auto-granting off ([STANDING-GRANTS.md](STANDING-GRANTS.md)) |
| The active dashboard | `eef ui use <id>` or `--none`; `/app/recovery` always works |

A busy PC only steers where new work goes. It never blocks an action the owner
asks for.

## Disruptive actions ask first

An action a client takes for the person that disrupts someone at a PC
(overriding the busy state of another PC, restarting a PC, ending a program,
taking input) asks the person at that PC before it happens. These capabilities
are outside the safe auto-grant list by default (`node.busy` is in the `other`
class; `process_control` covers processes, applications and input), so every
plan using them waits for approval unless the owner grants it explicitly.

Planned: the confirmation shows on the target PC and is mirrored to the PC the
owner is using, with the same Prompt / Always / Disabled modes as remote
settings changes ([REMOTE-SETTINGS.md](REMOTE-SETTINGS.md)): Prompt asks the
person at the PC (the default for disruptive actions), Always applies, and
Disabled refuses. Restarting a PC and ending a named process are not
capabilities yet.
