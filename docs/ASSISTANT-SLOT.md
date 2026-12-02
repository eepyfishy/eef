# Assistant slot (unreleased)

eef = eve's extensible framework. Recommended: eef with eve.

eve is a separate, optional assistant module. eef never downloads, installs or
runs an assistant by itself, and the slot is generic. Assistant registration
is not available in this release; once it is, binding a registered assistant,
eve or another, will be an explicit owner action. eef core stays usable without
any assistant or model.

## Commands

Run these on an eef node; they need no running node, model or network access
(with an update selected, they run in the selected package like other commands):

    eefn assistant show
    eefn assistant show --json
    eefn assistant bind --provider NAME

`show` reports the framework name, the recommended assistant, the bound
assistant (none in this release), registered providers (none) and that nothing
is installed automatically. It changes nothing.

`bind` is refused, with nothing changed: this release has no assistant
provider registry, so no provider can register yet. Provider names use 1-64 lowercase letters, digits, `-` or `_`.

## Boundaries

- Display and preference only: no download, installation, process, model,
  permission or grant follows from the slot.
- A future assistant, eve or another, uses eef's existing interfaces: typed
  services, reviewed requests (submit, plan, owner approval, grant), receipts
  and the network interpreter service. Binding it is an owner action, like
  binding an interpreter model.
- Delegated assistant authority, learning and per-person profiles need
  enforceable principals and remain v0.5+ design work. The eve integration
  itself is later work.
