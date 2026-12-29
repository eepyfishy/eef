# Updates

eef and eefn share the same verified, versioned updater. Official packages use
this repository's separate eef and eefn manifests by default. The URL and
policy are ordinary configuration values: forks and self-hosting users can
replace the feed or disable it from the dashboard.

From v0.4.0a3 onward, feed-based checks and installation are **stable-only** for
both roles, including `auto`, dashboard/API apply and approved `node.update`.
Prerelease versions (alpha, beta, RC or any hyphenated prerelease) report
`update_available:false` and `prerelease_blocked:true`. Installation independently
rechecks the downloaded manifest and rejects prereleases before downloading the
artifact or creating an installation directory. Installing an alpha does not
subscribe that machine to alpha updates. Stable feeds remain on stable releases.

Feed installation rechecks that the fetched version is newer than the running
app and refuses to replace a pending update. The verified archive must contain
`bundle.json` beside the target executable. Its `name` and `version` must match
the app role and the exact version in the feed. Forks and custom feeds must
include that metadata in each role's bundle. A missing or mismatched record
fails before the updater switches the installed selection.

Backend status records paused feeds and blocked prereleases alongside available
stable releases. A failed check clears the previous availability result until a
check succeeds. A manual feed install reports a paused feed or a prerelease
block explicitly.

Scheduled updates and local feed installs compare the version, artifact URL,
and SHA-256 from their check with the feed read before installation. If the
offer changes between those reads, the operation ends before transferring an
artifact. For an update chosen from an earlier observation, use the explicit
version-and-hash command to pin that selection.

Prereleases require an explicitly chosen installer or owner-pinned explicit
command, never an automatic feed subscription. The one exception is
[dev mode](DEV-MODE.md), a switch turned on only at that PC, which also reads
eef's own test feed, signed with a separate test key. A version-pinned test
manifest may be used only for an owner-supervised migration from an older node
without this guard, with automatic checks disabled throughout and its original
stable feed restored before launching the new build. It is never a default feed.

## One version by its name

Name a version and eef installs exactly that release, a test build too, whether
[dev mode](DEV-MODE.md) is on or off and whatever the feed offers:

```powershell
eef update --version 0.5.0-alpha.71
eef update --node NAME --version 0.5.0-alpha.71
```

The first is for this coordinator, the second for an eef node, by its name or
ID, which still needs its owner's permission for remote updates. Without
`--version` both install the newest version their feed offers. The version is looked up among eef's
own releases on GitHub (the tag `v` and the version), and the download has to
match the size and SHA-256 given there. It must be newer than the running one;
to go back, use `eef update back`. The feed, the policy and dev mode stay as they
were. What was updated restarts right away and runs the new version; with
`--no-restart` it does so at its next restart. For a file from elsewhere, give
`--url`, `--sha256` and `--size-bytes` to `eef node update`.

## Going back

```powershell
eef update back
eefn --rollback
```

The first returns this coordinator to the version that ran before its last
update, or to the one from the installer, and restarts it. The second does the
same for the eef node, from its next start. Settings, jobs and memories stay as
they are. Run it once more to return to the newer version. It works also when
the newer version does not start: use the `eef.exe` in the installation folder.

## Versions left behind

Each update keeps the version before it, about 100 MB. To see them and to
delete those that are not needed any more:

```powershell
eefn versions list
eefn versions clean
```

`eef versions` does the same for the coordinator. The running version, the one
before it, and one that a program or module still uses stay. Only files that
eef brought and nobody changed are deleted, by the list with SHA-256 that each
version carries. Anything else in those folders stays, such as a `config.json`
that somebody changed.
Nothing is deleted without this command.

## Asking from an app

An app or eve uses the same call as the command: `POST /api/update` with
`{"node": NAME_OR_ID, "version": VERSION, "restart": false}`, all optional. It
needs the settings permission. The answer says what was installed and, under
`restart`, whether the node is back with it.

## The feed

```json
{
  "version": "0.3.0",
  "url": "https://releases.example.org/eef-installer.exe",
  "sha256": "64-lowercase-or-uppercase-hex-characters"
}
```

The distribution may be a ZIP or an official self-extracting eef installer; its
payload must contain the executable being updated. Downloads are rejected if
the SHA-256 does not match. Files are extracted with traversal-safe ZIP paths
into `versions/<version>`, and
`current.txt` is switched only after validation. On the next launch, the stable
root executable hands off to the selected version. `previous.txt` supports
rollback.


Development builds recover ordinary selector-publication failures while holding
the existing update lock and current activation authorization. If writing
`previous.txt` or `current.txt` fails, recovery checks the observed selector file
identities and contents, withdraws only the new unselected version to its owned
staging location, and restores the exact previous selector (including absence).
A later explicit request can then use that version again; no automatic retry is
introduced, and update feeds and policy are unchanged.

If selector ownership changed, a staging name was recreated, or cleanup or
restoration is refused, the update reports that recovery needs inspection.
It preserves the reported files and a small synchronized copy of the original
previous selector when one existed. Keep those files; inspect the actual update
status and recovery error before another operation. Identical bytes in a
different owner selector do not authorize replacement. These are conflict
checks, not isolation against concurrent installation-directory edits. This
ordinary-error recovery is not a crash journal or a directory power-loss
durability guarantee; physical disk-full and power-loss acceptance remain open.

In newer development builds, updates, rollback and repair refuse to change a
folder with a pending EXE setup journal. Run the matching installer again in
that folder to finish [setup recovery](EXE-SETUP-ROLLBACK.md). Do not remove the
journal or recovery backups to bypass the refusal. This guard does not change
stable-only feed policy and is not included retroactively in older binaries.

