# Module pages

eef ships two dashboards: `eef.workbench`, which a new coordinator starts with,
and the older `eef.dashboard`, which also has the pages of one eef node.
Both show what other modules add; `eef ui use <id>` switches between them. The
workbench can also put a block on the page of each eef node: the block's frame
then has `#node=<node id>` in its address.

A dashboard module can add its own pages and smaller blocks to the
dashboard. The dashboard shows each one in a sandboxed frame, and the
module's page reaches the coordinator only through the dashboard, on the
routes its manifest lists and the owner allowed.

## The manifest

A `ui.dashboard` module's `module.json` may list:

```json
{
  "pages":  [{"id": "camera", "title": "Camera", "path": "camera.html"}],
  "blocks": [{"id": "last-photo", "title": "Last photo", "path": "block.html"}],
  "api_routes": [
    {"method": "GET", "path": "/api/status"},
    {"method": "GET", "path": "/api/jobs/{id}"}
  ]
}
```

- `id`: lowercase letters, digits and `-`, unique within pages or blocks;
  `title`: 1 to 64 printable characters; `path`: an `.html` file inside
  the module. At most 16 pages and 16 blocks.
- `api_routes`: the coordinator routes its pages call, each written exactly
  as one of the routes module pages may ever call. New routes start closed;
  all of these are reads:

  | Route | Needs a grant |
  | --- | --- |
  | `GET /api/commands/module-status` | no |
  | `GET /api/status`, `/api/world`, `/api/node/status`, `/api/capabilities` | yes |
  | `GET /api/update/status`, `/api/assistant/status` | yes |
  | `GET /api/jobs`, `/api/jobs/{id}`, `/api/tasks`, `/api/commands/graphs` | yes |
  | `GET /api/commands/node-groups`, `/node-names`, `/node-ratings` | yes |

  Nothing else can be listed: not events or chat, not anything that
  changes settings, grants, PCs, models, modules or requests.
- Only dashboard modules list these.

`eef ui list` and `GET /api/commands/ui` list every installed module's
`pages` and `blocks`: `module_id`, `module_description`, `principal_id`,
`id`, `title`, `path`, `url` (`/app/<module>/<path>`) and `api_routes`.

## Calling the API

1. The dashboard asks for a token for the module:
   `POST /api/commands/ui/module-token {"module_id": "someone.camera"}`
   (or `eef ui token someone.camera`). The answer has `token`,
   `expires_ms` (10 minutes on), `principal_id` and `header`
   (`x-eef-module-token`).
2. The page asks the dashboard to make a call (the dashboard's message
   bridge). The dashboard makes it with the token in that header.
   The page sends `parent.postMessage({id, path}, '*')` with a path under
   `/api/`, and gets a message back whose data is `{id, status, body}`. Every
   call is a `GET`. The token itself never reaches the page.
3. The coordinator lets a call that carries a token through only when:
   - the token is known and has not expired;
   - the module is installed and its `api_routes` list that method and path;
   - the route is `GET /api/commands/module-status`, or the owner gave the
     module's principal a standing grant of class `module_api`:
     `eef standing-grants add --principal <principal_id> --class module_api`.

   Otherwise it answers 401 (unknown or expired token) or 403 (with why).
   A call without a token is the dashboard's own, the owner's, and passes
   as before.

`/api/commands/module-status` says only that the coordinator runs, its
version, how many eef nodes it knows and how many are connected, and the
time: no names, addresses, notices or chat.

The module's principal is a UUID derived from its id and its route list. It
stays the same across reinstalls of the same list; a module that lists
other routes is another principal and needs a new grant. Removing a module
(`eef ui remove`) revokes its grants.

## Sandboxing

Every module except the dashboard `/app/` opens has its files served with
a policy that puts them in a sandbox of their own (`sandbox allow-scripts`),
with no network access of their own (`connect-src 'none'`), no frames,
workers, media or WebRTC, no remote hosts, `frame-ancestors 'self'`, and no
camera, microphone, screen, location or other device features. This holds
even when a page is opened directly, outside the dashboard: such a page has
no origin of its own to call the coordinator from, so the local guard
refuses its calls.

Its own scripts, styles, images and fonts still load: plain no-cors file
loads under `/app/` referred by a page of this coordinator are treated as
same-origin by the local guard, which still checks that the caller is on
this PC. Use plain `<script src>`; module scripts (`type="module"`) do not
load from a sandbox. Other sites' pages cannot load these files. The chosen
dashboard's own files are for its origin only
(`Cross-Origin-Resource-Policy: same-origin`).
