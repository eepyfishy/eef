# Node chat

Text chat between the people at the PCs of one eef network: a channel for
everyone, direct messages and rooms. It is people-to-people only; talking to a
model is eve's. Chat is the optional module `eef.chat`. It is on for a new eef
node; once someone turns it off there, it stays off. This page describes v2.

v1 (0.5 test builds up to test.7) let the coordinator read and store every
message as plain text, direct messages included. v2 replaces it.

## The privacy rule

**Only the PCs in a conversation can read it.** Messages are encrypted on the
sender's PC and decrypted on each recipient's PC. The coordinator passes on
sealed messages that it cannot open. There is no plain-text fallback: a PC
that cannot receive sealed messages, because chat is off there or its eef node
is too old, is shown as "off" and gets nothing.

| Who | What they can see |
| --- | --- |
| PCs in the conversation | The messages sent while they were in it |
| Other PCs in the network | Nothing |
| The coordinator, its owner, its backups and snapshots | Which PC sent something to which PCs, when, and its rounded size; for a [file](#files), its size to the next 128 KiB and which PC saves it. Never the text, the room's name, a like, or a file's name or content |
| Someone listening on the network | Encrypted traffic |
| eve, another module, a model, or a client with a grant | Nothing of node chat. There is no chat grant, so no chat request can be made with one. A module sees only [its own groups](#groups-of-a-module) |
| A Python module, or the active dashboard | **They can read chat today.** A Python module runs as the same Windows user, and the dashboard is the page that shows chat. This stays true until modules run in a sandbox, so install only ones you trust |
| Another Windows account, or someone with a copy of the files | Nothing readable: history and keys are encrypted for this Windows account, and chat requests from another account are refused |
| Any other program running as the same Windows user | It can read chat, like anything else that user can open. eef cannot prevent this |
| A screen recording or stream | Not the overlay, when it shows chat text (see [notices](#logs-events-and-notices)). The chat page is an ordinary window and is captured |

A person at a PC in the conversation can always copy or photograph what they
see. Neither encryption nor deletion changes that.

## Keys

- With `eef.chat` enabled, an eef node makes a long-lived Ed25519 **identity
  key** and an X25519 **sealing key**. The private halves never leave the PC.
- The sealing key is replaced every day. The old one is destroyed 8 days
  after that, once no waiting message can need it. A key stolen later does not
  open older traffic that someone recorded.
- An eef node publishes a **card**: its node id, both public keys, the
  coordinator's certificate fingerprint and a generation number that only
  grows, signed by its identity key. The coordinator hands out the cards of
  trusted PCs that have chat enabled. Others refuse a card for another
  coordinator, or with a lower generation than one they have seen, so an old
  card cannot be handed out again.
- Each PC remembers the first identity key it sees for every other PC. If it
  ever changes (a reinstall, or someone in the middle), nothing more is sealed
  to that PC until the person accepts the new key, and messages under the new
  key are not shown as coming from that PC. A key that was replaced is never
  offered again, so an old message or card cannot bring it back.
- Chat works only on sessions with the PC's own credential
  (`credential_transport`). A PC still signing in with the old shared network
  key can publish no card and gets no messages, because anyone with that key
  could sign in under its name. It is shown as "pair again to chat".
- The coordinator hands out the cards, so a hostile coordinator could give
  false ones the first time two PCs meet. To rule that out, both people can
  compare a **safety code** by voice or side by side, and mark the PC as
  verified. It is 60 digits: 30 for each PC, made from its node id and identity
  key. Accepting a key or marking a PC verified must carry the exact code that
  was shown, so a key that changes in between is not accepted by accident.
- `reset_identity` replaces this PC's identity key, for when it may have been
  stolen. Every other PC must then accept the new key.

## A sealed message

Standard pieces only: HPKE (RFC 9180, X25519, HKDF-SHA256, AES-256-GCM),
AES-256-GCM and Ed25519.

1. The content is JSON: conversation, send time, the list of recipients, the
   coordinator's fingerprint, the room's revision, and one action (text, like,
   delete, read, room, leave). It is signed with the identity key over a fixed domain string,
   the message id, the sender, the recipients and the content, then padded to
   a multiple of 256 bytes.
2. A fresh random key encrypts it once. The message id and sender are bound in
   as associated data.
3. That key is sealed with HPKE to each recipient's sealing key, bound to the
   message id, sender and that recipient.

The coordinator adds only the sender, taken from the authenticated session, and
the time it arrived. It forwards to each recipient the shared body and that
recipient's own key.

A recipient refuses a message when the signature is not from the remembered
identity key; when the signed sender, id or recipients differ from the
envelope; when it was made for another coordinator; when that sender's id was
seen before; when the send time is more than 8 days old or 10 minutes ahead; or
when the sender is not a member of the room. A direct message is filed under
its sender, whatever it claims.

An id is recorded only once the signature is checked, together with the
message, and under its sender, so nobody can use up someone else's id. Seen ids
are kept for 9 days, separately from history, so deleting a message does not
let it be replayed. Anything older than the ids already forgotten is refused,
even if this PC's clock was wrong for a while.

Line breaks aside, control characters and the invisible characters that reorder
text are removed, both when sending and when receiving.

## Rooms

- A room has a random id, a name, an owner (the PC that made it), members and
  a revision. Only the owner's signed changes count, and only newer revisions.
  The coordinator cannot add anyone. Everyone in the room sees who is in it,
  and sees a line when that changes.
- Every room message names the revision its sender knew. A PC that sees a newer
  one than its own, from a member, asks the owner and sends nothing to the
  room until the change or the owner's answer has arrived. A claim the owner
  does not confirm is dropped, and that PC's claims are ignored for a day. So a
  member can hold a room up only while its owner's PC is offline.
- A room's id is made from its owner's node id and a random number, so no other
  PC can claim to own it. A room is kept only once its owner's own message
  about it arrives. One PC can have others in at most 40 of its rooms.
- Rooms are separate from node groups. A node group belongs to the coordinator
  and may change automatically, so using one directly could add a reader
  without anyone in the room agreeing. The page may offer "start a room from
  this group", which copies the members once.
- A room you left, or that ended, shows no members: your PC no longer hears who is
  in it.
- A new member sees only messages sent after they joined. A removed member
  keeps what they already received and gets nothing new.
- **Everyone** is every trusted PC with chat enabled. The coordinator's owner
  decides which PCs those are, so it is only as private as the network. The
  page says so. It includes borrowed PCs, which are marked in the list. A PC
  that joins later gets none of the earlier messages: they were not sealed to
  it. There is no shared channel key to replace when a PC leaves.

## Groups of a module

A module can have groups of its own, such as a group chat with eve on eve's
page. They use the same sealed delivery and the same rules as rooms, and stay
apart from node chat: node chat lists none of them and shows no notice for
them, and a module reaches neither node chat nor another module's groups.

- The person at a PC lets a module have groups once
  (`eefn modules permit <module> groups`), and chat has to be on there.
- Whoever made a group adds and removes people. Someone added sees nothing
  from before; someone removed gets nothing more.
- The module itself speaks only from the PC where the group was made, and its
  words are marked as its own. No other member can send something as the module.
- A PC whose eef node is older than this refuses the group and does not see it.

## Names

A name shown in chat comes from the coordinator owner's name for that PC, else
the PC's own name. When two PCs would show the same name, both show their node
id beside it. Renaming never changes who a message is from: that is the node
id and its identity key.

## Storage and deletion

- **The coordinator** holds sealed messages only until each recipient confirms
  it has stored them, at most 7 days. One PC can have 200 messages and 2 MiB
  waiting, and all together 16 MiB. A PC over its limit is refused; it never
  pushes out anyone else's messages. The age limit runs on a timer and at
  start, not only when someone writes. The v1
  plain-text journal (`data/chat.json`) is deleted when v2 first starts.
- **Each PC** keeps its own history in the module's storage, encrypted with a
  random key. That key and the private keys are wrapped with Windows data
  protection (DPAPI) for the current account. The newest 5,000 messages of
  each conversation are kept, up to 40 MB in all; beyond that the largest
  conversation loses its oldest first, so a flood in one never costs another
  its history. The owner can also set a number of days, applied on a timer.
- A message that a PC cannot store is not confirmed: it stays at the
  coordinator and the sender still sees it as waiting.
- **Delete my message** removes the text here, removes any copy still waiting
  at the coordinator, and asks the other PCs to remove it. Each shows "message
  deleted", also when the request arrives before the message. A PC that is
  offline does so when it reconnects. A changed copy of
  eef could ignore this, and the page must not promise otherwise.
- **Clear a conversation** removes it from this PC only.
- **Turning chat off** withdraws the card, so nothing more is sent here.
  Removing the module removes its folder.
- v1 history on a PC is encrypted into the new store, then the old file is
  deleted.
- If the store cannot be opened (its files came from another account, for
  example), chat says so and does nothing. `reset` moves the old files aside
  and starts over with a new identity.

## A PC that leaves the network

When the coordinator's owner removes a PC or gives it a new credential, its card
and waiting messages are dropped at once and the others stop sealing to it, in
rooms too. The sender sees that such a message was not delivered. It keeps
the history it already has. Nobody can take that back remotely, and the page
says so.

A sender that is offline when a room changes learns of it before it can send,
because waiting messages are delivered first. Two actions at the same moment
can still cross: a message sent in that instant may reach the PC being removed.

## Logs, events and notices

- No chat text, room name, file name or key goes to a log, the event history,
  diagnostics, a support report, a coordinator snapshot or an error message.
  The coordinator publishes no chat event.
- A received message shows through the notification overlay. The notice list
  stores only "New message", never the text. Only eef's own overlay is given
  the text; a replacement overlay from a module gets "New message".
- The overlay is left out of screenshots, recordings and streams while it shows
  chat text. If Windows refuses that, it shows "New message" instead.
- Each PC's owner chooses what the overlay shows: the text (default), only who
  wrote, or nothing; and for which messages: direct messages and rooms (a
  new node), all, none, or only those sent with "also show on their screen".
- Text is shown as text: no markup, no link previews, no fetching.

## Files

One file per message, from 1 byte to 100 MB, with or without text.

- **Sending.** The sender's eef node keeps a copy, encrypted with a key made
  for this file alone. The key, name, size and SHA-256 travel inside the
  sealed message. Recipients see that a file is offered; nothing downloads
  until one of them presses Save.
- **Saving.** The recipient's eef node asks for up to four pieces of 128 KiB
  at a time. The coordinator passes each request to the sender and the sealed piece
  back. It holds pieces in memory only, at most 48 requests at once and 12 for
  one PC, gives up on one after 20 seconds, and discards a piece that nobody
  asked that sender for. Every piece is filled up to the same size. While the sender's PC is off the download waits and
  then continues by itself. Restarting the recipient's eef node ends a
  download; press Save again.
- **Who gets it.** The sender's eef node decides: only PCs that the message was
  sealed for and that were not skipped, only while their key is the accepted
  one, and only until the message is deleted or 7 days old. A PC that was
  removed gets nothing at once, and a file it was sending counts as gone. A replaced PC never has the file's key.
- **Where it goes.** The folder in `files_to`, else this account's Downloads
  folder. Only the person at this PC can set it or start a download, through
  the same caller check as the rest of chat. The file has a `.part` name until its
  size and SHA-256 are checked and it has the Windows "from another computer"
  mark. (A FAT drive cannot hold the mark; the file is kept without it.)
  Then it gets its name. An existing file is never replaced: the new one
  becomes `name (2)`. Nothing opens by itself.
- **Names.** Folders, drives, streams, control characters, characters that
  reorder text, reserved names such as `CON`, and dots or spaces at the end are
  removed by the sender, and a recipient refuses a message whose file name still
  has any. A name that Windows acts on by merely showing the folder, such as
  `.lnk`, `.url` or `desktop.ini`, gets `.download` added, as in browsers.
- **Space.** Sent copies take at most 500 MB on a PC, at most 3 files are saved
  at once, and neither starts when it would leave less than 1 GB free. A file
  that was added but not sent is dropped after an hour.
- **Deleting** the message deletes the sender's copy and stops downloads. It does not
  remove a file someone already saved.

A PC with an eef node from before files refuses a message that carries one, and
shows nothing. Update every PC in the conversation first.

## Using it

The person at a PC chats as that PC's eef node, on the coordinator's PC too:
the coordinator itself has no chat identity, so nothing can write as a person
from there. Its dashboard passes chat requests to the eef node on the same PC.
Chat is never readable through the coordinator for another PC.

Everything goes through one command, on loopback only and behind the owner
API's origin checks. The caller must run under the same Windows account as the
eef node, and the coordinator checks that the eef node it passes a request to
does too. The eef node serves it at `/api/commands/chat`; the
coordinator passes the same path to the eef node on its own PC. The CLI is
`eefn chat ...`, or `eef chat ...` on the coordinator's PC.

| `operation` | Fields | |
| --- | --- | --- |
| `state` | | People, conversations with unread counts and a `revision` that grows with every change, settings, features, `problem` |
| `messages` | `conversation`, `before?`, `limit?` | One conversation, oldest first |
| `send` | `conversation`, `text`, `reply_to?`, `show?`, `client_id?`, `file?`, `file_name?` | At most 4,096 bytes; may be empty with a file. `file` is the id of an upload. A `client_id` (a UUID) makes sending again safe |
| `like` | `message`, `on` | |
| `delete` | `message` | Own messages only |
| `file_save` | `message` | Download its file to this PC |
| `file_cancel` | `message` | Stop that |
| `read` | `conversation`, `message` | Marks read up to it |
| `room_create` | `name`, `members` | |
| `room_set` | `conversation`, `name?`, `members?` | Owner only |
| `room_leave` | `conversation` | |
| `accept_key` | `node`, `safety_code` | After a key change |
| `verify` | `node`, `safety_code`, `verified?` | After comparing codes |
| `settings` | `changes`: `notices`, `show_text`, `seen`, `keep_days`, `files_to` | `keep_days` of 0 or null sets no limit in days. `files_to` is an existing folder; empty or null is Downloads |
| `clear` | `conversation` | This PC only |
| `reset_identity` | | A new identity key |
| `reset` | | Moves this PC's chat data aside |

To send a file, first post its bytes to `/api/commands/chat/file` as
`application/octet-stream` with a `Content-Length`. The answer's `file` is the
id for `send`, and stays valid until a send succeeds, for up to an hour. On the
command line, `chat send <conversation> [text] --file <path>` does both.

A message with a file has `file`: `name`, `bytes` and `state`. For the sender
the state is `sent`, or `gone` when it is no longer kept. For the others it is
`offered`, `saving` or `waiting` (the sender's PC is not answering) with
`received`, `saved` with `path`, `failed` with `error`, or `gone`.

A conversation id is `everyone`, `pc:<node id>` or `room:<uuid>`.

A refusal the page can act on is HTTP 409 with a `code`: `key_changed` (accept
the new key first), `pair_again`, `not_member` or `off` (chat is off on this
PC). Writing to another PC whose chat is off is not refused: the message waits
here for up to 7 days. `problem` in `state` is null, `pair_again`,
`needs_update` (the coordinator is too old), `storage` (this PC cannot store
messages, for example because its disk is full) or `offline`.

"Seen" is sent for direct messages and rooms only, and a PC can turn it off;
it then neither sends nor shows it. Unread counts are kept by the PC, not the
browser.

## Known limits

- The coordinator learns who talks to whom and when, and could delay or drop
  messages. It cannot read, change or invent them.
- The first exchange of keys trusts the coordinator until codes are compared.
- Someone who steals a PC's current keys can read what is sent to it for up to
  9 days, and can write as it until its key is replaced.
- There is no message-by-message key ratchet (as in Signal or MLS).
- Each PC has its own history. One person's two PCs do not share it.

Out of scope: voice, video, and chat with people outside the network.
