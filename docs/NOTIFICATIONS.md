# Notifications (v0.5 design)

Status: partly implemented on validation/v0.5/slice3-notify (see "What is
implemented" at the end); the rest is the design. A desktop prototype exists
outside the repository.

eef shows short notices on the owner's screen: a job finished, a part moved off
a busy PC, a pipeline stopped, or a message or file sent from another eef node.
Every notice, setting and reply is available from the API and from the
command line; the overlay is only one way to see them.

## What the owner sees

- An overlay, not a window or a banner: nothing but the o-v-o, the text and a
  barely visible rounded box. It never takes keyboard focus, clicks go
  through it, and it has no taskbar entry.
- The o-v-o draws itself in, shrinks and moves up, and the message appears
  under it. On exit the message fades, the logo moves back, grows and
  undraws.
- Notices that arrive while one shows only change the text; the logo stays.
- Long text wraps to at most 45% of the screen width. A long body, such as a
  chat message, is shown like subtitles: pages of up to three lines, split at
  sentence or clause ends where possible, each held for its reading time
  (about 250 words a minute, never under 2.5 s), with a small page marker.
- Media: an image (scaled to fit, rounded corners), an animated GIF (its own
  frame timing, looping), or a video (played muted, looping, up to 15 s on
  screen) shows above its title and caption.
- A sound, the owner's own file if they choose one, plays once when the
  overlay appears, not on each text change. A missing file is skipped
  silently; sound can be turned off.
- Placement defaults to bottom centre, above the taskbar, like game
  subtitles. Later, a client the owner grants (such as eve) can decide
  placement from what is on the screen.
- Everything is the owner's to change (see Settings); full customisation can
  come in later versions.

## API

On the coordinator, and on each eef node for its own screen:

- `POST /api/v1/notifications` with `{title, body?, media?, sender?,
  target_node?, needs_response?, remind_every_s?, max_reminders?, sound?}`.
  `sound` is `default`, `none`, or a sound file already sent through eef;
  the receiving PC's own sound setting wins when it says off. `media`
  is a file already sent through eef (by content digest), never a URL to
  fetch. `sender` is set by eef from the authenticated caller, not trusted
  from the body. Returns a notification id.
- `GET /api/v1/notifications` and `GET /api/v1/notifications/{id}`: state
  (queued, showing, shown, waiting for a response, answered, held for quiet
  hours, expired), times, reminders sent.
- `POST /api/v1/notifications/{id}/respond` with `{text?, choice?}`: the
  owner's acknowledgement or reply.
- `GET/PUT /api/v1/settings/notifications`: placement, timing, style and
  quiet hours (below). Saved atomically like other settings. A `PUT` aimed
  at another eef node follows that node's remote-settings mode (see Who
  decides).

Showing a notice on another PC is a capability like any other: the target eef
node needs a grant for `notify.show` from the sender, checked like every other
capability, and the owner can turn it off per eef node. A busy PC (a game using
the GPU, a listed app, or full-screen when the owner turned that on) holds non-urgent notices until the user there is no longer busy,
using the same busy signal job graphs use.

Notices of one module come together: the first shows at once, those of the next
20 seconds after it as one ("3 things from eve", with one sound). Notices that
need an answer, and those of eef, chat and people, are not held. A module's
notice is not shown while its page is open in front of someone.

## Command line

`eef notify` mirrors the API one to one:

```
eef notify send --title "Job finished" --body "2 parts ran on Gigabyte + IdeaPad"
eef notify send --title "Message from IdeaPad" --body @message.txt --node <eef node>
eef notify send --title "Photo" --media sunset.jpg
eef notify send --title "Can I restart the IdeaPad?" --needs-response --remind-every 4m --max-reminders 3
eef notify list
eef notify show <id>
eef notify respond <id> --text "yes"
eef notify settings show
eef notify settings set --anchor bottom-centre --box-opacity 0.28 --hold-wpm 250
eef notify settings set --quiet "mon-fri 23:00-07:30" --quiet "sat-sun 01:00-10:00"
eef notify settings set --no-quiet
eef notify settings set --sound "C:\Users\<you>\Downloads\alert.wav"
eef notify settings set --no-sound
eef notify settings set --sound-volume 150
eef notify send --title "Job finished" --sound none
```

