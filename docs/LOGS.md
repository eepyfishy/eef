# Logs

eef and eefn write what they report while they run to `logs/eef.log` and
`logs/eefn.log` in the folder each is installed in: when it started and with
which version, what did not work, and why it ended.

- A log grows to about 1 MB, then moves to `eef.log.1` or `eefn.log.1`. The one
  before that is deleted, so logs never need more than some 4 MB.
- Logs stay on that PC. Nothing sends them anywhere.
- After a fault inside eef the log says in which part, not what it worked on.
- Commands do not write there; they say what went wrong to whoever runs them.
- `RUST_LOG` sets how much is reported, such as `RUST_LOG=eefn=debug`.
- Modules with a program of their own have a
  [log of their own](MODULE-SERVICES.md).

When something goes wrong, look at the last lines of both files on the PC where
it happened, and on the coordinator's PC.
