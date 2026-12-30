# Module link

**Status:** the line itself, the `store.*`, `people.*`, `wake.at`,
`page.show`, `notice.show`, `about`, `model.run` and `job.*` calls, and the `time`, `store`, `status`, `page` and `job` events are built (`crates/eefn/src/module_link.rs`). What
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
| `store.notes` | `limit` (1 to 1000), `kind` for only that kind | `notes`: the newest that fit in a line, oldest first |
| `store.forget` | `note`: its id | |
| `store.room` | | `used_bytes`, and `limit_bytes`, from which on `store.add` is refused |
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
| `page.show` | show a page and hear what the person does there | always, only its own page |
| `about` | its own id, this node's id, and what it may use here (`uses`) | always |
| `notice.show` | show a notice with a `title` and `body` on this PC, at most 20 an hour; answers `shown: false` and shows nothing while the module's page is open in front of someone | the person at this PC said yes once |
| `overlay.show`, `overlay.hide` | put a text, a picture or a colour [over the screen](OVERLAYS.md), and take it away | the person at this PC said yes once |
| `model.run` | ask a model on this node, or the one another node [lends](MODEL-LENDING.md) | the person at this PC said yes once |
| `job.propose`, `job.withdraw` | ask for any other work | the person at this PC lets it ask, and its [commands](MODULE-COMMANDS.md) say whether the owner is asked each time |
| `job.commands` | what it can ask for from here, by node | like `job.propose` |
| `group.*` | have [groups](#groups) with people at other nodes | the person at this PC said yes once, and chat is on |
| `settings.show`, `settings.change` | see and change [some settings](MODULE-SETTINGS.md) of this node | the person at this PC said yes once, and a change only right after they did something on the module's page |

- A module can never approve its own work, change grants, roles or its own
  commands, or read another module's data. Permissions it can change only as
  [MODULE-SETTINGS.md](MODULE-SETTINGS.md) says.
- A refused call says why, so the module can tell the person instead of
  pretending the work was done.
- Lines are at most 1 MiB and are answered in order, except `model.run`. A program that
  breaks the rules is stopped like one that crashed.

## Its page

    {"id": 9, "call": "page.show", "params": {"title": "eve", "badge": "2", "blocks": [
      {"type": "thread", "entries": [{"id": "1", "from": "eve", "text": "…", "at_ms": 0}]},
      {"type": "ask", "name": "say", "label": "Write to eve", "button": "Send"}]}}

The module describes its page and the dashboard draws it, so the module puts no
code of its own there, and every dashboard can show the page in its own style.
Each call replaces the whole page.

| Block | Fields |
| --- | --- |
| `heading` | `text` |
| `text` | `text`, `quiet` when it matters less |
| `thread` | `entries`: `id`, `from` (left out for something that happened), `mine`, `text`, `at_ms` |
| `list` | `items`: `id`, `title`, `text`, `buttons` |
| `buttons` | `buttons`: `name`, `label`, `value`, `kind` (`plain`, `main`, `remove`) |
| `ask` | a field to write in: `name`, `label`, `button` |

- A button or a field sends the event `page` with its `name` and `value`.
- The page is there while the program runs, and only on that PC. eefn keeps it in
  memory, and only the same Windows account can read it, as with chat.
- A dashboard uses `POST /api/commands/module-views` with `list`, `show` (with
  `after`, the answer waits up to 25 seconds for a newer page) and `do`.
  `eef module-views` does the same from the command line.
- At most 64 blocks, 300 entries or items in one, and 256 KiB together.

## Asking a model

    {"id": 8, "call": "model.run", "params": {"messages": [{"role": "user",
      "content": "…"}], "max_tokens": 512, "thinking": false}}

The answer has `text`, `complete` (false when it was cut off) and `model`. It
comes when it is ready; meanwhile the module can ask for other things, but not
a second model. `thinking` as in [JOB-GRAPHS.md](JOB-GRAPHS.md). What a model
thinks counts towards `max_tokens` too: an empty `text` with `complete` false
means the thinking used it all. Set `thinking` to false for short answers.

- With a JSON `schema`, `text` is JSON of that shape, unless it was cut off. With `thinking`
  false as well, llama.cpp models have that shape from the first letter on and cannot begin with a thought.
- The module lists `models` under `permissions` in its manifest, and the person
  at that PC allows it once, on the eef node's Modules page
  or with `eefn modules permit <module> models`, with `--off`
  to take it back. Uninstalling the module takes it back too. `notices`, `status` and `jobs` work the same way.
- `temperature`, from 0 to 2, says how freely the model picks its words: low for
  facts and sums, higher for stories. Left out it is 0.7. An eef node before
  0.5.0-alpha.83 refuses the question with "unknown field `temperature`", also
  when only the node that lends its model is that old: ask again without it.
- `sense` lets the model see or hear this PC with the last message: `screen` (one
  picture of it), `camera` (one picture) or `microphone` (the next 8 seconds). Each
  needs its own `allow` in this PC's [list](MODULE-COMMANDS.md) (`screen.capture`,
  `camera.capture`, `audio.capture`), its media permission and a llama.cpp model
  that takes pictures or sound. The picture or sound goes to that model only: the
  module does not get it and it is not kept. It stays on this PC, unless the person
  here lets another node of their own see [pictures](MODEL-LENDING.md#pictures).
  When nobody speaks, `text` is empty and no model is asked.
- eefn picks the model: one that is in memory first, else the first one it can
  load. The module does not name one.
- The question goes straight to the model on the same node. It does not pass
  through the coordinator and is in no job history, since it may hold what a
  person told the module. A node without a model can ask one that another node
  [lends](MODEL-LENDING.md); then it goes there sealed.
- While the person needs the PC, such as for a game, the answer is only
  `{"busy": true}`, also when that starts halfway. The module tries again later.
  With `"waited_for": true` it is answered anyway: for when a person is waiting
  for exactly this answer. What counts as needing the PC are the limits of
  `eefn busy`; without a coordinator they are not measured.

## Asking for work

    {"id": 10, "call": "job.propose", "params": {"title": "Look at the big PC",
      "why": "You asked how it is", "person": "…", "parts": [{"part": "look",
      "node": "device-…", "capability": "system.info", "action": "run", "params": {}}]}}

The answer has the `job`'s id as soon as it waits for the owner. It is an
ordinary [job graph](JOB-GRAPHS.md) with the same history and Stop as any other;
the dashboard and `eef graphs` show which module on which node asked.

- The module lists `jobs` under `permissions`, and the person at that PC allows
  it: `eefn modules permit <module> jobs`. That lets it ask, no more, and only
  for work on the owner's own nodes. From a borrowed node everything is off until the owner
  opens it.
- Each job waits for the owner's yes, unless [both lists](MODULE-COMMANDS.md)
  allow all of it. A [role](ROLES.md) that allows work, or a standing grant, does
  not say yes for a module.
- The owner sees everything each part would do before the yes: the capability,
  the action, the node and all `params`.
- At most 8 parts, each after the parts in its `after`; 16 KiB back from each;
  5 jobs waiting at once.
- `job.withdraw` with the `job` takes one back while it waits.
- `title` and `why` stay in the job history, so nothing private belongs there.
  `person` does not leave the node's own store; the event about the job has it
  again.
- The event `job` has the `state`: `running`, then `succeeded`, `failed`,
  `stopped`, `interrupted`, `refused` or, when nobody knows any more, `lost`.
  At the end `parts` has each `part` with its `state` and `data` or `error`.
  Each state is told once, also after a restart.

## Groups

A module can bring people at several nodes together on its own page, such as a
group chat with eve. The messages travel sealed like [node chat](CHAT.md#groups-of-a-module),
which shows nothing of them. The manifest lists `groups` under `permissions`.

| Call | Params | Answer |
| --- | --- | --- |
| `group.list` | | `groups` (`group`, `name`, `owner`, `members`, `last`, `left`) and `people`, the nodes that can be added |
| `group.make` | `name`, `members` (node ids) | `group` |
| `group.set` | `group`, `name` or the whole new list of `members` | adds and removes people; only on the node that made it |
| `group.leave` | `group` | the group ends when the node that made it leaves |
| `group.read` | `group`, `limit` (1 to 50) | `messages`, oldest first: `id`, `at_ms`, `node`, `name`, `by_module`, `kind`, `text`, `reply_to` |
| `group.say` | `group`, `text`, `reply_to`, `by_person` | `message` |

- `by_person` is for what the person at this node wrote on the module's page.
  Without it the module speaks for itself, only on the node that made the
  group, so one program answers and not one on each node.
- At most 600 messages an hour from one node. The module shows its own notices.
- Everything written in a group is there for all its members. A module keeps
  what it knows of one person out of it.

## Events

A module such as eve is there all the time, not only when someone writes to it.
So eefn tells it what happens, and it does not have to keep asking. An event is
a line without an `id`; it can come between a question and its answer.

| Event | When | Fields |
| --- | --- | --- |
| `time` | a moment it asked for with `wake.at` has come | `person`, `name`, `at_ms` |
| `store` | another node added something to one of its stores | `person`, null for its own; without the field, look at all of them |
| `job` | work it proposed was allowed, refused, finished or failed | `job`, `person`, `state`, `parts` |
| `status` | once a minute and within seconds after a node came or went, if the person at this PC allowed `status` | `nodes`, `turn` |
| `group` | something is new in one of its groups; also once for each group when the program starts | `group` |
| `page` | the person pressed a button on its page or sent what they wrote | `name`, `value` |
| `person` (not built) | someone came back to the PC or left it, if they allowed that | |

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
- `status` has how the owner's own nodes are: `node`, `name`, `connected`,
  `last_seen_ms`, `leaving` when it said why it goes (`restart`, `update`,
  `stop`, `computer` or `windows`) and, as far as measured, `cpu` (0 to 1), `ram_used_bytes`,
  `ram_total_bytes`, `disks`, `gpus` and `hardware` (the processor's name
  and threads, the graphics card's name, the size of each screen and the
  system). No programs, windows, serial numbers or the PC's own name in Windows. The coordinator gives it only to the owner's own
  nodes ([NODE-TRUST.md](NODE-TRUST.md)) and leaves borrowed ones out. `turn` is
  true on the one node that should act on it when several have the module.
- An event only informs. Whatever the module does about it goes through the
  calls above, with the same approvals.

## One module on several nodes

The same module may run on more than one node and share its store. What the
person writes is answered by the node they write on. For things nobody asked for,
such as a reminder, one node takes the turn, as above. Work is proposed through
the coordinator, which gives each proposal one name, so two copies cannot start
the same job twice.
