# Invites

An invite adds PCs to an eef network. By default it adds one, within an hour.
It can also be for up to 100 PCs or for any number, and last up to 7 days or
until it is cancelled.

## Adding a PC

1. On the coordinator: `eef invites create`. It prints a code, valid for 60
   minutes. Nothing restarts.
2. Send the code to the other PC privately. Whoever uses it first joins.
3. On that PC: `eefn connection join`, then paste the code. It connects after a
   short restart of the eef node.

The dashboard does the same: **Invites** makes, lists and revokes them, and the
eef node's own **Network** page takes one.

When neither PC can reach the other's addresses, the connect helper that comes
with every eef node finds a way ([CONNECT.md](CONNECT.md)). The steps stay the
same.

The new PC starts as **borrowed**: nothing runs on it unless a request names it.
Mark your own PCs with `eef nodes trust --node <id> --owned`. Joining changes no
feature permission on the PC that joins.

| `eef invites` | |
| --- | --- |
| `show` | Invites, their state, and which eef node used each |
| `create --minutes <5-10080>` | How long it can be used; 60 by default, 0 until you cancel it |
| `create --uses <1-100>` | How many PCs may join with it; 1 by default, 0 without a limit |
| `create --role <id>` | The [role](ROLES.md) each PC that joins with it gets |
| `create --address <host:port>` | Where the other PC reaches this one, up to 4 times. Left out, this PC's own addresses are used |
| `create --label <text>` | A note for your own list |
| `create --node <id>` | Only that eef node can use it |
| `create --node <id> --owned` | It is your own PC, not a borrowed one |
| `create --node <id> --rejoin` | It was in this network before; its old sign-in is replaced |
| `cancel --id <id>` | Cancel an invite. Who joined with it already stays |

`--node` and an invite that lends a model are for one PC. An eef node older than
0.5.0-alpha.32 cannot use an invite for several.

`eefn connection join` also takes the code as an argument, from `--code-file`,
or through a pipe. An eef node that already has its own credential for a network
refuses to join another one unless you add `--replace`.

`--backup` keeps the eef node in its network and adds the one that invites only
as a [backup](BACKUP-COORDINATOR.md).

The same commands are at `/api/commands/invites` on the coordinator and
`/api/commands/connection/join` on the eef node, for the owner on that PC only.

## Settings in a link

An invite can be sent as a link to the other PC's own Settings page, together
with settings you suggest:

`http://127.0.0.1:51336/#settings?name=Game%20PC&start=on&invite=<code>`

It works on a PC that already has the eef node. The page lists what is in the
link. Joining is ticked, everything else is left for the person there to tick,
and nothing changes until they press **Apply**.

| In the link | |
| --- | --- |
| `invite` | The code, with `-` for `+` and `_` for `/` |
| `name`, `area` | Up to 100 characters; an area as `Home / Office` |
| `start` | `on` or `off`: start with Windows |
| `updates` | `ask`, `auto` or `off` |
| `speakers`, `voice` | `on` or `off`: play sound, read text aloud |
| `model` | `on`: ask the model on the PC that the invite names |

Anything else is refused and named on the page, also everything that reaches
into the PC, such as files, programs, camera, microphone, screen, mouse and
keyboard, or the bypass. The part after `#` is not sent to any server, but
whoever has the link has the invite, so send it privately. **Copy as a link** on
the Invites page and **Copy the link** under **Invite a friend** make one.

## Removing a PC

`eef credentials revoke --node <id>` takes effect at once: its connection ends
and its credential no longer works. It cannot come back with an old invite, nor
with the network-wide key. Only an invite made with `--node <id> --rejoin`, or
an explicit `eef credentials provision --rotate`, lets it back in.

Removing a PC also cancels the open invite for several that it came with, or it
could come back with the same code under another id. Make a new one for the
others.

## The coordinator's own PC

eefn finds eef on the same PC by itself and signs in with the network-wide key.
That is enough to appear on the pages, but not for jobs, notices or chat. So
about ten seconds later eefn asks that coordinator, over the owner's local API,
for an invite in its own name, and joins with it. The PC counts as the owner's
own unless it was marked otherwise before. eefn's runtime restarts once for it.

This happens only while the eef node is paired by itself with a coordinator on
this PC and same account. eef writes the fingerprint of its certificate to a
file in this account's folder, and eefn joins only with an invite that has that
certificate and this PC's address. A PC that was removed is refused as above. If the
coordinator later gets another port, its own PC follows it, and the pinned
certificate still has to match.

## What is in the code

The coordinator's addresses and public certificate, the invite's id, its expiry
and a random 256-bit secret. It holds no network key and no credential.

- The joining eef node connects with TLS 1.3 pinned to that certificate before
  it sends anything private, so another PC at that address learns nothing but
  the invite's id.
- It then sends the secret and a credential it made itself. The coordinator
  stores only the SHA-256 of the secret, marks the invite used and saves the
  credential.
- If the answer is lost, the same eef node can send the same request again and
  gets the same answer. Nobody else can, and a retry never brings back an eef
  node that was removed since.
- A wrong secret and an unknown invite get the same answer. Reasons such as
  "expired" are given only to someone who has the secret.
- An invite never takes over an id the network already knows, whether its eef
  node is connected, was marked, or was removed. Use `--node` for those.

At most 32 invites can be open at once.

With an invite for several PCs, everyone who has the code can join until it is
full, ends or is cancelled, also people it was passed on to. Each still starts
as borrowed. Each makes its own credential, and the connect helper gives each a
pair secret of its own made from that ([CONNECT.md](CONNECT.md)). A role is given
once, when the PC joins; a role that lets its PCs work without asking lets
everyone with the code do so.

## Older codes

`eef invite` still makes the 0.4 code, which contains the network-wide key. It
never expires and works for any number of PCs, so use invites instead. A new
installation takes that key only from its own PC, whose eef node joins with it
by itself, and makes no 0.4 codes. An installation from before 0.5 keeps taking
it from everywhere, because its other PCs may still use it. Once those have
their own credentials, limit it with
`eef credentials legacy --allow true --this-pc-only`, or turn it off with
`eef credentials legacy --allow false`. An eef node older than 0.5 cannot use an
invite.

## Limits on connections that have not signed in

The node port keeps at most 256 connections waiting to sign in, and at most 16
from one address outside this PC. More are closed at once. A failed accept does
not close the port.

## Events

`node.invite_used` names the invite and the eef node. `node.credential_replaced`
names an eef node that was removed or got a new credential, with `removed` and,
in `connect`, the invites (`invite_id`, `connect_key`) whose connect settings no
longer belong to it.
