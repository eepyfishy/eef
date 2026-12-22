# Module pages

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
- `api_routes`: at most 32 coordinator routes, `GET` or `POST`, starting
  with `/api/`. A `{name}` segment stands for any one plain segment.
- Only dashboard modules list these.
- Some routes are never listed and never reached: standing grants,
  principals, credentials, choosing dashboards and page tokens
  (`/api/commands/ui`), restart, updates, invitations and setup.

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
3. The coordinator lets a call that carries a token through only when:
   - the token is known and has not expired;
   - the module is installed and its `api_routes` list that method and path;
   - the route is not one of the never-reached routes; and
   - the route is one of the read-only status routes (`GET /api/status`,
     `/api/events`, `/api/world`, `/api/node/status`, `/api/capabilities`,
     `/api/ui`, `/api/update/status`, `/api/assistant/status`), or the owner
     gave the module's principal a standing grant of class `module_api`:
     `eef standing-grants add --principal <principal_id> --class module_api`.

   Otherwise it answers 401 (unknown or expired token) or 403 (with why).
   A call without a token is the dashboard's own, the owner's, and passes
   as before.

The module's principal is a UUID derived from its id, so it stays the same
across reinstalls; revoking the grant stops the module's calls at once.

## Sandboxing

A module that adds pages or blocks, and is not the dashboard `/app/`
opens, has its files served with a policy that puts them in a sandbox of
their own (`sandbox allow-scripts`), with no network access of their own
(`connect-src 'none'`), no remote hosts, and `frame-ancestors 'self'`.
This holds even when a page is opened directly, outside the dashboard: such
a page has no origin of its own to call the coordinator from, so the local
guard refuses its calls.

Its own scripts, styles, images and fonts still load: plain no-cors file
loads under `/app/` from such a page are treated as same-origin by the
local guard, which still checks that the caller is on this PC. Use plain
`<script src>`; module scripts (`type="module"`) do not load from a sandbox.
