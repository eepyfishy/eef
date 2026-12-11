# Role-based model picking per part (v0.5 development)

Every model part of a plan (`llm.infer` or `vlm.analyze`) gets its own model;
the whole job is not placed on one eef node at once. Why each part got its
model is recorded in the reviewed plan, so the owner sees it before approving.

## Owner settings

```yaml
model_roles:
  parts:              # default role per kind of model part
    llm.infer: general
    vlm.analyze: vision
  pins:               # an owner pin: this role always uses this exact model
    vision: {model_id: llava, backend: ollama}
```

Roles are the ones the owner gives models (`eef node models hints --role ...`).
Both sections are optional; with neither, picking works as before and only the
reason is added. An invalid `model_roles` section is refused when the
configuration is loaded or saved.

## How a part is picked

1. The part's role is the one the request names (`model_role`), or else the
   owner's default role for that kind of part.
2. If the owner pinned that role, the pin wins: only the pinned model (and its
   backend and eef node, when given) is eligible. A request that names a
   different model, backend or eef node is refused; nothing is substituted.
3. A role the request names is strict: only models with that role are eligible.
4. An owner default role is a preference: if no eligible model has it, the best
   eligible model is used and the reason says so.
5. Otherwise the best eligible model is used, as before.

Eligibility is unchanged: the model must be connected and current, on an
owner-controlled eef node whose person is not busy (see NODE-TRUST.md), within
its request limit and budget.

## What is recorded

`planning.selections` in the plan (see `eef requests inspect`), one per model
part, is part of the plan digest that approval binds:

```json
{"task_id":"t1","basis":"part_role","role":"general","role_source":"owner_default",
 "candidates":2,"note":"Best eligible model with the owner's role general for this part: qwen (llamacpp) on pc-2"}
```

`basis` is one of `owner_pin`, `requested_model`, `requested_role`,
`part_role`, `part_role_unavailable` and `best_available`. Plans compiled
before this change have no selections and keep their digests.

## Refusals

When no model is eligible the plan is not created, with a reason such as:

> No eligible model for part t1 (vlm.analyze): it needs the model llava pinned
> by the owner for role vision, and only borrowed or busy eef nodes have one;
> they run only work that names them. Nothing was planned or started.

## Compatibility

eef nodes see the same plan view as before; the selections stay in the
coordinator's plan record. A 0.4 coordinator cannot read a journal holding
plans compiled with selections, so going back to 0.4 after compiling such
plans needs those plans removed first.