## Asking the owner something

For a notice that needs an answer (`needs_response`):

- It stays on screen, or comes back, until the owner responds. Because the
  overlay is click-through, a response is never a click on it: it is a
  hotkey, `eef notify respond`, the API, or the dashboard.
- If there is no response, it is shown again every `remind_every` (default
  4 minutes, allowed 3 to 5) up to `max_reminders` times (default 3), then it
  is marked expired and the sender is told.
- Quiet hours: eef provides the mechanism, but it is off by default and has
  no preset hours. eef does not decide when the owner should not be
  disturbed: the owner sets quiet hours, or a client the owner grants sets
  and changes them on the owner's behalf, through the same API and command
  as everything else. When quiet hours are set, eef checks the PC's local
  time and weekday against them before every send and every reminder (per
  weekday windows). During quiet hours a notice or reminder is held, not
  dropped, and its sound is muted; it goes out when quiet hours end. Notices
  marked urgent by the owner's own rules may skip this; nothing else can.

## Who decides

Nothing here is specific to eve. Placement, quiet hours, display info,
reminders and sending notices are generic API features, checked by grant like
everything else. Any client principal the owner grants can use them: eve, the
owner's own scripts, or a third-party agent such as Claude or GPT acting under
a delegated grant. eef itself sets no preferences on the owner's behalf;
where this note says "a client the owner grants", eve is one example, not the
only one.

**Remote settings.** Showing a notice and changing notification settings are
different rights. A `notify.show` grant only lets a sender show a notice. The
settings (placement, sound, quiet hours, reminders, the off switch, and which
renderer is active) belong to the eef node they apply to:

- on the PC itself, the owner, or a client the owner grants locally, can
  change them;
- from another PC, a change is allowed only under that eef node's
  remote-settings mode for the asking peer: Disabled (the default), Prompt or
  Always, set only locally on that node (see `docs/REMOTE-SETTINGS.md`). A
  grant, a module or a renderer cannot change that mode.
- In Prompt mode the request shows on that node's own overlay and is mirrored
  to the PC the owner is using; only the owner's own PCs can accept it.

## Display info

Today an eef node reports CPU, GPU, RAM, load and model details, but nothing
about its displays (checked 2026-12-12: the heartbeat snapshot has no screen
fields; `screen.capture` takes pictures but reports no geometry). Placement
needs it, so each eef node will report its monitors:

- count, and for each monitor: resolution, work area (the part not covered by
  the taskbar), DPI scale, refresh rate, whether it is the primary one, and
  its position in the desktop.
- Refreshed when it changes (a monitor plugged in or removed, resolution or
  scale changed), not polled constantly, and carried in heartbeat telemetry.
- Readable from the API (`GET /api/v1/nodes/{node}/displays`, also included in
  the node record) and the command line (`eef nodes displays <eef node>`).
- The overlay's placement (and later the placement a granted client chooses)
  uses it, so a
  notice sent to another PC is laid out for that PC's own screens.

## Settings

`anchor` (bottom-centre, centre, top-centre, or free-space: the tray measures
how much there is to see in each 16-pixel square of the screen, on that PC and
without keeping a picture, and shows the notice where it is emptiest: at the
bottom when that is clear, not over the mouse, and a few in a row in one place),
`box_opacity` (0 to 1, default 0.28), `hold_wpm` (default 250), `max_width`
(default 45% of the screen), `media_max` (default 40% by 35% of the screen),
`quiet_hours` (per weekday windows; empty and off by default, set by the
owner or a granted client), `remind_every` and `max_reminders` defaults,
`sound_enabled` and `sound_path` (a .wav file on that PC, referenced in
place, never copied or changed; default: a short built-in sound),
`sound_volume_percent` (0 to 200, default 100: the file as it is; the tray
plays a scaled copy of a 16-bit PCM WAV in memory, other files at 100),
per-eef-node permission to show notices, and an off switch. Quiet hours also
silence the sound.