A ZIP can place the executable at its root or inside one wrapper folder. When
the root lacks the executable, the updater requires a single matching wrapper.
The wrapper supplies the app's bundled files while mutable settings and update
selection stay at the existing installation root.

Explicit same-build Windows [package repair](PACKAGE-REPAIR.md) uses immutable
repair generations and slot-aware restart/rollback without changing feeds or
owner settings. Local `repair --status` and `repair --rollback` work without the
dashboard or a running service. Automatic dependency repair remains future work.

Policies:

- `off` — do not check.
- `prompt` — check and report availability; never install automatically. This
  is the default when a manifest URL is configured.
- `auto` — download and install a verified update, then report that a restart
  is required.

eef reports update events and exposes `/api/update/status`, `/check`, and
`/apply`. Both 0.3.2 dashboards offer Check for updates, Install update, and
Restart now; eefn exposes `/api/update/check` and `/api/update/apply` too.
Restart hands off to the selected installed version, without needing a user
to find and terminate a process. Automatic updates install but do not interrupt
running work by forcing a restart. eefn also supports
`--check-update`, `--rollback`, and the permission-controlled `node.update`
capability.

Activating a staged update needs a node app restart. The coordinator's
`eef node restart` works only with nodes that advertise the runtime-bound restart
contract; older nodes, including `0.4.0-alpha.6`, return
`runtime_restart_unsupported`. After staging an update on such a node, its owner
closes and reopens the node app once (or signs in again with startup enabled), and
then confirms the running version with `eef node update-status`.

The updater verifies HTTPS, the artifact's SHA-256 and the feed's signature
(below), not an Authenticode publisher. Packaging tools support optional owner-supplied signing
credentials; this development checkpoint creates no newly signed artifacts and
does not close signing/Defender acceptance.

### Signed feeds

A feed file can carry a signature over its `version`, `url`, `sha256` and
`size_bytes`:

```json
{ "signature": { "key_id": "eef-1a2b3c4d", "value": "<base64 Ed25519>" } }
```

The public keys are in `update/release-keys.json` and are built into eef and
eefn. Once that file has a key, updates from eef's own feed install only when
one of its keys signed them. A custom feed may go unsigned, but a signature
that is there has to be right. An update chosen by hand is still pinned by the
version and hash in the command. While the file has no key, feeds count as
before.

The private key belongs to the person who releases eef and stays off GitHub,
off build machines and out of chats:

```powershell
eef release-key new E:\eef-release.key
eef release-key sign E:\eef-release.key eef.json eefn.json
eef release-key check eefn.json
```

`new` prints the public half, which goes into `update/release-keys.json`.
Two keys can be listed, so a new one can take over before the old is removed.
A lost key means the next version has to be installed by hand once.

### Current permission for remote stable-feed installation (development)

The `node.update` stable-feed `apply` path now requires the node service's
current saved remote-update permission before reading the feed and again after
artifact verification, retaining the final configuration guard through selector
publication. A saved denial or damaged configuration therefore refuses this
path even when its applied permission snapshot still permits updates. Revocation
during transfer leaves both selectors and installed versions unchanged; there
is no automatic retry. Explicit artifact/repair paths retain their existing
checks. Local-owner feed operations retain their own existing authorization.

Stable-feed version, paused-feed, exact offer, artifact and prerelease checks
remain in force. This does not authorize alpha automation, an unsolicited
restart or a different feed, and is not physical-node or stable-release
acceptance. Whole-updater blocking-I/O and crash/power-loss limits remain open.

### Live restart-needed hints after a remote feed update (development)

A successful remote stable-feed `node.update` apply now records the staged
`installed_version`, `restart_required` and `pending_restart` hints in the running
node's live status, matching explicit update/repair. The running app version
stays separate from the staged version. Saved denial and update refusal leave
the prior live hints unchanged. The response still uses the existing
`UpdateApplied` shape; this records a needed restart, not a restart request.

Every apply path (remote feed, explicit update or repair, the local dashboard
apply and the automatic policy) records the staged version the same way, and
it is shown as installed, not available. Later periodic or owner feed checks
replace the feed fields but keep the staged version and restart-needed hint
until the restart. Known limit: these hints come from the running node's own
apply. An offline rollback or a selection changed by another process while the
node runs is not reflected in its live status until that node restarts; inspect
the installed selectors in that case. A remote `node.update check` still
compares the feed only with the running version.

Current saved permission, final authorization guard, stable-only feed/artifact
checks, selector recovery and owner settings stay in force. These live hints
do not replace inspecting installed selectors after an uncertain result, and
do not establish physical update/restart, crash/power-loss or stable acceptance.

### Native archive preparation and cancellation (development)

Version-changing feed and explicit updates verify archive size/hash, extract
the bounded payload and check bundle metadata on a native worker after transfer.
The existing exclusive installation lock still admits one updater per
installation across processes. Native preparation and its result own that lock;
cancelling observation cannot admit another updater while native work or staging
cleanup continues. Dropping an unobserved prepared result attempts staging
cleanup before releasing its lock. Cleanup can fail, for example when a file is
locked, and leave unselected incoming files behind. Cancellation does not confirm
successful removal; this change adds no cleanup receipt or automatic retry.
Preparation never publishes a version or changes selectors. A successful
result keeps the same installation lock until the existing final permission check
and selector activation finish. Independent installations retain their existing
update behavior; no new global quota or automatic retry is introduced.

This moves archive preparation off the async worker, not the entire workflow.
Initial filesystem checks, transfer, final selector/recovery work, cleanup and
same-version repair retain their existing limits. Final activation still holds
the current authorization/configuration guard through synchronous disk work.
No crash journal, power-loss guarantee or forced restart is added. Inspect
installed state after uncertain outcomes; hosted regressions do not establish
physical update, storage-fault or stable release acceptance.
