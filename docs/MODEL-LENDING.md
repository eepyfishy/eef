# Lending a model

One eef node can let another ask its model. So a friend can use a module such as
eve without a model of their own: small PC, small download, and your PC does
the thinking.

**Status:** built (`crates/eefn/src/model_lending.rs`, `crates/eef/src/lend_relay.rs`);
not yet tried between two real PCs.

Both people choose, each at their own PC:

```
eefn lend to <node id>       on the PC with the model
eefn lend from <node id>     on the PC that asks
eefn lend show
```

The node's dashboard has the same on its Models page, with the names of the
owner's other nodes to choose from; chat does not have to be on. `--off` takes either back. The choice is in `model-lending.json` beside the node's
settings. No settings change from another PC carries it, no job can write it, and
a file that cannot be read lends to nobody. `POST /api/v1/lending` does the same for
the person at the PC.

## By role

With several nodes of your own, a [role](ROLES.md) is shorter: set **Use models of
other nodes** to Allow, and give the role to the nodes that have no model. The
coordinator then finds a node of yours that lends.

The person at each PC still says whether roles count there, with a tick on the
Models page or

```
eefn lend roles --lend true     nodes whose role allows it may ask here
eefn lend roles --ask true      modules here may ask the network's models
```

- Where the coordinator runs in the same Windows account, both count from the
  start, because the person there sets the roles.
- Everywhere else both are off. Otherwise whoever runs a network could use the
  model of a friend's PC, or read what the friend writes, without a word.
- A role reaches only models on nodes marked as the owner's, never a friend's.
- `no` in a role also stops what was chosen for single nodes.

## Pictures

What eve looks at stays on its PC, unless you turn this on at the PC that has no
model that can see:

```
eefn lend pictures           pictures of this PC may go to the model it asks
eefn lend pictures --off
```

or the tick on its Models page. It is off at first, and "Bypass everything" does
not turn it on. The picture is taken when eve is asked to look, sealed for the
other PC like every question, at most 2 MB, and kept nowhere. The coordinator
passes it on only when both nodes are marked as the owner's
([NODE-TRUST.md](NODE-TRUST.md)): never to a friend's PC and never from one. Sound
from the microphone never goes to another PC. Older versions refuse such a
question.

## Inviting a friend

`eefn lend invite`, or **Invite a friend** on the Models page, does both at once. It
works on the PC that has the model and the network's coordinator. It makes an
[invite](INVITES.md) that also names this node:

1. Send the code, or a [link](INVITES.md#settings-in-a-link) with settings you
   suggest, privately. It works once, for a day unless `--minutes` says else.
2. Your friend pastes it on their Network page, or runs
   `eefn connection join --ask-model`. eefn says first that what they write can be
   read on your PC; they can join without it.
3. The coordinator tells your eef node who used the invite, and it lets that node
   ask. This is trusted as far as the coordinator is trusted to say which key
   belongs to which node.

The friend's PC starts as borrowed, like every new one.

## What the other node gets

- Answers to questions, nothing else: no files, no jobs, no memory, no choice of
  the model. It does not have to be one of the owner's own nodes
  ([NODE-TRUST.md](NODE-TRUST.md)), and stays borrowed.
- Its questions never go before the person at the lending PC. While that PC is
  needed, such as for a game, the answer is `{"busy": true}`.
- One question at a time, at most 8 waiting.
- A node with a model of its own that can answer uses that one.

## Who can read it

- Questions and answers are sealed on one PC for the other and signed. The
  coordinator passes them on through its memory and keeps nothing. It sees who
  asks whom, when, and roughly how much.
- **The lending PC reads the question**, since its model has to. With eve that is
  the conversation and what she knows about the person asking. eefn there keeps
  none of it, but whoever controls that PC could. Tell your friends.
- The coordinator says which key belongs to which node, as for
  [shared stores](SHARED-STORE.md).
- Each node needs a credential of its own; the old shared network key is not
  enough. The lending PC and the coordinator have to be on.

While it waits for an answer, the asking node looks every 10 seconds whether the
lending one is still there. If that one restarted, or is gone for three looks in
a row, the question ends with that reason instead of waiting the full 10 minutes.
