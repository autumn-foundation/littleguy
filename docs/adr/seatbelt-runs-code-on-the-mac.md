# ADR: Seatbelt runs code on the Mac

An owner can select `backend = "seatbelt"` to run code in a persistent macOS
work folder. The daemon opens its own stores and connects to its model. It
launches each code call under Seatbelt with a deny-by-default profile.

The owner names an absolute `work_dir` and may name read-only directories.
The child can read those directories and the system runtime. It can write
regular files only in the work folder and its per-call scratch folder. The
profile permits stat calls for path resolution. The child can also read the
name, the kernel version and the processor type of the Mac, because Node does
not start without them. With `network = true`, it
allows IP connections and access to the system DNS resolver. The owner
socket and other Unix sockets stay outside the profile. Secrets must live
outside the work folder and the read-only directories. Code with network
access can send data from those directories. Tool results reach the model
even when network access is off.

The daemon resolves directories before launch and passes them as profile
parameters. It fails the call if Seatbelt cannot launch the command. Each
output opens relative to the work folder with symlinks refused in each
component. The daemon collects only regular files with one hard link.

```mermaid
flowchart LR
    Model <-->|tool calls and results| Daemon
    Daemon --> Store[(Runtime and memory)]
    Daemon -->|launch command| Seatbelt
    Seatbelt -->|read and write| Work[Work and scratch]
    Seatbelt -->|read| Source[Configured source directories]
```

The same profile applies to background jobs. The approval gate still
decides whether a call may start. The default `always` asks the owner.
`dangerous` skips that approval even after outside content. It still
applies the Seatbelt profile to each command.
