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

Restarting a PC and ending one program are built (0.5.0-alpha.6), and
mouse and keyboard control sessions after that:

```powershell
eef node restart-pc --node <id> [--delay-s 60] [--reason "game froze"]
eef node end-program --node <id> --pid 1234 --name game.exe [--reason "…"]
```

- They follow their own mode on that PC, set only there (`eefn remote
  disruptive prompt|always|disabled`, or the eef node app's Settings):
  **Prompt** (the default) shows a notice and waits for the person there to
  accept, like a remote settings change; **Always** does it and lists it in
  that PC's log of remote changes; **Disabled** refuses. Remote settings set to
  Always do not change this: these still ask first.
- A restart warns for 30 to 3600 seconds (default 60) through Windows'
  own restart, which the person can cancel with `shutdown /a`.
- Ending a program needs its process id and file name; both must match the
  running process, so a reused id never ends something else. Windows parts
  and eef's own programs are never ended this way.
- Mouse and keyboard control (`input.control`) follows the same mode
  (validation/v0.5/custom-gguf). Its media switch must still be on. Under
  Prompt, the first action of a job asks the person there to allow control
  for 10 minutes and does nothing (`input_control_asked_nothing_done`); once they accept, actions run until the
  session ends (1 to 30 minutes, kept in `input-control-session.json`). Ask
  ahead with `eef node input-session --node <id> [--minutes 10]` or the
  dashboard's Nodes page; end it early on that PC with `eefn remote
  end-input`. Always needs no session; Disabled refuses.
- Overriding the busy state follows the remote settings mode.
- The PC the owner is using hears about it: when a PC is asked, the
  coordinator shows a notice (no answer needed) on every connected eef node
  in the node group `owner` (`eef groups create owner --name "My PCs"`,
  `eef groups add owner <node-id>`), except the PC that was asked. Without
  that group nobody is told. The notice text is composed on the receiving
  PC from the request's summary; accepting still happens only at the PC
  that was asked.
