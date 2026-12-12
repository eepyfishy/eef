# Remote changes to an eef node's settings

Owner rule for v0.5 (2026-12-12): remote control of an eef node's settings is
**disabled by default**. This page records what 0.4 does today and what v0.5
changes. It is a design, not yet code.

## What counts as a setting

Anything that changes how the eef node itself is set up, as opposed to work it
runs:

- its config file (name, endpoints, permissions, policies, models, relay,
  Python budgets, camera bindings, workload policy, local-activity rules);
- modules: install, enable, disable, remove;
- updates and repairs, and restarts of the eef node app;
- which dashboard and which notification renderer are active, and the
  renderer's settings (sound, placement, quiet hours, reminders).

**Jobs are separate.** Work the coordinator sends under a grant (a request,
a job graph part, a continuous part) is governed by the existing grant flow,
the node's feature permissions and Stop. Remote-settings mode does not widen or
narrow that.

Reading is separate too: status, diagnostics and `eef nodes show` stay
readable by the paired coordinator.

## What 0.4 does today

0.4 already keeps remote setting changes off unless the eef node opts in:

- `management.allow_remote` in the eef node's config. Missing or false means
  remote setting changes are not applied. A remote "save" is written as a
  proposal (`config.proposal.json`) that the person at that PC approves or
  discards in the local app. Every `eef node ...` write (permissions, camera,
  models, Python, relay, workload policy, restart, model lifecycle) checks the
  same flag and the same local-approval path.
- `permissions.remote_updates`, separately: false (the default) refuses remote
  update and repair requests ("approve updates in the local node app").
- Both can only be turned on locally on that PC.

Current state (checked 2026-12-12 with `eef node permissions show`): the
IdeaPad has remote management **allowed** (turned on locally during 0.4 two-PC
testing); the Gigabyte has it **off**.

## v0.5: three modes, per peer

Each eef node keeps one mode per peer that may change its settings (in 0.5,
its coordinator; later, other networks or principals):

| Mode | A remote settings change |
| --- | --- |
| **Disabled** (default) | is refused, with a message saying where to turn it on |
| **Prompt** | is shown to the person at that PC (tray notification and the local app) and applied only if they accept; it expires if nobody answers |
| **Always** | is applied, and logged |

- The mode is set **only locally** on that eef node: the tray, the local
  dashboard on that PC, or `eefn` on the command line. No remote request,
  module, renderer, grant or coordinator setting can change it.
- Every applied remote change is logged on the eef node with who asked and
  what changed, and shown in its local app.
- Remote updates follow the same mode. `permissions.remote_updates` becomes
  part of it: Always allows remote updates, Prompt asks, Disabled refuses.

### Upgrade from 0.4

- `management.allow_remote: true` becomes **Always** for its coordinator, so a
  node that opted in keeps working (the IdeaPad, today).
- `allow_remote` missing or false becomes **Disabled**. This is stricter than
  0.4, which still recorded a proposal for local approval; that is now the
  **Prompt** mode, chosen locally.
- `permissions.remote_updates: true` with `allow_remote` false keeps remote
  updates only (a narrower Always that covers updates and repairs).
- The 0.4 keys stay in the file, so a downgrade to 0.4 keeps behaving as
  before.

### Where a Prompt shows

A Prompt appears on that eef node's own screen through its notification
overlay, and is mirrored to the PC the owner is using at the time. Answering
on either counts, but only from one of the owner's own PCs; a borrowed or
friend's PC can see that a change is waiting but cannot accept it.

The owner may well choose **Always** for their own PCs on their own network
(the owner said they will not use Prompt there). That is a local choice on
each eef node; the default for a new or newly paired node stays Disabled.

## Slices 1–3 checked against this rule

- Slice 1 (principals, standing grants, node trust, busy reporting): node
  trust and standing grants are coordinator settings, not the node's. Busy
  rules (`local_activity`) are read from the eef node's own config and have no
  remote write. No conflict.
- Slice 2 (job graphs, continuous parts, busy yield): jobs under grants. No
  settings change. No conflict.
- Slice 3 displays: read-only reporting. No conflict.
- **To fix in the design**: `docs/NOTIFICATIONS.md` (validation/v0.5/notify-
  design) says sound, placement and quiet hours are settings "any granted
  client can change". Under this rule, changing them on a remote eef node needs
  that node's remote-settings mode; a `notify.show` grant only allows showing
  a notification. Same for choosing the active dashboard or renderer on a
  remote PC.
