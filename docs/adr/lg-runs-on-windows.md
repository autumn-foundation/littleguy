# ADR: lg runs on Windows

## Status

Accepted, 2026-12-24. Mark called an `lg` that does not run on Windows a
huge problem. The choice on running code below is a first one, and Mark
can change it.

## Context

Only the editor bridge, `lg-acp`, shipped for Windows. A compile check for
Windows showed that the engine, autumn-web and AletheiaDB build there. The
code of littleguy itself did not:

- `lg chat` and the other commands reach `lg serve` over a Unix socket.
- The files of the owner get Unix modes.
- `lg serve` stops itself with `SIGTERM`, and `lg run` finds and kills its
  children through `/proc` and signals.
- The build sweep reads the disk and the files with Unix calls.

The process sandbox and Firecracker need Linux. Windows has no part that
does the same.

## Decision

**One binary, the same features.** `lg.exe` builds with the feature `full`,
as the Linux binary does. Two modules hold what differs: `local`, the
socket, and `system`, the rest. No other module of the daemon asks which
system it runs on, apart from `lg run` and the build sweep, which each have
one file per system.

**A named pipe is the socket.** Its name is a hash of the socket path, so
`--socket` works as on Unix, and two databases get two pipes. The default
access list of a pipe gives write access to its creator, to administrators
and to the system. It refuses other machines. `lg` makes the first instance
of the pipe or fails, so it never joins the pipe of another program. A
loopback port with a token was not chosen: each local program could reach
it, and the token would need a file and a check of its own.

**The profile keeps files private.** Windows has no modes. A new file takes
the access list of its folder. The config is in `%APPDATA%\littleguy` and
the data in `%LOCALAPPDATA%\littleguy`, which other users cannot open. An
owner who puts the database elsewhere chooses who reads it.

**A stop is a stop.** Ctrl-C stops `lg serve` cleanly. When `lg serve`
stops itself, it asks its own app, with no signal. `lg run` puts itself in
a job object, so Windows ends its children when it ends.

**Running code is off at first.** `run_code`, saved scripts and background
jobs need `[sandbox]`, and `lg serve` with a `[sandbox]` on Windows fails at
start and says so. The config has no `[sandbox]` by default, so a default
`lg` starts. Two ways can come later:

1. Run each command after the owner approves it, with the full rights of
   the owner and no wall around it.
2. Run it in the Linux sandbox inside WSL, on a machine that has WSL.

**CI runs it.** The job `Windows` runs the tests on a Windows runner. Tests
of modes, links, signals and the Linux sandbox stay on Unix. The release
adds `lg-x86_64-pc-windows-msvc.exe`. This build takes the longest, so it
joins the release of its commit after the Linux files. When merges come
faster than the build, `edge` can lack the file until they stop.

## Consequences

- A build folder looks larger to the build sweep than it is, because the
  standard library does not tell hard links on Windows. The sweep keeps the
  cargo caches there, because it cannot see whether cargo runs.
- An `lg serve` that an administrator starts elevated can refuse an
  `lg chat` that is not elevated.
- An `lg` for macOS is not part of this. Only `lg-acp` ships there.
