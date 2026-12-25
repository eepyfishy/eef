# Module link

**Status:** the line itself, the `store.*`, `people.*` and `wake.at` calls and
the `time` and `store` events are built (`crates/eefn/src/module_link.rs`). What
a module writes reaches the owner's other nodes that have it
([SHARED-STORE.md](SHARED-STORE.md)). The other calls and events are designed
here and refused until they exist.

A sandboxed module has no network and cannot open eefn
([MODULE-SANDBOX.md](MODULE-SANDBOX.md)), so it cannot ask eef for
anything by itself. The link is its only way out: the program's own input and output,
which eefn holds. eefn knows which module is at the other end because it started
it, so there is no key to steal and no port to find.

A helper whose manifest entry says `"link": true`
([MODULE-SERVICES.md](MODULE-SERVICES.md)) gets one. One JSON object per line.
The module asks:

    {"id": 7, "call": "store.add", "params": {"kind": "said", "data": "…"}}

and eefn answers with the same `id` and either `result` or `error`. eefn can also
send an `event` without an id, such as a new message from the person.

## Its store

| Call | `params` | `result` |
| --- | --- | --- |
| `store.add` | `kind`, `data` | `note`: the new note's id |
| `store.set` | `name`, `data` (null removes it) | |
| `store.get` | `name` | `data`, null when there is none |
| `store.notes` | `limit` (1 to 1000) | `notes`: the newest that fit in a line, oldest first |
| `store.forget` | `note`: its id | |
| `people.add` | | `person`: a random id for someone new |
| `people.list` | | `people`: their ids |
| `people.remove` | `person` | deletes everything of theirs, on every node |
| `wake.at` | `name`, `at_ms` | tells it when that moment has come, see below |

Every `store.*` call takes a `person` too and then uses that person's own store
([SHARED-STORE.md](SHARED-STORE.md)). Names that start with `eef:` are eefn's.

## Calls

| Call | Does | Allowed |
| --- | --- | --- |
| `store.*`, `people.*` | its own [shared stores](SHARED-STORE.md) | always, only its own |
| `person.*` | show an answer on its page and read what the person writes there | always, only its own page |
| `status` | which nodes are on and how they are | the owner said yes once |
| `model.run` | ask a model, by what it must be able to do, not by name | the owner said yes once |
| `job.propose` | ask for any other work | every time, unless a standing grant or role covers it |

- `model.run` and `job.propose` become ordinary job graphs, signed as the
  module's principal, with the same approval, history and Stop as any other.
- A module can never approve its own work, change permissions, grants or roles,
  or read another module's data.
- A refused call says why, so the module can tell the person instead of
  pretending the work was done.
- Lines are at most 1 MiB and are answered in order. A program that
  breaks the rules is stopped like one that crashed.

## Events

A module such as eve is there all the time, not only when someone writes to it.
So eefn tells it what happens, and it does not have to keep asking. An event is
a line without an `id`; it can come between a question and its answer.

| Event | When | Fields |
| --- | --- | --- |
| `time` | a moment it asked for with `wake.at` has come | `person`, `name`, `at_ms` |
| `store` | another node added something to one of its stores | `person`, null for its own; without the field, look at all of them |
| `job` (not built) | work it proposed was approved, refused, finished or failed | |
| `node` (not built) | a node came or went, if it may see `status` | |
| `person` (not built) | someone wrote to it, came back to the PC or left it, if they allowed that | |

`wake.at` takes `name`, `at_ms` and optionally `person`. The same name again
moves it, null cancels it. The moment is kept in the store, so it survives a
restart and every node with that store knows it.

- Between events the program waits, and no model is loaded for it. A model runs
  only when something needs thought.
- A moment that passed while everything was off is told late, once.
- One node takes the turn: the first by id of those that are connected. When
  its program does not take it within two minutes, another one does. Nodes that
  cannot reach each other each count as alone after two minutes, so then it can
  be told on both.
- An event only informs. Whatever the module does about it goes through the
  calls above, with the same approvals.

## One module on several nodes

The same module may run on more than one node and share its store. What the
person writes is answered by the node they write on. For things nobody asked for,
such as a reminder, one node takes the turn, as above. Work is proposed through
the coordinator, which gives each proposal one name, so two copies cannot start
the same job twice.
