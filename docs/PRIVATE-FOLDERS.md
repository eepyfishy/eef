# Private folders

A folder you mark as private is closed to eef: it does not read, list, write or
create anything in it, for anyone. That counts for eve and every other module,
for jobs, for other PCs and for you from another PC. It also counts with
[feature-wide file access](FEATURE-PERMISSIONS.md) or the [bypass](BYPASS.md) on.

- On the eef node's own pages: Permissions, Private folders.
- `eefn private-folders show`, `add <folder>`, `remove <folder>`

A change counts from the next request, without a restart. When eef lists the
folder around it, the private one is left out. Whoever asks for a path inside
gets "the person at this PC keeps this folder private"; a job reports
`private_folder_nothing_done`.

Only the Windows account the eef node runs as, at that PC, changes the list. It
is kept in `private-folders.json` beside the node's settings, cannot be written
through eef's file access, and is not sent to other PCs; the list of settings
changes says only that one was added or removed.

The folder is known by its number on the drive, so it stays private when it is
renamed or reached through a link, a short name or another spelling. If the list
cannot be read, all file access is refused until it is repaired.

## What it cannot do

- Programs you let eef start, apps it controls and modules with full access run
  as you, and can open these folders.
- Screen capture shows them if they are open on the screen.
- Moving a folder to another drive makes a new folder. Add it again.
- A hard link to a single file, made elsewhere on the same drive, is not found.
- What was read before is not taken back.
