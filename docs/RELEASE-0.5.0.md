# v0.5.0 (draft)

Not released yet. v0.4.0 is the latest stable version; this is what 0.5 will
bring, as far as it is built. [What is left](V0.5-REMAINING.md).

0.4 connected two PCs. 0.5 is about living with it every day: one dashboard on
every PC, abilities as modules you choose, and rules about who may do what.
Almost everything new is off until the owner of a PC turns it on.

## New

- **One dashboard.** `http://127.0.0.1:51334` on every PC, the same look
  everywhere, also on a phone-sized window. A Home you arrange yourself, a page
  for each node, and a search over pages, nodes, jobs and models.
- **Modules.** Abilities are installed, turned off and removed one by one, without
  a restart. Most run in a sandbox; one that wants more has to ask.
- **Roles and invites, much like in Discord.** An invite can last forever, work for
  many people and give a role. A role says what a node may do on the network.
  It never opens anything on another PC.
- **PCs in different homes.** A helper that comes with every node looks for a way
  when two PCs cannot reach each other directly.
- **Models on llama.cpp.** Picked for the PC, NVIDIA cards included, loaded when
  needed and unloaded when not. Ollama can still be used, nothing relies on it.
- **Sharing a model.** A node without a model asks one that has it, sealed so that
  only those two can read it. Allowed node by node, or by a role.
- **Chat** between nodes, with files, sealed the same way.
- **Notices** where you want them on the screen, with quiet hours and sound.
- **It stays out of the way.** Work waits while you play or need the PC.
- **Automations and split jobs**, each approved before it runs.
- **Nodes say it** before they restart, update or shut down.
- **A log** of what happened on a node and on the network.
- **A backup coordinator** can take over when the first one is gone. It can keep
  the names, groups and roles of the first one. You choose which may, and their order.
- **Uninstall** like any app, and keep your data if you want.

eve, the assistant, is a module of her own with [her own page](https://github.com/eepyfishy/eve).

## Coming from v0.4.0

Run the new installers over the old ones, `eef-installer.exe` first. The node stays
the same one, with its name, settings and models. Do it on all your PCs: a 0.4.0
node works with a 0.5 coordinator and the other way round, but without the new
things.

## Good to know

- Windows only. Phones and other systems are planned for 0.6.
- The files are not signed, so Windows may warn about an unknown publisher. If an
  antivirus names a threat, [do not go around it](ANTIVIRUS.md).
- No model is included, and none is downloaded until you choose one.
- Whoever lends a model can read what is asked of it.

## Tested

Every build runs the full tests on Windows and Linux, a mix with v0.4.0 in both
directions, and on a PC that never had eef: install, join, remove, install again,
and install over a running v0.4.0. A v0.4.0 node that updates itself over the
network was tried with the published test builds.

On two real PCs in one home: joining, jobs, updating a node from the other one,
a question from a PC without a model, answered by the other one's model, the
shared memory of a module, and a backup coordinator that takes over and hands
back.

Not tried on real PCs yet: a friend's PC in another home. That ran only with
several nodes on one PC.
