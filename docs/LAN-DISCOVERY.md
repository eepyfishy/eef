# Finding coordinators on the local network

Off by default. The usual way to join stays the same: the coordinator's owner
runs `eef invite` and the new eef node pastes the private code, over the LAN,
Radmin or a manual address.

## Turning it on (coordinator)

Set `lan_discovery.enabled: true` in the coordinator's settings
(`eef config show` / `eef config save <file>`) and restart eef. The
coordinator then listens on UDP port 51337 on this PC's networks, so Windows
Firewall asks once. Turning it off again closes the port at the next start.

## Looking (eef node)

```powershell
eefn discover [--wait-ms 1500]
```

sends one broadcast on the local network and lists the coordinators that
answered: their id, PC name, address and the port eef nodes connect to.
The eef node app's Network page has the same as "Look on this network"
(local API `GET /api/v1/discover`), with a button that adds a found address
to the saved connections; the connection code is still needed.

## What it is not

- An answer grants nothing. Joining still needs a private invite from that
  coordinator's owner, and the owner still approves the eef node.
- An answer holds no secret: no network key, credential or certificate.
- A coordinator answers only the exact ask, at most five times a second.
- Broadcasts stay on the local network segment; Radmin or other routed
  networks need the address typed in, as before.
