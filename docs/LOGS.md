# Logs

## What happened in the network

The coordinator keeps a log in words: nodes that connect, join and go offline,
roles that change, jobs that end, modules that go on or off, settings that are
sent, and eef's own starts and updates. It is the Log page of the dashboard,
`eef log` and `GET /api/commands/log?before=<seq>&limit=<1-200>`, newest first.

A node sees it too when a [role](ROLES.md) gives it the `events` permission.
That starts as `no` for everyone, because the log says when others are online.
The Log page is then in the menu of that node's own page, and
`GET /api/log` answers there. Taking the permission away counts at once.

A line has a time, a kind and a sentence, and says when that is good, a
warning or bad (`tone`), which the pages show in colour. It never has what was
said, which files were used, what a job was about, addresses, or why a PC was in
use. The log is made from the last 10,000 events, so how far back it goes depends
on how much happens.

## When something goes wrong

eef and eefn write what they report while they run to `logs/eef.log` and
`logs/eefn.log` in the folder each is installed in: when it started and with
which version, what did not work, and why it ended.

- A log grows to about 1 MB, then moves to `eef.log.1` or `eefn.log.1`. The one
  before that is deleted, so logs never need more than some 4 MB.
- Logs stay on that PC. Nothing sends them anywhere.
- After a fault inside eef the log says in which part, not what it worked on.
- Commands do not write there; they say what went wrong to whoever runs them.
- `RUST_LOG` sets how much is reported, such as `RUST_LOG=eefn=debug`.
- Modules with a program of their own have a
  [log of their own](MODULE-SERVICES.md).

When something goes wrong, look at the last lines of both files on the PC where
it happened, and on the coordinator's PC.
