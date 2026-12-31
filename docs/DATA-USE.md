# Data use and speed

eef counts what it sends to and receives from each eef node, and what for:

| Shown as | Counts |
|---|---|
| eve and AI models | questions to models and their answers, model lending |
| Camera, screen and sound | pictures, recordings, speech |
| Chat and files | node chat, its files, file jobs |
| Modules | module storage and messages between modules |
| Speed tests | the filler of a test |
| Everything else | status, settings, updates and the connection itself |

- **What is counted.** The size of eef's own encrypted messages. The few percent
  that TLS and the network add are not in it, and neither are downloads from the
  internet or other programs. eef does not look at what other programs do.
- **Where it is kept.** On the coordinator, in `data/traffic.json`: one line of
  sums per day, eef node and use, for 62 days. No contents and no addresses.
- **Where it shows.** On the Network page, on each node's page, and as `traffic`
  and `way` of each node in `GET /api/commands/nodes`.

## Speed

`eef diagnostics --node NAME --speed`, the "Test speed" button and
`POST /api/diagnostics/speed` send filler to the eef node and get filler back,
over the connection eef really uses. A test sends up to 12 MB.

A small test, up to about 3 MB, runs by itself once an eef node was connected
for a minute in a way that its last test did not use: through the local network,
Radmin VPN, Tailscale, iroh or the internet. It waits while the node is in use.
An eef node older than 0.5.0-alpha.97 cannot be tested.

## Last values of an offline node

The coordinator keeps what each node last said of itself, such as its CPU, GPU
and memory use, and the graph of its last 10 minutes. It is saved every minute
and when eef closes, in `data/last-seen.json` on the coordinator. So a node that
is offline stays listed with those values after eef restarts. They go when the
node is removed from the network.
