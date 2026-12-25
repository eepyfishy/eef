# Module link

**Status:** the line itself and the `store.*` calls are built
(`crates/eefn/src/module_link.rs`), so far for the copy on one PC only. The
other calls and events are designed here and refused until they exist.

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

## Calls

| Call | Does | Allowed |
| --- | --- | --- |
| `store.*` | its own [shared store](SHARED-STORE.md) | always, only its own |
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

## One module on several nodes

The same module may run on more than one node and share its store. What the
person writes is answered by the node they write on. Work is proposed through
the coordinator, which gives each proposal one name, so two copies cannot start
the same job twice.
