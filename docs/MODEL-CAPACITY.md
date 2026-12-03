# Read-only model capacity report (development)

With an updated node running, inspect its configured catalog against a fresh
CPU/RAM/model-drive snapshot:

    eefn models fit
    eefn --json models fit

The existing local node command backend handles this request; no dashboard is
needed. The CLI discovers the running node's endpoint. It does not start another
node, query a model provider, install/select/load a model, change configuration,
create a model directory, reserve resources or pick a default. The report is
not retained as an installation receipt. Older nodes may reject the new
inspection operation; the CLI sends no fallback or automatic retry.

## Reading the comparisons

The report includes available CPU parallelism, total/available RAM, and free
space on the filesystem containing the node's model directory. It uses that
directory's nearest existing ancestor without creating it. It does not add up
free space from unrelated drives or assume an installation drive.

Each catalog entry has separate comparisons, with `within_sampled_capacity`,
`insufficient` or `unknown` and an explicit basis/unit:

- `system_ram`: the existing optional positive integer `recommended_ram_gb`,
  interpreted as GiB of system RAM. This is a catalog recommendation, not a
  measured per-process runtime allocation. Currently available RAM is reported
  separately and is never inferred from model-file size.
- `cpu_parallelism`: an optional positive integer `recommended_cpu_threads` in
  the owner-configured catalog, compared with CPU parallelism available to this
  process. Missing requirements remain unknown. This is not a performance test.
- `uncached_gguf_download`: exact size from valid existing GGUF artifact metadata
  versus free space on this node's model drive. Existing cached copies and
  storage-policy limits are not checked by this comparison. Ollama's managed
  storage is always reported separately as unknown, even for a local endpoint.

There is no overall “fits” approval. Comparisons do not verify GPU capacity,
context/runtime/backend compatibility, model quality or sufficient runtime RAM.
Missing/malformed estimates stay unknown, and invalid artifact metadata never
becomes a zero-byte download. Inspect `eefn models install-plan --model MODEL`
for a chosen model before requesting installation; that rechecks its own backend,
disk and storage policy. All actual installation and runtime checks still apply.

## Bounds

CPU/RAM/filesystem sampling runs on one bounded native slot per process, without
process scans, CPU benchmarks or provider requests. A busy inspection refuses
without queueing. Cancelling observation keeps that slot owned until native work
really finishes. At most 64 unique catalog entries are reported; invalid or
ambiguous identities refuse the report. This snapshot allocates no shared
resources and does not implement the planned 0.5 resource manager.

Source and hosted command verification are required before accepting this
development increment. A synthetic catalog/command test does not establish real
model performance, physical two-PC behavior or stable 0.4 release acceptance.