### Network default sound

The owner of a network can set a default notification sound and volume for
the whole network: the coordinator keeps it and eef nodes that have not
chosen their own use it. A choice made on an eef node, or by the person at
that PC, always wins, and turning sound off locally always works.

- `eef network-sound set <file.wav> [--volume 0-200]`, `show`, `clear`
  (API: GET, PUT and DELETE `/api/commands/network-sound`). A WAV file of at
  most 1 MiB; it is kept in the coordinator's `data/network-sound.json`.
- The coordinator hands it to every connected eef node when it changes and to
  each eef node when it connects, sending the file only when that PC's copy
  differs. Removing it tells the connected eef nodes; one that was offline
  then keeps its copy until a new network sound is set. The eef node keeps `network-sound.wav` and `network-sound.json`
  beside its config.
- An eef node uses it only while its own settings name no sound file
  (`sound_path`); then the network volume applies too. `sound_enabled: false`
  on that PC still plays nothing. Because it never overrides a local choice,
  it does not follow the remote settings mode.
- eef nodes older than 0.5.0-alpha.6 ignore it.

## Tests

- The API schemas and generated clients include the notification endpoints,
  and the slice 1 schema conformance run (tools/test-api-schemas.mjs) covers
  them, so every endpoint is reachable from the API and the command line.
- CI: a notice sent from one eef node to another needs the grant; a denied
  grant shows nothing; with no quiet hours set nothing is held; once quiet hours are set, a
  reminder is not sent during them and goes out
  after them; a response stops the reminders.
- The overlay never takes the foreground window: checked by watching the
  foreground window while it plays.

## Prototype

A desktop prototype (Python, tkinter, Pillow, OpenCV for video) was shown on
the Gigabyte on 2026-12-12. It draws each frame with per-pixel alpha in one
non-activating, click-through window at 60 fps, pages long text, plays images,
GIFs and video, and a second invocation while one shows adds to the same
overlay through a loopback-only socket. Its settings.json holds anchor,
box_opacity, hold_wpm, sound_enabled and sound_path; `--sound <file>` and
`--no-sound` override them for one run. As a customisation test the owner set
their own .wav file as the sound. It is a look-and-feel reference, not
the implementation; the real one belongs in the eef tray app.

## What is implemented (slice3-notify)

- **Store and delivery on each eef node.** eefn keeps the notices for its own
  screen in `notifications.json` beside its config (at most 200; the oldest
  finished ones go first) and the settings in `notification-settings.json`.
  States: queued, showing, shown, waiting (for a response), answered,
  expired; `held` marks a notice held by quiet hours.
- **Local API** (loopback only, so the owner on this PC):
  `GET/POST /api/v1/notifications`, `GET /api/v1/notifications/{id}`,
  `POST /api/v1/notifications/{id}/respond`, `GET/PUT
  /api/v1/settings/notifications`, and for the renderer
  `POST /api/v1/notifications/deliver` (the notices due now, marked showing,
  with the settings) and `POST /api/v1/notifications/{id}/shown`.
- **`eefn notify`** mirrors it: `send`, `list`, `show`, `respond`,
  `settings show|set` (`--enabled`, `--anchor`, `--box-opacity`,
  `--hold-wpm`, `--max-width-percent`, `--sound <wav>`, `--no-sound`,
  `--default-sound`, `--quiet "mon-fri 23:00-07:30"`, `--no-quiet`,
  `--remind-every`, `--max-reminders`). `--body @file` reads the body from a
  file. It goes through the running eef node, or works on its files while it
  is stopped.
