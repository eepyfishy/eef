# eef coordinator local API, v1 (v0.5 development)

`routes.json` lists every `/api` route the coordinator registers, with its
method, path, path parameters, query parameters and request and response
schemas. The schemas are JSON Schema (draft 2020-12) in `schemas/`.

- `contract: published` routes have field-level response schemas.
- `contract: shape_only` routes are listed and checked as JSON objects; their
  fields are not yet a stable contract. They move to `published` one by one.
- Refusals use `schemas/error.json` (`error`, and usually `error_code`).
- A malformed query string or request body is rejected before eef's handler
  runs, with HTTP 400 or 422 and a plain-text message, not `error.json`. Both
  generated clients return that text as the error body.
- The local API answers loopback callers only.

## For eve and other clients

`GET /api/commands/catalogue` (`eef catalogue`) answers with this list: every
route with what it does (`about`) and the permission it needs (`needs`), the
permissions in plain words, and what the connected PCs can do now
(`capabilities`, `providers`) and what their own modules offer
(`node_modules`). Reading it grants nothing.

`needs` describes the strongest thing a route can do. It is not enforced yet:
today every caller on the coordinator's PC counts as its owner. `owner` stays
with the person there: approving ahead of time, automation identities and
sign-ins are never for a role.

## Checks in CI

- `tools/test-api-schemas.mjs` reads the router in `crates/eef/src/api.rs` and
  fails if a served route is missing from `routes.json` or a listed route is
  not served. It also checks every schema and that the generated clients are
  current.
- `tools/test-api-conformance.mjs` (CI step "Local API conformance") starts a
  real coordinator, calls every route marked `probe`, validates each response
  against its schema, checks a refusal against the error schema and runs the
  Python client against it.

## Clients

Generated from `routes.json` by `node tools/generate-api-clients.mjs`; do not
edit them by hand:

- Python, standard library only: `clients/python/eef_api.py`

  ```python
  from eef_api import EefClient
  client = EefClient("http://127.0.0.1:51334")
  print(client.diagnostics()["connected_node_count"])
  ```

- Rust (async, reqwest): `eef::api_client::Client` in
  `crates/eef/src/api_client.rs`. After regenerating, run rustfmt on it.

Every operation is named after its route's handler, for example `status`,
`nodes_status`, `nodes_command(body)` and `jobs_get(id)`. Responses are
returned as JSON values; a refusal raises `EefApiError` (Python) or returns
`Error::Status` (Rust) with the HTTP status and JSON body.

## Adding or changing a route

Add it to `routes.json` (its `operation` is the handler name) with `about`
and `needs`, add or update
its schema when the response is a published contract, then regenerate the
clients.
