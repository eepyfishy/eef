# v0.4.0

The first stable eef 0.4 release, approved by the owner on 2026-12-10. Its
focus is reliable PC-to-PC connection: a coordinator and its eef nodes pair
privately, find each other, run reviewed requests and recover on their own
after restarts, crashes, sleep and network outages.

The coordinator (`eef-installer.exe`) and eef node (`eefn-installer.exe`) remain
separate per-user Windows installers. Model weights are not bundled or
downloaded by setup; node owners choose their models and permissions.

## What changed since v0.4.0a9

- Private node enrollment with owner-pinned TLS 1.3 node credentials,
  authenticated discovery and the reviewed request flow (submit, inspect,
  approve with digest, execute, grant receipt) through the running node.
- An eef node reconnects quickly after its coordinator returns: the reconnect
  wait resets after a session that stayed up, and never grows past 8 seconds
  plus up to one second of jitter (it was 30 seconds).
- Bounded journal access on the coordinator's async paths, scheduled-trigger
  checkpoints, coordinator refusal reasons in node reports, deterministic
  profile presets (`eefn profile`), the read-only `eefn models fit` report and
  an opt-in, off-by-default chat provider for preset suggestions.
- See [STATUS](STATUS.md) for every increment and its verification.

## Tested on two physical PCs

Run on two Windows laptops on a home network, both on the matching test builds
(results in the project's two-PC session record): download with matching
hashes and no SmartScreen or Defender detection on either PC, private pairing,
registration, discovery, reviewed requests with results, identity rename,
in-place upgrade with settings preserved, updater checks, coordinator and node
restarts, killing the node, 30 minutes idle, and three sleep/wake rounds with
wake-over-network. On the final build, after three 90-second coordinator
outages the remote node was back about 10 seconds after the coordinator
restarted (about 37 seconds before the reconnect cap).

## Not part of this release

By owner decision these moved to v0.5: automatic role-based model picking,
continuous pipelines with acknowledged strong Stop, and live model-state
refresh. Natural-language interpretation quality with a real model was
postponed. Not run: the Radmin VPN network-drop round (skipped by the owner),
further Wi-Fi drop rounds, sleep of the second PC, real camera and microphone,
disk-full and power loss. MSI packages stay experimental.

- Automatic-update feeds stay paused; install v0.4.0 manually. Feed-based
  updates never install prereleases.
- Automatic package repair stays off unless the owner turns it on. Prerelease
  builds refused it; this stable build lets the owner opt in, but that path has
  not been accepted with real packages, so leave it off.
- Nodes running a build older than this one need a manual restart to activate
  an update ([updates](UPDATES.md)).
- The installers are unsigned. A passing local Defender scan is not a Microsoft
  false-positive verdict; do not bypass antivirus detections.
