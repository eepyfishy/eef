# Principals

A principal is an automation identity the owner creates, bound to one eef node.
It answers "which automation, on which eef node, asked for this?". It grants
nothing: a request signed by a principal still needs the owner's approval
exactly like any other request. Standing grants, which may later let some safe
requests through without asking each time, are separate and off by default.

## Creating and enrolling

1. On the coordinator, the owner runs
   `eef principals create --node <eef node id> --name <name>`.
   The principal starts `pending`, and the reply shows a one-time enrollment
   code. The code is not stored (only its SHA-256) and is never shown again.
2. On that eef node, run
   `eefn principals enroll --principal-id <id> --code <code>`.
   The eef node generates an Ed25519 key, keeps the private half in
   `principal-keys.json` beside its configuration, and sends only the public
   half over its own pinned-TLS connection.

Enrollment is refused, with one answer for every case, when the code is wrong,
already used, the principal is revoked, or the request comes from any other
eef node. A refused enrollment keeps no key.

## Signed requests

`eefn principals request --principal-id <id> --kind <kind> --payload <json>`
(or `POST /api/commands/principals/request` on the eef node's local API) sends
one request signed as the principal. The signature covers the principal, the
eef node, the request kind, a digest of the payload and operation ID, a
single-use nonce, and the issue and expiry times (30 s by default, 60 s at most).

The coordinator refuses the request, and does nothing else with it, unless all
of these hold:

- it arrived over the eef node's own pinned-TLS session;
- the principal is active and bound to that eef node (a copied key does not
  work on another eef node);
- the signature is valid for exactly this kind, payload and operation;
- it has not expired and is not issued more than 5 s in the future;
- its nonce was never used (checked and recorded in the same journal
  transaction, so a replay is refused even across restarts until it expires).

Accepted requests are journaled (principal, eef node, kind, operation ID, time;
never the payload) and published as `principal.request`.

## Owner commands

- `eef principals show`: principals (never keys) and recent signed requests.
- `eef principals revoke --id <id>`: from then on its requests are refused.
- `eefn principals show`: which principals this eef node holds keys for.

Only the owner, through the coordinator's local loopback API, can create or
revoke principals. Nothing a principal sends can create, widen or approve
anything.

## Compatibility

Standing grants and the safe auto-grant list are in [STANDING-GRANTS.md](STANDING-GRANTS.md).

A 0.4 coordinator ignores the signature and treats the request as an ordinary
request from that eef node, which still needs approval. Principals and their
request log are additive tables in the existing job journal.
