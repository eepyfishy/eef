# First-run profile presets (unreleased)

A preset describes what you may want this PC to do. It is only a proposal: it
lists the exact existing owner commands that would make the change and runs none
of them. No model, download, permission, grant or restart follows from a preset.
No model is needed.

## Commands

These run on an eef node with no running node, model or network access:

    eefn profile list
    eefn profile propose PRESET
    eefn profile propose PRESET --json

The current presets (version 1) are:

| Preset | For | Proposed commands |
| --- | --- | --- |
| `minimal` | Joining your eef network with nothing extra enabled | none |
| `main-pc` | The PC you type requests on (coordinator and input) | none; see `eefn setup --local` |
| `share-compute` | Letting your other nodes use models you choose to share | `eefn permissions allow interpreter-sharing` |
| `sensor-node` | A PC with a camera or microphone that reports bounded events | `eefn permissions allow camera`, `eefn permissions allow microphone` |
| `remote-target` | A PC you manage from another PC | `eefn permissions allow remote-management`, `eefn permissions allow remote-updates` |

Check `eefn permissions show` before running anything. Each proposed command
uses its existing owner consent; `eefn permissions deny FEATURE` turns a feature
off again (also if it was already on before). Listening consent, camera and
microphone resources, and model choice stay separate choices. Models are always
your choice; use `eefn models`.

## Boundaries

- Presets never deny, grant or widen anything by themselves and never apply
  changes; there is no apply command in this release.
- The preset table is compiled into eefn and versioned (`presets_version`), so a
  saved or suggested preset can be checked against the meaning it had.

## Optional suggestion from an OpenAI-compatible endpoint

You can ask an OpenAI-compatible chat endpoint that you name to suggest one
preset from your own words. Nothing is configured or sent by default; the
endpoint is given on the command each time:

    eefn profile suggest --text "WHAT YOU WANT" --base-url URL --model MODEL [--api-key-env VARIABLE]

- The base URL includes `/v1`: for example `https://api.openai.com/v1`, or a
  local server such as `http://127.0.0.1:11434/v1` (Ollama) or
  `http://127.0.0.1:8080/v1` (llama.cpp). Free-tier keys work like any other key.
- The API key is read only from the named environment variable, as for
  speech-to-text. It is never written to a file, a report or the output, and a
  key inside the URL is refused.
- The request contains only the preset table and your text. For an endpoint
  that is not on this PC (loopback), the first run shows the exact request and a
  digest and sends nothing; rerun the same command with `--approve-digest DIGEST`
  to send exactly that request. Any change to the text, model or URL needs a new
  approval. A non-loopback endpoint must use https.
- Rate limits, exhausted quotas and payment-required replies (HTTP 429 or 402,
  `insufficient_quota`, `rate_limit_exceeded`) end with "Provider limit reached;
  use the manual preset choice: `eefn profile list`, then `eefn profile propose
  PRESET`". There is no retry. An unreachable provider, an unreadable reply, an
  HTTP error or a reply that names no known preset also points to the manual
  choice.
- Only literal loopback addresses (127.0.0.1, ::1) count as this PC; a name
  such as `localhost` is treated like any other host. Loopback requests never go
  through a proxy.
- The reply is untrusted. Only an exact known preset id is accepted, and it is
  shown as an ordinary proposal: nothing is applied.
- This does not configure a model, the request interpreter or anything that
  runs work. Installing local models to suit a PC belongs to the planned v0.5
  module system.
