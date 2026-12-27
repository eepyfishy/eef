# eef user guide

eef connects your computers into a network of **nodes**. One of them also runs
the **coordinator**, which knows all nodes and passes work on. What may be done
on a PC is decided on that PC, and almost everything is off until its owner
turns it on.

| App | What it does | Where |
| --- | --- | --- |
| `eefn`, the eef node | Makes a PC part of the network, with its own name, permissions, models and modules | On every PC |
| `eef`, the eef coordinator | Knows the nodes, their roles and jobs | On one PC, beside its node |

## Start here

| You want to | Read |
| --- | --- |
| Install eef, add another PC, update or uninstall | [Installation and connection](user/INSTALLATION.md) |
| Choose models and permissions, or manage another node | [Using nodes](user/USING_NODES.md) |
| Invite people | [Invites](INVITES.md) |
| Say what each node may do to the network | [Roles](ROLES.md) |
| Add or remove abilities | [Modules](MODULES.md) |
| Write to people at the other nodes | [Chat](CHAT.md) |
| Decide when and where notices show | [Notifications](NOTIFICATIONS.md) |
| Use the model of another PC | [Lending a model](MODEL-LENDING.md) |
| Fix something | [Troubleshooting](user/TROUBLESHOOTING.md) |
| Use the command line | [Command reference](COMMANDS.md) |

## Two pages in your browser

- `http://127.0.0.1:51334` is the dashboard of the network. It exists on the PC
  with the coordinator. **This node** there leads to that PC's own permissions,
  models, modules and settings.
- On a PC without a coordinator the same address shows that PC's own node. If it
  does not open, use `http://127.0.0.1:51336`, which every node has.

Neither can be opened from another PC. Closing them stops nothing; eef keeps
running until you choose Quit at the eef icon near the clock.

## Words on the pages

| | |
| --- | --- |
| Free | The node may be given work |
| In use | Its owner needs the PC now, so eef holds back |
| Offline | It is off, asleep or cannot reach the coordinator. It comes back by itself |
| Not loaded | The model is there and loads when it is first used |
| Waiting for approval | Someone has to allow this first |
| Unknown | eef cannot tell how it ended, for example because a PC went off. It is never repeated by itself |

## Commands

Everything the pages do can also be done with commands. Open PowerShell in the
folder of the program:

```powershell
cd $env:LOCALAPPDATA\eefn
.\eefn.exe --help
```

`eef` is in `$env:LOCALAPPDATA\eef`. Add `--json` for output a script can read.
Words in capitals, such as `NODE_ID`, stand for a value of your own.

## What does not work yet

Phones, Linux and Mac as finished apps, sharing a screen, remote desktop, one
model spread over several PCs, and control of Wi-Fi or Bluetooth devices. See the
[status](STATUS.md) for what has been tested and how.
