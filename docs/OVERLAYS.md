# Overlays

A module, or the person at the PC, can put a text, a picture or a colour over
the screen: a timer, subtitles, a "listening" sign, or a warm light on a spare
screen. The eef tray draws it, on the primary display.

```powershell
eefn overlay show --text "Tea is ready" --place top-right --seconds 60
eefn overlay show --name lamp --fill "#ffd9a0" --opacity 80 --area 50,0,50,50 --seconds 7200
eefn overlay hide lamp
eefn overlay hide-all
```

From the coordinator, where that node allows changes from other nodes:

```powershell
eef node overlay --node <id> show --fill "#ffffff" --seconds 3600
```

| Field | Means |
| --- | --- |
| `name` | Showing something under the same name replaces it |
| `text`, `text_color`, `text_size` | at most 1000 characters, `#rrggbb`, 10 to 400 |
| `fill`, `opacity` | a colour and how much it hides, 1 to 100 percent. Alone, it covers the whole screen |
| `pixels` | a picture as `width`, `height` and `rgba` (base64, 4 bytes a point), at most 1024 by 1024 |
| `picture` | a picture file; only for the person at this PC |
| `place` | `top-left`, `top`, `top-right`, `left`, `middle`, `right`, `bottom-left`, `bottom` or `bottom-right`; as large as it is |
| `area` | or left, top, width and height in percent of the screen |
| `seconds` | 10 when left out, at most a day |

Programs on this PC use `POST /api/v1/overlays` with `{"show": {…}}`,
`{"hide": {"name": "…"}}`, `{"hide_all": {}}` or `{"list": {}}`. Only the
Windows account of the eef node is answered. A module's program calls
`overlay.show` and `overlay.hide` on its [line](MODULE-LINK.md).

## What it cannot do

- A module shows nothing before the person here allowed it: its manifest lists
  `overlay` under `permissions`, then the Modules page or
  `eefn modules permit <module> overlay`. Taking that back removes
  what it shows, at once from the page and within 20 seconds from the command
  line.
- It never takes a click or a key: clicks reach what lies below. So it cannot
  ask for a password, whatever it looks like.
- The name of the module, or "coordinator", always stands beside what it shows.
- **Ctrl+Alt+End** hides everything. Modules and the coordinator then show
  nothing for ten minutes. The key works in this way only while something shows.
- What a module shows goes when its program ends.
- Nothing is put into other programs, so a game that has the screen for itself
  is not covered.
- What was shown is not kept or logged.

At most 8 at a time for each module, and 900 KB together. eef's own
[notices](NOTIFICATIONS.md) are separate: they wait, repeat and can be answered.
