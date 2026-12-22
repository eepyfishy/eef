# Connect from anywhere (eef-connect)

`eef-connect` is an optional helper program that lets a node reach its
coordinator when the two PCs are on different networks. It needs no port
forwarding, no account and no extra app. LAN, Radmin and Tailscale addresses
keep working and are tried first.

It is built apart from the eef workspace, from `crates/eef-connect`, on
[iroh](https://docs.iroh.computer) 1.6. eef and eefn never link it.

Status: tested between two network namespaces behind simulated routers. Not
yet tested between two real internet connections, and not wired into eef.

## How a path opens

1. Both PCs share a 32-byte pair secret from the invite.
2. Each publishes its current addresses on the BitTorrent DHT. The record is
   encrypted and stored under a key derived from the pair secret, so other
   people can neither read it nor tell whose it is. It is also signed.
3. Each keeps dialing the other from one fixed UDP port. Its own packets open
   its router and firewall for the other's.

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
- An invite joins one PC, once, before it expires. Unknown PCs are refused.
- A joined PC is dropped when its invite expires, unless eef confirms on both
  sides that its own pairing succeeded (`confirm`).
- Removing a PC closes its open connections within about a second.
- Addresses named by the other PC are dialed only if they are ordinary ones:
  no loopback, link-local or multicast, and no port below 1024.
- At most 8 connections per PC. `tunnel_opened` events name the PC behind each
  local port, since eef sees every one as 127.0.0.1.
- The key and pair secrets are kept in `state.bin`, protected with DPAPI on
  Windows and file mode 0600 elsewhere.
- DHT nodes see that an IP address does a lookup, as with any torrent app. The
  helper runs only short lookups and never serves other people's.

## Commands

```powershell
eef-connect id --data DIR                                  # this PC's public key
eef-connect add --data DIR --name laptop --expires-ms T    # coordinator; pair secret as hex on stdin
eef-connect add --data DIR --name coordinator --join KEY --listen 127.0.0.1:PORT --expires-ms T
eef-connect confirm --data DIR laptop                      # after eef has paired it
eef-connect remove --data DIR laptop
eef-connect list --data DIR
eef-connect run --data DIR --settings settings.json
```

`run` writes one JSON event per line and follows `add`, `confirm` and `remove` without a
restart. As a module service:

```json
{"command": "bin/eef-connect.exe", "args": ["run", "--data", "{data}", "--settings", "{settings}"], "restart": "always", "endpoint": true}
```

On a node, `run` offers its local port to eefn in `endpoint.json` once the
coordinator is confirmed, and withdraws it when the coordinator is removed.

Settings: `{"target": "127.0.0.1:PORT", "relay": "off"}`. Both are optional.

## Connection check

`eef-connect check start` prints a code, and `eef-connect check join CODE` on
the other PC reports whether they connect, how, and how fast. It exchanges
pings and filler bytes only, gives no access to either PC, and writes no files.
