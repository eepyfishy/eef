# Module APIs

A module can declare APIs in its `module.json`, so other parts of eef (and
eve) can find what it offers without guessing:

```json
"apis": [
  {
    "name": "someone.weather.forecast",
    "version": "1.2",
    "description": "Weather forecasts for an area",
    "operations": [
      {"name": "get", "description": "Forecast for the next days",
       "input": {"type": "object"}, "output": {"type": "object"}}
    ]
  }
]
```

- **Namespaced.** An API is named inside the module's namespace, the first
  part of its id: module `someone.weather` may offer `someone.forecast` or
  `someone.weather.forecast`, never `eef.*` or another publisher's names.
- **Versioned.** Versions are numeric; the first number is the major
  version. A module offers each name at most once per major version.
- **Self-described.** Each operation has a name, an optional description and
  optional JSON Schemas (up to 16 KiB each) for input and output.
- **Clashes are refused.** Two enabled modules cannot offer the same name at
  the same major version. Enabling the second is refused with a message that
  names the module already offering it; the owner disables one to use the
  other. An installed module that would clash stays disabled. Different major
  versions of one name can be offered side by side.
- **Nothing is granted.** Declaring an API does not advertise a capability,
  turn on a permission or grant a call; those still go through the eef node's
  permissions and the coordinator's grants.

`eefn modules apis` lists the registry on an eef node: each API name with the
versions offered and the module offering each. The coordinator can read it
through the eef node's session (`node.configure` action `modules`).

An eef node also tells its coordinator by itself, when it connects and when
something changes: each enabled module's id, version, description,
capabilities, the permissions it needs, its APIs with their operations, and
whether its helper program runs. Never a module's data, files or settings.
`eef catalogue` shows it as `node_modules`. The coordinator takes a report
only as a whole, up to 48 KiB, and only with names from each module's own
namespace. Being listed gives a PC or a module no rights. Schemas are not
sent; read them with `modules apis`. Calling a module's API is not possible yet.

Today only modules this eef version knows can be installed (MODULES.md), so
the registry lists what their installed manifests declare; the bundled
modules declare none yet.
