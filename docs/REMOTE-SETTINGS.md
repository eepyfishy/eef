# Remote changes to an eef node's settings

Owner rule for v0.5 (2026-12-12): remote control of an eef node's settings is
**disabled by default**. This page records what 0.4 does today and what v0.5
changes. The three modes below are built in 0.5.0-alpha.6 (section "Built");
per-peer modes, Prompt mirroring and the remote-updates merge are still design.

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

- The mode is set **only locally** on that eef node: the tray (menu
  "Settings changes from other nodes": Ask me first, Always allow, Never), the local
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

## Built (0.5.0-alpha.6)

- One mode per eef node (its coordinator is the only peer in 0.5):
  `eefn remote mode disabled|prompt|always`, the eef node app (Settings,
  "Settings changes from other nodes"), or `PUT /api/v1/settings/remote` on that
  PC. No remote request can change it.
- Stored as the 0.4 switch: Always is `management.allow_remote: true`, so every
  existing check keeps working and a downgrade keeps behaving the same; Prompt
  is `management.remote_settings: "prompt"` with that switch off; Disabled is
  both off. `eefn permissions` turning remote management on still means Always.
- Every `node.configure` change from the coordinator (permissions, models,
  model lifecycle and policy, Python, relay, camera, workload policy,
  bootstrap, notice settings, modules, busy, restarts, model installs) goes
  through it. Reads answer in every mode. A whole-config "save" still becomes
  a proposal reviewed in the local app, as in 0.4.
- Prompt: the refused change is kept in `remote-requests.json` beside the
  config (at most 16, each for 15 minutes; asking again reuses the waiting
  request) and a notice that needs an answer appears on that PC. The person
  accepts or declines it in the eef node app, with `eefn remote accept|decline
  <id>`, or by answering the notice with the choice `accept` or `decline`. An
  accepted change runs as if made on that PC. The coordinator gets
  `prompt_required` with the request id; nothing applies until accepted.
- Never by prompt: turning on remote management or remote repair consent, and
  the repair-setup policy. Those stay local actions.
- Log: every remote change applied under Always and every accepted one is kept
  in `remote-changes.json` (last 200), shown in the eef node app and by
  `eefn remote show`.
- The coordinator hears where each such request stands: the eef node sends
  it asked, accepted (done or failed) or declined, recorded as
  `node.remote_request` events and shown in the dashboard's activity feed.
  The answer itself is only ever given at that PC.
- While the bypass is on ([BYPASS.md](BYPASS.md)), changes apply as under
  Always and are logged as `bypass`. The saved mode is not changed.
- Not yet: a notice on the PC the owner is using for those; folding
  `permissions.remote_updates` into the mode; one mode per peer.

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
