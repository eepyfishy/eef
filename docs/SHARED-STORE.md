# Shared store

A module can keep records that live in the network instead of on one PC. Every
eef node chosen to keep them holds a full copy. When one is off the others go
on, and it catches up when it is back. eve's memory is the first use; nothing
in it is made for eve only.

**Status:** the store and its merging are built (`crates/eefn/src/shared_store.rs`).
Carrying records between PCs and the way a module reaches its store
([MODULE-LINK.md](MODULE-LINK.md)) are designed below and not built yet.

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

## Several people (not built)

A module that serves several people, as eve will, keeps a separate store for
each person. Then nothing of one person can turn up in another's, one person's
can be removed as a whole, and each person's can be kept on other nodes. What a
module learns about a person belongs in that person's store. The owner of the
nodes can still open every store on them, so this keeps people apart inside the
module, not from the owner.

## Carrying (not built)

Like chat: sealed on the sending PC for each receiving PC, passed on by the
coordinator, which cannot read it. The nodes compare what they hold when they
connect and after each change.

- Keepers trust each other: a keeper could write a false record in another's
  name. Records from anyone who is not a keeper are refused.
- While the coordinator is down each node goes on with its own copy.

## On disk

One SQLite file in the module's data folder, encrypted with a random key that
only the person's Windows account can open. It shows how many records there
are, which node wrote them and when, and nothing of their contents or names.
A record holds at most 64 KiB; pictures and files do not belong in it.
