# Connect from anywhere (eef-connect)

`eef-connect` is a helper program that comes with every eef node and lets a node reach its
coordinator when the two PCs are on different networks. It needs no port
forwarding, no account and no extra app. LAN, Radmin and Tailscale addresses
keep working and are tried first.

It is built apart from the eef workspace, from `crates/eef-connect`, on
[iroh](https://docs.iroh.computer) 1.6. eef and eefn never link it.

Status: tested with real eef and eefn between two network namespaces behind
simulated routers, and the helper alone between two PCs, also between a home and
a public Wi-Fi. Not yet tested with eef itself between two real internet
connections.

## Using it

Nothing needs setting up. The helper is the module `eef.connect`, which the eef
node installer brings along, turned on. The coordinator's PC needs an eef node
too; eef uses the helper that eef node runs.

1. On the coordinator: `eef invites create`, as always. The answer says
   `"connect_from_anywhere": true`.
2. On the other PC: `eefn connection join` with the code, as always.

The helper sleeps until an invite is open or a PC joined with one: it opens no
port and contacts nobody. A minute after the last one is gone it sleeps again.

Setup can allow it in Windows Firewall ([firewall notes](WINDOWS-FIREWALL.md)).
Otherwise Windows asks the first time it wakes. eefn runs the helper from one place, `module-programs/eef.connect`
beside its config, so an update does not make Windows ask again.

To do without it: `eefn modules disable eef.connect`. It stops within seconds
and stays off through updates. PCs that joined only through it can't reach the
coordinator then.

Joining tries the invite's addresses and the helper at once and keeps the first
that answers. It gives up on the helper after three minutes. Later connections
try the ordinary addresses first and the helper last.

## What eef and eefn do

- While an invite is open, eef keeps it in the helper (`add`). Once used, eef
  confirms the helper key that the joining eef node sent inside its pinned
  connection. A cancelled or expired invite, a removed PC and a replaced
  sign-in are taken out again. eef checks every two seconds and repeats what
  failed, so nothing depends on the helper running at that moment.
- eef opens a second port on 127.0.0.1 for the helper, only while the module is
  enabled and an invite or PC uses it. The network-wide key is refused there.
  While eef has that port it keeps `target.lock` in the helper's data folder
  locked. Without that lock the helper passes nothing on, so a joined PC never
  reaches another program that got the port after eef stopped.
- The joining eef node adds the invite, joins, confirms, and drops the pairing
  of the network it left. If joining fails, it removes the invite again.
- Pairings another program made in the helper are left alone.

## How a path opens

1. Both PCs share a 32-byte pair secret from the invite.
2. Each publishes its current addresses on the BitTorrent DHT. The record is
   encrypted and stored under a key derived from the pair secret, so other
   people can neither read it nor tell whose it is. It is also signed.
3. While connected, each names its addresses to the other again whenever they
   change. Both keep the last ones, with the address that worked, and dial them
   first next time, without waiting for any lookup.
4. Each keeps dialing the other from one fixed UDP port. Its own packets open
   its router and firewall for the other's.
5. If two tries fail, they take turns. Some routers, measured on a public Wi-Fi,
   close a way when a packet from outside arrives before one from inside, and
   open it again only after 30 seconds without any packet. So in rounds of 65
   seconds both are quiet for 40, then one goes first and the other follows 10
   seconds later. Who goes first changes every round, but
   while a PC joins it is always the coordinator's. This goes by the PCs'
   clocks, which may be 10 seconds apart, and helps only if both helpers are 0.4.3 or newer.

| PC A | PC B | Direct path |
|---|---|---|
| IPv6, or IPv4 behind a normal router or an easy CGNAT | the same | yes |
| Reachable from the internet | anything | yes |
| Easy CGNAT that only admits the port it dialed | strict NAT (new port per destination) | no |
| Strict NAT | strict NAT | no |

The "no" rows need a relay. Relays are off until the owner chooses one
(`relay`: `public`, or your own relay's address). A relay cannot read the
traffic, but it sees both IP addresses.

## Limits on what it can do

- A host passes traffic to one loopback port only (`target`). Use eef's
  connect listener, never the normal node port or the dashboard.
- The pinned certificate, pairing, credentials and grants of eef run
  unchanged inside the path. A path is not a permission.
- An invite's place takes one PC, before it expires. Unknown PCs are refused.
  With an invite for several, the PC that joined moves to a place and pair
  secret of its own (`confirm --own`), made on both sides from its credential,
  and the invite's place waits for the next. A PC that took the place but did
  not join within three and a half minutes loses it. While such an invite is open,
  the helper stays awake and looks for new PCs about once a minute.
- A joined PC is dropped when its invite expires, unless eef confirms on both
  sides that its own pairing succeeded (`confirm`).
- Removing a PC closes its open connections within about a second.
- Addresses named by the other PC are dialed only if they are ordinary ones:
  no loopback, link-local or multicast, and no port below 1024.
- At most 8 connections per PC. `tunnel_opened` events name the PC behind each
  local port, since eef sees every one as 127.0.0.1.
- The key, pair secrets and last addresses are kept in `state.bin`, and this
  PC's own public address in `address.bin`, protected with DPAPI on
  Windows and file mode 0600 elsewhere.
- Publishing and looking up run side by side, and the first valid record is dialed
  at once. Without internet, the helper starts after at most 8 seconds.
- DHT nodes see that an IP address does a lookup, as with any torrent app. The
  helper runs only short lookups and never serves other people's.

## Commands

```powershell
eef-connect id --data DIR                                  # this PC's public key
eef-connect add --data DIR --name laptop --expires-ms T    # coordinator; pair secret as hex on stdin
eef-connect add --data DIR --name coordinator --join KEY --listen 127.0.0.1:PORT --expires-ms T
eef-connect target --data DIR 127.0.0.1:PORT               # coordinator; eef's connect listener, used only while eef holds target.lock
eef-connect confirm --data DIR laptop [--id KEY]           # after eef has paired it
eef-connect confirm --data DIR INVITE --id KEY --own NAME  # the same, with a name and secret of its own (hex on stdin)
eef-connect remove --data DIR laptop
eef-connect list --data DIR
eef-connect export --data DIR                              # coordinator; SECRET: its key and the PCs that joined
eef-connect import --data DIR                              # become that helper; what export printed on stdin
eef-connect run --data DIR --settings settings.json
```

`run` opens nothing until a PC is added. It writes one JSON event per line, never with an address, and follows `add`, `confirm` and `remove` without a
restart. As a module service:

```json
{"command": "bin/eef-connect.exe", "args": ["run", "--data", "{data}", "--settings", "{settings}"], "restart": "always", "endpoint": true}
```

On a node, `run` offers its local port to eefn in `endpoint.json` once the
coordinator is confirmed, and withdraws it when the coordinator is removed.

Settings: `{"target": "127.0.0.1:PORT", "relay": "off", "bootstrap": []}`. All
are optional. eef sets the target itself; `bootstrap` names lookup nodes to use
instead of the public network. Set them with
`eefn modules service-settings eef.connect settings.json`.

## Building and testing

`node tools/build-connect-module.mjs <program> <archive.zip>` packs the module.
Raise the version in `crates/eef-connect/Cargo.toml` with every change that
ships: an eef node takes the helper from a new installer only if it is newer.
`node tools/test-connect.mjs` runs the whole path with the real programs and a
private lookup network: invite, join, restarts, removal and rejoining. Its first
lines say how to put the two PCs behind simulated routers.

## Connection check

`eef-connect check start` prints a code, and `eef-connect check join CODE` on
the other PC reports whether they connect, how, and how fast. It exchanges
pings and filler bytes only, gives no access to either PC, and writes no files.
With a VPN on, it may connect through that. `--from ADDRESS` uses only that
address of this PC, for example the one of its Wi-Fi.
