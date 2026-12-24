# Standing grants and the safe auto-grant list

A principal's request saves a plan that waits for your approval. Two things
can approve that one plan without asking you each time:

1. **A standing grant** you create for one principal and one class of
   capability, optionally on one eef node. It expires (24 hours by default, at
   most 30 days) and can be limited to a number of runs.
2. **The safe list**, but only after you turn auto-granting on. It starts off.
   A plan is auto-granted when every part's class is on the list.

A [role](ROLES.md) that allows work approves requests from its PCs in the same
way, signed or not.

Work on a borrowed or unmarked eef node always asks you, whatever the grant.

## Classes

| Class | Capabilities | On the safe list by default |
|---|---|---|
| `status_read` | `system.info` | yes |
| `text_inference` | `llm.infer` with an installed model | yes |
| `capture` | camera, microphone, screen, image analysis | no |
| `files` | `filesystem` | no |
| `process_control` | processes, applications, input, pipelines | no |
| `network` | HTTP, wake-on-LAN, transfers between eef nodes | no |
| `node_rating` | `node.rating.set`: a client setting or clearing a PC's tier (RESOURCE-GROUPS.md) | no |
| `module_api` | a module's dashboard pages calling the API routes its manifest lists (MODULE-PAGES.md) | no |
| `other` | everything else, including unknown capabilities | no |

Every capability has a class, so anything you grant can be automated (none is
"interactive only"). A CI test checks this for the whole request vocabulary.

## Never automatic

Creating or widening grants, editing the safe list, turning auto-granting on,
pairing eef nodes and marking them owned or borrowed. These are owner commands
on the coordinator's loopback API only. No eef node submission, signed or not,
reaches them, and a CI test checks the eef node's submission kinds.

## What an auto-grant is

It approves exactly one plan through the same approval path as `eef requests
approve`, with the eef node default bounds (30 s, 64 KiB) and an approval that
lasts at most 24 hours or until the standing grant expires. It is journaled
before the approval is recorded and published as `grant.auto`. Before the plan
runs, the coordinator checks again. The run is refused, and nothing starts,
when the auto-grant or its standing grant was revoked or expired, when
auto-granting was turned off, or when its class left the safe list.

When you revoke a grant, turn auto-granting off or narrow the safe list, every
plan approved by an auto-grant that no longer holds, and not yet started, is
cancelled like Stop (`withdrawn_plans` in the reply). The cancellation is in
the plan itself, so an older coordinator after a downgrade cannot run it
either.

## Commands

- `eef standing-grants show`
- `eef standing-grants add --principal <id> --class <class> [--node <id>] [--hours 24] [--max-runs <n>]`
- `eef standing-grants revoke --id <standing grant or auto-grant id>`
- `eef standing-grants auto --enable|--disable`
- `eef standing-grants safe-list --classes a,b [--accept-wider]`. Adding a class
  beyond the defaults needs `--accept-wider`; narrowing does not.

The principal sees the outcome in its request reply under `auto_grant`
(`granted`, and the reason when it was not).
