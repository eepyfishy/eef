# What a module may change

A module can turn some permissions of the eef node it runs on on or off, and
choose the camera and the microphone, when the person there asked for it or
something they asked for needs it. It is off until the person says yes:

    eefn modules permit <module> settings

or under Modules on the node's own page.

The module asks over its [line](MODULE-LINK.md):

    {"id": 4, "call": "settings.change", "params":
      {"what": {"permission": {"feature": "camera", "on": true}}, "why": "needed"}}
    {"id": 5, "call": "settings.change", "params":
      {"what": {"device": {"kind": "camera", "name": "Some Webcam"}}, "why": "asked"}}

`why` is `asked` or `needed`. The answer, like that of `settings.show`, has the
permissions it may change (`permissions`), its own choices for commands
(`commands`). `settings.show` with `{"devices": true}` also lists the cameras and
microphones found (`devices`); that takes a moment and opens none of them.

## What eefn checks itself

- A change counts only within five minutes after the person did something on the
  module's page here, and one thing they did allows three changes. So a timer, a
  file, a picture or another node cannot start one. eefn cannot check what the
  person meant; that part is the module's to get right.
- Only this node. Nothing here reaches another one.
- Each change is in the list of changed settings on the node's page, with the
  module and the reason.

| Permission | A module may |
| --- | --- |
| Read files, control apps, network requests, speech, wake, microphone, audio, voice, camera, screen, keyboard and mouse | turn it on and off |
| Modify files, run programs | only turn it off: with these it could give itself all the rest |
| Management from eef, bypass, updates, transfers, sharing, its own [commands](MODULE-COMMANDS.md) and what it may use | nothing |

A permission that is on does not let the module use it: its commands still
decide that.
