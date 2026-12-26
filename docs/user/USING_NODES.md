# Using nodes

[User guide](../USER_GUIDE.md) | [Installation](INSTALLATION.md) |
[Requests](REQUESTS.md) | [Troubleshooting](TROUBLESHOOTING.md)

Everything here is on the node's own page, `http://127.0.0.1:51336`, unless it
says otherwise. The commands do the same; run them in `%LOCALAPPDATA%\eefn`.

## Permissions

Each ability has one switch on the **Permissions** page. Only the person at that
PC sets them, and almost all are off at first.

```powershell
.\eefn.exe permissions show
.\eefn.exe permissions allow screen-capture
.\eefn.exe permissions deny camera
```

| Name | What others may then ask this PC to do |
| --- | --- |
| `filesystem-read`, `filesystem-write` | Read files, change files |
| `process-execution`, `applications` | Run programs, open and close apps |
| `camera`, `screen-capture`, `microphone` | Take a picture, see the screen, listen |
| `audio-output`, `text-to-speech`, `speech-to-text` | Play sound, speak, turn speech into text |
| `input-control` | Use mouse and keyboard; asks you each time unless you change that |
| `http-requests`, `wake-on-lan` | Fetch web pages, wake another PC |
| `peer-transfers` | Exchange data directly with another node |
| `remote-management`, `remote-updates` | Change settings here, install updates here |
| `interpreter-sharing` | Let other nodes use the model that reads requests |

A changed switch can need a restart of the node; the page says so and has the
button. Running programs can change files as well, so think of
`process-execution` as the strongest one.

Related: [folders eef never reads](../PRIVATE-FOLDERS.md),
[which camera and microphone](../DEVICES.md),
[settings changed from other PCs](../REMOTE-SETTINGS.md),
[Bypass everything](../BYPASS.md).

## Models

Models run on llama.cpp, which comes with the node, from a GGUF file. Ollama is
used when it is there and no file is chosen for llama.cpp.

On the **Models** page, get a model from the list or name a file you already
have, then select it. With commands:

```powershell
.\eefn.exe models scan-folder "D:\models"     # what is in a folder; loads nothing
.\eefn.exe models select-gguf --model my-model --file "D:\models\file.gguf"
.\eefn.exe restart --wait-seconds 60
.\eefn.exe models show
```

A selected model loads when it is first used, so the first answer takes longer.
It is unloaded again after a while. Taking a model out of the selection does not
delete its file.

A PC without a model can ask one that has one:
[lending a model](../MODEL-LENDING.md).

## While you use the PC

eef holds back while you need the PC. It counts as in use when its CPU, graphics
or memory use passes the limits on the **pc** page; 0 turns a limit off. You can
also say it yourself there, or in the dashboard of the network.

## Pause, restart, quit

At the eef icon near the clock you can pause the node, restart it or quit it.
Paused, it leaves the network and goes on working on this PC. Closing the page in
the browser stops nothing.

## Another node

In the dashboard of the network, `http://127.0.0.1:51334`, open **Nodes** and
choose one. You see what it offers and how busy it is; you can rename it, say that
you need it now and look for an update.

Changing its settings works only as far as the person at that PC allows: never,
after asking them, or always. `remote-management` and `remote-updates` can be
turned on only there.
