# Which camera and microphone

A PC often has several cameras and microphones, some of them only programs that
pass another one on. You choose which ones eef uses, by the names Windows shows:

- On the eef node's own pages: Permissions, Which camera and microphone. Test
  shows one picture, or how loud it hears you, only there.
- `eefn devices show`, `eefn devices use camera "<name>"`,
  `eefn devices use microphone "<name>"`, `eefn devices try camera`
- `GET`/`PUT /api/v1/settings/devices` with `{"use":{"kind":"camera","name":"…"}}`
  (`null` for no choice) or `{"try":{"kind":"microphone"}}`

It counts from the next request, for eve and other modules, for jobs and for
other nodes. Without a choice eef uses the first camera and the microphone
Windows uses. The [permission](FEATURE-PERMISSIONS.md) has to be on first;
listing the names opens no camera and no microphone.

A chosen device that is not connected is not replaced by another. The request
fails and says which one is missing, because another camera could show something
you did not mean to.

Only the Windows account the eef node runs as, at that PC, changes the choice.
It is kept in `media-devices.json` beside the node's settings, which cannot be
written through eef's file access. If it cannot be read, no camera or microphone
is opened.

Programs that pass a camera on first show a picture of their own. eef waits up to
five seconds for one that moves; if none comes, the result has `"still": true`
and Test says that the picture does not move.

## What it does not do

- It is a choice, not a lock: whoever may use the camera can ask for another by
  its `name` or number. Leave the permission off to keep all of them closed.
- Camera and microphone [streams](CAMERA-MOTION.md) use the source set up for
  them, not this choice.
- Choosing a camera by name works on Windows only.
