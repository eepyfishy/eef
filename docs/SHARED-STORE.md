# Shared store

A module can keep records that live in the network instead of on one PC. Every
eef node chosen to keep them holds a full copy. When one is off the others go
on, and it catches up when it is back. eve's memory is the first use; nothing
in it is made for eve only.

**Status:** the store (`crates/eefn/src/shared_store.rs`), the way a module
reaches it ([MODULE-LINK.md](MODULE-LINK.md)) and carrying it between PCs
(`crates/eefn/src/store_sync.rs`, `crates/eef/src/store_relay.rs`) are built, but
not yet tried between two real PCs.

## What it keeps

- **Notes**: things to keep, such as one message or one thing remembered.
- **Values**: named, the newest counts, such as what a task is waiting for.

Each PC numbers its own records. Two PCs compare the highest number they hold
from each writer, and that says exactly what the other lacks, also for records
that a third PC wrote. No two PCs ever change the same record, so there is
nothing to resolve by hand: when a value was changed on two PCs that could not
reach each other, both pick the same one.

Order does not depend on the PCs' clocks. A PC whose store was put back from an
older backup notices that others hold more of its records than it does, and goes
on under a new number series. It can notice only once it has reached one of
them.

## Forgetting

Forgetting a note removes its contents on every PC that keeps the store and
leaves only its number. A PC that was off does it when it is back, and a PC
that never had the note never receives its contents. Old values go the same
way. A copy of the files made before, such as a backup, still holds it.

## Who keeps a copy

- Only nodes the owner marked as their own ([NODE-TRUST.md](NODE-TRUST.md)). A
  borrowed node never gets one.
- A node that is newly the owner's own receives everything, unlike in chat.
- A node that is taken out receives nothing more. What it already holds cannot
  be taken back from outside.

A node without a copy can still lend its graphics card. It then sees what it is
asked to work on, and nothing else.

## Several people

A module that serves several people, as eve will, keeps a separate store for
each person: its own file, key and records. Then nothing of one person can turn
up in another's. What a module learns about a person belongs in that person's
store, also their name: the module's own store knows them only by a random id,
and so does the coordinator.

- Removing a person deletes their store on every node, also on one that was off,
  once it is back. That id never comes back.
- At most 32 people, 64 MiB each. A full store takes no new notes and says so;
  nothing old is dropped to make room. Values and moments have 4 MiB more, so
  reminders go on, and forgetting always works. A module can ask how much is
  used and warn before that.
- The owner of the nodes can still open every store on them, so this keeps
  people apart inside the module, not from the owner.
- For now every node that keeps the module's store keeps everyone's.

A node keeps a module's store while that module is installed and turned on
there and has a line to eefn, also when its program is not running.

## Carrying

Each node asks the others for what it lacks: when it connects, when another one
says that something changed, and once a minute in case that got lost. Questions
and answers are sealed on one PC for the other, signed, and fit only each
other. The coordinator passes them on through its memory and stores nothing. It
sees which nodes keep which module's store, and when and roughly how much they
exchange.

- Two nodes catch up only while both are connected, or through a third one that
  is on at a time with each.
- The sealing keys are new for each run of eefn and replaced daily.
- The coordinator decides which nodes are the owner's own and says which key
  belongs to which. So it cannot read the store in passing, but whoever
  controls the coordinator could add a node of theirs and receive a copy.
- Only over a node's own credential, never the old shared network key, and only
  through the main coordinator, not a backup.
- Keepers trust each other: a keeper could write a false record in another's
  name. Records from anyone who is not a keeper are refused.
- While the coordinator is down each node goes on with its own copy.

## Saving a copy

The key on disk is of use only to one Windows account. When that account or the
disk is gone, a saved file brings the memory back, on any PC:

```
eefn memory list
eefn memory key
eefn memory save eepyfishy.eve D:\eve-memory.eef
eefn memory restore D:\eve-memory.eef --key XXXX-XXXX-...
```

The file holds the module's own store and everyone's, locked with this eef
node's recovery key. Write the key down and keep it away from this PC: whoever
has both can read everything in it, and without the key nobody can, also not
eef. Putting a file back only adds what is missing. Nothing newer is replaced,
and what was forgotten or removed on that node since stays so; on a PC that
never heard of it, it comes back with the rest. The node's dashboard has the
same under Modules, and says when each was last saved. These commands, and
`POST /api/v1/memory`, work only for the person at the PC.

The same list says which other nodes hold all of it, and when that was last sure: when such a node asked
for news and lacked nothing. Without one in the last week the dashboard says that it is only on this PC.

## On disk

One SQLite file in the module's data folder, encrypted with a random key that
only the person's Windows account can open. It shows how many records there
are, which node wrote them and when, and nothing of their contents or names.
A record holds at most 64 KiB; pictures and files do not belong in it.
