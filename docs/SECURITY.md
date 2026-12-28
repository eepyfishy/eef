# Security model

The v0.3.0 eefn and both v0.3.2 installers have reported Defender detections. Keep affected files quarantined;
see [ANTIVIRUS.md](ANTIVIRUS.md). New maintenance builds require component and
artifact scans; a clean scan does not constitute a malware-free guarantee.

- The REST API binds to `127.0.0.1` by default. Add authentication and TLS at a
  trusted reverse proxy before exposing it to another network.
- The node gateway binds to `0.0.0.0:51335` so remote nodes can connect. Every
  frame is AES-256-GCM encrypted and nodes authenticate with HMAC-SHA256.
  The unreleased opt-in [independent credential path](NODE-CREDENTIALS.md) adds
  a bounded plaintext node-ID selector before encrypted frames. The selector
  is not identity proof. Provisioned/revoked identities never fall back to the
  network key; disabling all legacy access is an explicit owner migration.
  Credential changes/revocation apply only after coordinator restart. Existing
  credential transport now requires owner-pinned TLS 1.3 around existing frames,
  with no insecure fallback, early data, resumption or automatic trust changes.
  This protects TLS records, not durable logical-command/grant replay. Legacy
  framing still lacks session record protection and forward secrecy; execution
  grants, stale-leader fencing and authenticated peer paths remain unfinished.
- `EEF_NODE_PSK` must be a non-placeholder value of at least 12 characters. A
  randomly generated 32-byte value is preferable. Keep it identical on the
  coordinator and nodes, and do not commit it. New installations accept it only
  from the coordinator's own PC; other PCs join with an invite.
  Independently paired nodes instead use their own generated credential, shared
  only with approved coordinators. Never reuse one credential across node IDs.
- Authentication rejects stale timestamps, replayed nonces, mismatched node
  IDs, unsupported protocol versions, and duplicate live node IDs.
- Filesystem access requires explicit existing roots. Roots and existing path
  ancestors are canonicalized so NTFS junction/symlink escapes are rejected.

  **v0.4 development:** the node owner may explicitly grant full access for one
  feature. `permissions.full_access` is empty by default and on old-config
  deserialization. `filesystem.read` and `filesystem.write` grants are separate;
  neither bypasses the corresponding enabled switch. Without a full-access
  grant, the legacy roots and program/host/MAC allowlists remain enforced.
  Full process/app/input access can affect files independently of file switches.
  Grants confer only the current Windows account's rights, never elevation.
- Process execution is not a shell: it accepts only exact existing absolute
  executables from the node allowlist, passes arguments directly, limits
  runtime and output, and kills timed-out children.
  With an explicit full `process.exec` or `application.control` grant, the owner
  authorizes arbitrary programs, including command interpreters, without an
  allowlist. Arguments remain structured; this is not an OS sandbox.
- HTTP requests require explicit hosts and methods. Redirects are disabled;
  unless private networking is explicitly enabled, DNS answers are rejected
  if any resolve to a private/non-routable address and the accepted address is
  pinned for the request.
  A request that may reach this PC is marked, and the owner controls of eef and
  eefn refuse marked requests: a grant to send HTTP is not a grant to change
  settings, permissions or pairing.
  Full `http.request` access includes private-network destinations and arbitrary
  HTTP methods; it retains scheme validation, disabled redirects, and response
  limits. Full `network.wol` removes target allowlists, not MAC/address validation.
- Filesystem, process, application, HTTP/STT, Wake-on-LAN, microphone,
  audio/TTS, camera, screen, and keyboard/mouse abilities are default-deny.
  Wake-on-LAN additionally requires exact MAC, IPv4 broadcast, and port
  allowlists. Enable the smallest required capability only.
- Python plugins are arbitrary native user code despite running in short-lived
  subprocesses. Treat a plugin as trusted software; isolated mode is not a
  security sandbox.
- Updates verify the artifact SHA-256 from the manifest and use versioned
  directories with rollback. Manifest authenticity still depends on HTTPS and
  control of the manifest host; signing is a future hardening item.
- `permissions.remote_updates` (off at first) lets the coordinator's owner update
  this node. With `eef node update` they choose the file: the hash proves that it
  is the one they chose, not that it comes from eef. So it allows them to run any
  program here. Turn it on only for somebody you trust with the whole PC.
  Public signing remains unconfigured; see [SIGNING.md](SIGNING.md).
- Firmware source contains Wi-Fi and node secrets. Generated firmware belongs
  in the ignored `data/firmware` directory and should not be published.
- The release executables are not code-signed yet. Windows may warn before the
  first installer launch; verify the release SHA-256 when authenticity matters.
- The installer embeds `requestedExecutionLevel=asInvoker`, installs below the
  current user's local application-data directory, and creates only a per-user
  Startup entry. It neither requests nor bypasses administrator access.
