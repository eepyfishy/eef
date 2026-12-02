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
| `share-compute` | Letting your other PCs use models you choose to share | `eefn permissions allow interpreter-sharing` |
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
- An optional, owner-configured OpenAI-compatible provider that suggests a preset
  from your own words is planned separately; it would only suggest one preset
  name, which you still review.
