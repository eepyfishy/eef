# Model backends

eef runs models with llama.cpp by default. Ollama is optional: eef never
needs it, and works the same without it.

## Which backend an eef node uses

`models.provider` in the eef node's settings:

- `auto` (default): llama.cpp whenever a GGUF slot is configured. Without a
  GGUF, Ollama when its local API answers; otherwise llama.cpp, waiting for a
  GGUF. With a GGUF configured, Ollama is not even asked.
- `llamacpp`: always llama.cpp (`models.llamacpp.binary`, by default the
  bundled `tools/llama-server.exe`, with `models.llamacpp.slots`).
- `ollama`: only the configured Ollama service.

The choice is made when the eef node starts.

## What each PC reports

Every heartbeat carries a `backends` report. It is rechecked every 3 minutes
and only reads: nothing is installed, started or downloaded.

```json
{"schema_version": 1, "active": "llamacpp",
 "llamacpp": {"installed": true, "version": "b4567", "models": 2},
 "ollama": {"installed": true, "running": true, "models": 3}}
```

- `llamacpp.installed`: llama-server is where the eef node looks for it;
  `version` is from `llama-server --version`; `models` counts the configured
  GGUF slots.
- `ollama.installed`: the Ollama program is on PATH or in its usual install
  folder, or its API answers. `running`: its model list (`/api/tags`, the
  same request eefn makes at startup) answered within 2 seconds, with the
  number of installed `models`. With `models.provider` set to `llamacpp`
  Ollama's API is never asked; only its program is looked for. Its version
  is not reported yet.
- `active`: the backend in use, or none when there is nothing to run.

The coordinator drops a malformed report and shows the rest in
`/api/status` telemetry. The dashboard lists it on each PC's row on the
nodes page and in "backends on each PC" on the models page.

## CI

Windows CI downloads the pinned llama.cpp CPU build and a 1 MiB GGUF
(stories260K), both checked by SHA-256, onto the runner only. A test reads
the GGUF header, checks the backend report, starts llama-server with it and
asks for a short completion.

## Not yet

- Releasing `eef.llamacpp` archives (pinned in module-pins.json) in builds
  that match the PC: CUDA where the driver allows, else Vulkan, else CPU.
  The module itself is known today: an eef node without a bundled
  llama-server uses the one in an enabled `eef.llamacpp` module. Ollama
  needs no module; it is used only where it is already installed.
- Reading name, size, quantization, context length and VRAM from GGUF
  headers in a models folder, instead of listing slots by hand.
- One backend interface for load/unload: today the load and unload buttons
  prepare and release Ollama models, and llama.cpp slots load on first use.
- Rechecking on request and placing parts only where a backend is available.
