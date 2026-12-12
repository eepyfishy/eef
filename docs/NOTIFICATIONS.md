# Notifications (v0.5 design)

Status: design only, on a validation branch. Nothing here is implemented in eef
or eefn yet. A desktop prototype exists outside the repository (see the end).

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
capability, and the owner can turn it off per eef node. A busy PC (full-screen
app or game) holds non-urgent notices until the user there is no longer busy,
using the same busy signal job graphs use.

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

`anchor` (bottom-centre, centre, top-centre; later chosen by a granted client),
`box_opacity` (0 to 1, default 0.28), `hold_wpm` (default 250), `max_width`
(default 45% of the screen), `media_max` (default 40% by 35% of the screen),
`quiet_hours` (per weekday windows; empty and off by default, set by the
owner or a granted client), `remind_every` and `max_reminders` defaults,
`sound_enabled` and `sound_path` (a .wav file on that PC, referenced in
place, never copied or changed; default: a short built-in sound), per-eef-node
permission to show notices, and an off switch. Quiet hours also silence the
sound.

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