- **Reminders**: a notice that needs a response returns every 180 to 300 s
  (default 240) up to `max_reminders` (default 3), then expires; a response
  stops it. A notice handed to a renderer that never reports it shown is
  offered again after 10 minutes.
- **Quiet hours**: off by default and never preset. When set, they hold
  notices and reminders (local time and weekday on Windows; UTC elsewhere for
  now) and they go out when quiet hours end.
- **Remote settings**: settings changes from another PC follow the eef node's
  remote-settings mode (Disabled refuses, Prompt asks on that PC, Always
  applies). Showing a notice is a separate right. From the coordinator,
  `eef node notification-settings --node <id> show|set ...` (route
  `POST /api/commands/node/notification-settings`) reads them, and a change
  applies only where that PC allows remote management
  (`management.allow_remote`, set only on that PC), which counts as Always
  until the per-peer modes of REMOTE-SETTINGS.md exist; otherwise it is
  refused. It can never change that switch.
- **Another PC**: eef nodes advertise `notify.show`. It runs only under an
  exact reviewed execution grant, like every workload: the `show_notice`
  request template (title, body, needs_response, remind_every_s,
  max_reminders, sound), or a standing grant for the Other class. The sender
  recorded is the coordinator; request fields cannot set it, and a notice
  from another PC cannot name a file. On the coordinator,
  `eef notify --node <id> --title ... [--body ...] [--needs-response]
  [--no-sound]` proposes and, as the local owner, approves a one-part job
  graph for it: it runs once and waits while the person at that PC is busy,
  like any part. `eef graphs show --graph notice-...` follows it.
- **Media**: `eefn notify send --media <file>` (or `media` in the local
  API) attaches a PNG, JPEG, GIF or BMP image, or an MP4, M4V, MOV, WMV or
  AVI video, of at most 32 MiB on this PC.
  It is used in place, never copied, and only the owner on this PC can
  attach one; a notice from another PC cannot name a file. The overlay draws
  it above the notice's first page, scaled down to fit 40% by 35% of the
  screen, with rounded corners; an animated GIF plays at its own frame
  delays (at most 300 frames) and stays at least one loop, up to 15 s.
  A video is decoded by Windows' own Media Foundation (nothing is
  downloaded): muted, its first 15 s at 8 frames a second, frames larger
  than 4K refused; it loops like a GIF. A file Windows cannot decode shows
  the notice without media.
- **Default renderer**: the eef tray asks the eef node on its PC every two
  seconds and draws the overlay described above (draw-in, shrink and move up,
  text swap, subtitle paging with a page marker, undraw), with per-pixel
  alpha in one layered, topmost, click-through window that has no taskbar
  entry and is shown without activation. It is laid out for the primary
  display's work area at its DPI, with the anchor, box opacity, width and
  reading speed from the settings, and plays the sound once when it appears
  (the owner's .wav, or the system notification sound; none when turned
  off or when every notice asks for none).

- **Renderers**: `renderer` in the settings names the one renderer that
  shows notices: `eef.tray-overlay` (built in, the default) or an installed,
  enabled `ui.notifications` module (`eefn notify settings set --renderer
  <id>`). A renderer is a program on this PC that asks
  `POST /api/v1/notifications/deliver` with `{"renderer":"<its id>"}` every
  few seconds, draws what it gets and reports each one with `/{id}/shown`.
  Only the active renderer gets notices; when a chosen module has not asked
  for 30 s (or since the eef node started), the tray overlay shows them
  until it is back, so a closed renderer loses nothing.

- Answers travel back: answering a notice the coordinator sent (`eef notify`,
  through the eef node app, its local API or `eefn notify respond` while the
  eef node runs) sends the choice and text to the coordinator, which logs
  them as `node.notice_answered` events (`eef events --topics
  node.notice_answered`). Answers to notices made on that PC stay there.

- Busy hold: while the PC counts as busy (the same signal job graphs use,
  including an override), notices that need no answer wait and show once it
  is free; notices asking for an answer still show.

Not yet: placement chosen by a granted client.
