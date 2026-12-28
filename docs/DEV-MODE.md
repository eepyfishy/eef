# Dev mode

Dev mode is one switch per PC, off by default. With it on, that PC takes test
builds and nightly builds of eef as well as stable releases. With it off,
updates are stable-only, exactly as described in [UPDATES.md](UPDATES.md).
To install one test build only, name it: `eef update apply --version VERSION`
works without dev mode.

It is turned on only at that PC, like the [bypass](BYPASS.md):

```powershell
eefn dev-mode show | on | off     # the eef node on this PC
eef dev-mode show | on | off      # the coordinator app on this PC
```

or on the eef node's own settings page (`GET`/`PUT /api/v1/settings/dev-mode`
with `{"enabled":true}`; turning it on is refused unless the request comes from
the Windows account eefn runs as, at that PC). The choice is kept in
`dev-mode.json` beside the config, never in the config itself, so no settings
change, proposal or restored backup from another PC carries it. Each change is
listed with that PC's settings changes (`eefn remote show`).

## What changes

Each update check also reads eef's test feed,
`https://raw.githubusercontent.com/eepyfishy/eef/test-feed/update/test/<eef|eefn>.json`.
When it offers a newer build than the stable feed, that build is offered
instead, with `test_build: true` in the check. A stable release newer than every
test build is offered as usual. Everything else stays:

- The update policy (`off`, `prompt` or `auto`) still decides whether anything
  installs. The default is `prompt`.
- A remote `node.update` from the coordinator still needs that PC's
  remote-update permission. It can find dev mode on; it can't turn it on.
- Version, size, SHA-256, offer-changed and bundle checks are the same as for
  stable updates. Nothing older than the running version is installed, so
  turning dev mode off keeps the PC on what it has until a newer stable release.

## Who vouches for a test build

The test feed is always signed, with one of the test keys in
`update/test-keys.json`, built into eef and eefn. Test keys sign a different
message from release keys (`eef test 1` instead of `eef update 1`), so:

- a test key never vouches for a stable feed, and a stable signature is never
  read as a test one;
- a test feed offers only versions with a `-` (test versions), which the
  stable path always blocks, so a test build never reaches a PC through a
  stable feed;
- the stable feed, or any feed someone sets up, can't offer a test build;
- pointing `update.manifest_url` at the test feed is refused: it is read only
  through dev mode;
- while `update/test-keys.json` has no key, no test feed is taken at all
  (`test_feed_ready: false` in `eefn dev-mode show`).

The release key stays with the person who releases eef and is never used for
test builds. The test key is a separate key that can sign test builds only:

```powershell
eef release-key new --test E:\eef-test.key
```

Its public half goes into `update/test-keys.json` (in the next build), and the
whole file goes into the secret `EEF_TEST_KEY` of the repository environment
`test-feed`, with deployments allowed from `main` only, so no other branch's
workflow can read it. Only the owner can set it.

To switch it on, in this order (only the owner does these, and no one else
holds the key):

1. Create the repository environment `test-feed`, with `main` as its only
   allowed deployment branch. GitHub would otherwise create it without limits
   the first time a job names it.
2. Add the whole key file there as the secret `EEF_TEST_KEY`.
3. Only then set the repository variable `EEF_TEST_FEED` (and `EEF_NIGHTLY`
   for nightlies) to `on`.

Whoever has the test key can run any program they like on every PC in dev
mode. If one of those PCs is the coordinator, they can also use whatever the
coordinator may do on the other PCs. Keep dev mode for PCs where you want test
builds, and keep the key as carefully as the release key.

## Publishing

Both workflows do nothing until their repository variable is `on`.

- `test-feed.yml` (`EEF_TEST_FEED`): for one passed Windows application build
  with installers, started from this repository by a push or by hand (never a
  fork's pull request), it checks the build's exact version against the tag,
  publishes a GitHub prerelease that is never "latest", with the SHA-256 of each
  file, and writes the signed feed to the `test-feed` branch
  (`tools/test-feed.mjs`).
- `nightly.yml` (`EEF_NIGHTLY`): at 02:00 Bangkok time, if the development
  branch (`EEF_NIGHTLY_BRANCH`, by default `development/local-event-vision`)
  has new commits and Core verification passed on them, it makes the version
  `<newest test version>.nightly.<UTC stamp>` (or, after a stable release,
  the next patch version with `-0.nightly.<stamp>`, which comes before its
  first test build), builds it with installers and
  publishes it through `test-feed.yml`. A nightly is newer than the test build
  it follows and older than the next one.
