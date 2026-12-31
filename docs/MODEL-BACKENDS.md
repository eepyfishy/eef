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

Every heartbeat carries a `backends` report. It is rechecked every 3 minutes,
or at once on request (`eef node recheck-backends --node <id>`, the
`recheck_backends` management action, or "check backends again" on the
dashboard's Nodes page), and only reads: nothing is installed, started or
downloaded. A graphics-card module installed later is seen within seconds.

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

Each model also says whether it was made to use tools (`tools`), read from the
chat template in its file. Without a template that is unknown, and it is not
said. It is a hint, not a test: a small model may be made for tools and still
choose the wrong one.

## A models folder

`models.llamacpp.folder` names a folder of GGUF files (relative to the
config, or absolute). At each start the eef node reads the header of every
`.gguf` file directly in it (at most 64; `mmproj` projector files are left
out) and adds a model for each one no slot already names: the id comes from
the file name, the context from the header (512 to 16384), the next free port
after the listed slots, and `models.llamacpp.folder_gpu_layers` layers on the
graphics card (0 by default). `eefn models scan-folder <folder>` shows what
it would find, reading headers only.

## How much runs on the graphics card

`gpu_layers` of a slot is a number of layers, or -1: llama-server then looks how
much room the card has and puts as much there as fits. A model chosen on the
dashboard or with `eefn models` gets -1 and a context of 16384. Without a
graphics-card build it runs on the processor all the same.

## Load and unload

The dashboard's load and unload buttons work for both backends: for a
llama.cpp model they load or unload that model's own llama-server (an unload
waits for running requests and never forces), for Ollama they prepare or
release it. They follow that PC's remote settings mode; under Prompt the
button says the person there is asked first.

## Graphics-card builds

The bundled llama-server is the CPU build. Graphics-card builds are optional
modules, never downloaded on their own:

- `eef.llamacpp-cuda` (NVIDIA, driver supporting CUDA 12.4 or newer), which
  needs `eef.cuda-runtime` (the CUDA libraries, about 390 MB);
- `eef.llamacpp-vulkan` (most AMD, Intel and older NVIDIA cards).

`eefn modules suggest-llama` reads this PC's graphics card and names the
build that suits it; `eefn modules get <id>` downloads and installs one from
the module index that came with the eef node or an added one, on that PC only.
On the dashboard it is one button: Models, **Use the graphics card**. For the models it loads next, the eef node uses
the first installed and enabled build: CUDA, then Vulkan, then the bundled
CPU build. A llama-server named in the config always wins. Disabling the
module goes back to the CPU build.

The archives come from pinned upstream llama.cpp release files (SHA-256
checked and scanned), repacked with a `module.json` by the dispatch-only
`llama.cpp modules` workflow (tools/build-llamacpp-modules.ps1), which also
writes their index entries. Publishing them in an index is the owner's
decision.

## Not yet

- Nothing left here. Parts already go only where a backend is available:
  an eef node advertises `llm.infer` and `vlm.analyze` only for models a
  backend serves, and a part runs only on an eef node that advertises its
  capability.
