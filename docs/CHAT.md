# Node chat (planned)

Text chat between the people at the PCs of one eef network, like the chat in
a LAN VPN client. It is people-to-people only; talking to a model is eve's.
Status: in progress on `validation/v0.5/chat`. Built: the coordinator's
relay and journal (`GET`/`POST /api/node-chat`), delivery over the eef
nodes' sessions, history and notices on eef nodes with `eef.chat` enabled
(`eefn modules enable eef.chat`), and the dashboard's chat page, which writes
as the coordinator's PC. From an eef node: `eefn network chat "text" [--to
<node>]` sends through the running eef node (a `chat.post` submission, so the
coordinator stamps the authenticated sender), and `eefn network chat-history`
reads this PC's history. The overlay notice is click-through, so a reply
goes from the tray: its Chat item opens the eef node app's chat view
(`/chat`, served by the eef node on this PC), which reads and sends through
`GET`/`POST /api/v1/chat`. Each notice ends with that hint.

## Shape

- An optional module, `eef.chat`, built only on eef's public API. Without it
  nothing about chat runs or is stored.
- One network channel that every PC in the network sees, and direct
  messages between two PCs (later: between principals, once 0.5 principals
  exist).
- A message is plain text, at most 4 KiB, with its sender PC, sender name,
  time and a random id. Attachments (images, files) come later, through the
  existing reviewed file transfer, never inline.

## Delivery

- The sender's eef node hands the message to the coordinator, which checks
  that the sender is a trusted node of this network and that the recipient
  is (for a direct message), journals it, and forwards it to the connected
  recipients over their existing authenticated sessions. Radmin VPN or LAN
  links work the same, since nothing new listens.
- A recipient that is offline gets it when it reconnects, from the
  coordinator's journal, up to a bounded backlog (for example 500 messages
  or 7 days, whichever is first).
- No message runs anything. Text is shown as text, never as markup or links
  that open by themselves.

## Showing it

- A new message appears through the notification overlay, with the sender's
  name. Long messages page like subtitles, a few lines at a time; the owner's
  notification settings (quiet hours, full-screen, sounds) apply to chat too.
- The module adds a "chat" page to the dashboard: the channel, the direct
  conversations, unread counts and a box to write in.
- CLI: `eef chat send [--to PC] TEXT` and `eef chat list [--with PC]
  [--limit N]`, both `--json`.

## Storage

Chat history needs per-module storage, a core piece (built:
`crates/eefn/src/module_storage.rs`, `module-data/<id>/` beside the config,
64 MiB by default):

- each module id gets its own data folder under the PC's data directory,
  with a size quota the owner can see and change;
- a module reads and writes only its own folder, through the API;
- removing the module removes its folder (moved aside first, like removed
  dashboards), and the dashboard says how much it frees.

Each PC keeps its own history in `eef.chat`'s folder; the coordinator keeps
only the bounded delivery journal.

## Not in scope

Voice, video, presence beyond "online", read receipts, end-to-end keys
separate from the network's own session keys, and chat with people outside
the network.
