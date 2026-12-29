# Module indexes

A module index lists modules that can be installed on an eef node. eefn reads
index files the owner adds, and one that came with it (`module-index.json`
beside eefn.exe, from `config/module-index.json`), whose entries have the trust
`shipped`. It never downloads an index, and downloads an archive only when the person at that PC asks (`eefn modules get`).

```powershell
eefn modules add-index C:\path\to\index.json
```

```powershell
eefn modules available
```

`available` lists each offered module with its index, whether that index is
official, and the exact install command, which carries the archive's
SHA-256: `eefn modules install <archive> --sha256 <hash>`. Fetch the archive
yourself (an entry may say where it is published); the install checks the
hash before anything is written. A module that came with the installer and is
only offered is listed too, from the index `this eef node`.

```powershell
eefn modules get someone.weather [--version 1.2.0]
```

`get` takes the newest version the added indexes offer (or the one named),
downloads its `url` (https only, no more than `size_bytes`, resumed by byte
range if the connection drops) into `module-downloads/` beside the config,
checks the SHA-256 and installs it like `install`, then deletes the download.

```powershell
eefn modules update [eef.llamacpp-vulkan ...]
```

`update` does the same for installed modules when the index that came with this
eef node (or an official one) has a newer version: all of them, or those named.
A module from an index the owner added is never updated by it. What was off
stays off, and the files of the version before go. `eefn modules list` shows
`update` with such a version, and the Modules page has a button for it. The
coordinator can ask for it with `eef modules update --node <id> [module ...]`
where that node allows changes from other nodes; the node then downloads by
itself. The Python module of this eef version is in the index too, so
`eefn modules get eef.python` needs no file. eve is in it as well: an update of
eef brings a newer index, and the node's first page then offers the newer eve.

`get` runs only on that PC: the coordinator cannot ask for it. `eefn modules remove-index <file>` stops
using an index. Adding and removing indexes is local only; the coordinator
can read `available` through the eef node's session (`node.configure`
action `modules`).

## Format (schema 1)

```json
{
  "body": {
    "schema_version": 1,
    "name": "eef official",
    "published_at_ms": 1797400000000,
    "modules": [
      {
        "id": "eef.python",
        "version": "3.11.9",
        "kind": "runtime",
        "description": "Python runtime for plugins",
        "min_engine": "0.5.0",
        "requires": [],
        "permissions": [],
        "archive": "eef.python-3.11.9-module.zip",
        "sha256": "<64 lowercase hex>",
        "size_bytes": 84800000,
        "url": "https://..."
      }
    ]
  },
  "signature": { "key_id": "eef-2027", "value": "<base64 Ed25519>" }
}
```

- Module ids are namespaced and lowercase, like module manifests. Versions
  are numeric (`1.2.0`). An id and version appear at most once.
- `archive` is a plain `.zip` file name; `url`, when given, is https.
- At most 2000 entries and 4 MiB per index, 32 indexes per eef node.

## Official and local indexes

The signature is Ed25519 over the body's canonical JSON (compact, object keys
sorted). An index is **official** when its `key_id` names a key in
`module-index-keys.json`, which the eef node installer ships beside eefn.exe
like `module-pins.json`, and the signature verifies. A signed index whose key
is not shipped, or whose signature fails, is refused.

No official key is published yet (release signing is not set up), so every
index today is **local**: it has no signature, is listed as such, and its
entries install only with their hash. Local indexes are how custom and
third-party sources work; their trust is the owner's choice of file.
