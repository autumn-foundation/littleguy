# ADR: Old builds leave the disk

## Status

Accepted. Feature `disk`, on by default. zerg shows the report and the
sweep buttons on the agent page, and checks the disk in its deep health
sweep (zerg ADR `the-disk-of-an-agent`).

## Context

A coding assistant builds Rust in its project checkouts (ADR
`coding-in-a-project`). Each `target` folder grows with each build, each
profile and each toolchain. A project of medium size takes 5 to 20 GB.
A Sprite has a 100 GB disk. A few projects fill it, and nothing removes
an old build. A full disk fails every build first, and then the writes
of `lg serve`: the stores, the memory and the replica.

cargo has no size bound for `target`. Since 1.88, it ages out its own
download caches, but never a build. `cargo-sweep` removes old build
files, but an owner must run it by hand, and it does not know whether a
build runs.

The owner never has a shell on a Sprite. So the disk needs a report and
a button, not a command to type.

## Decision

1. **`lg serve` measures the disk.** Once an hour, and at each ask of the
   owner, a pass finds each cargo `target` folder under the project
   checkouts and `[disk] roots`, at most four levels deep. A folder is a
   build when it holds `.rustc_info.json`, or `CACHEDIR.TAG` beside a
   profile with a `.cargo-lock`. A tag alone is no build: cargo tags its
   registry too. The search never enters the cargo home. The pass
   sums its bytes on the disk, with each hard-linked file once, and its
   last use: the later of the change
   time and the read time of each file. A build that cargo only reads
   stays fresh. The pass also measures `registry/src` and `git/checkouts`
   of the cargo home.
2. **A sweep removes what nobody uses.** A build that nobody used for
   `stale_days` (7) goes. When less than `low_free_percent` (15) of the
   disk is free, the oldest builds go as well, until `goal_free_percent`
   (25) is free. Only a folder on the file system of the measure goes
   for room, because only it frees that space. A cargo cache goes only for room, after every build,
   because cargo makes it again from its local archive with no network,
   and ages it out on its own.
3. **A sweep never removes a build in progress.** cargo locks
   `.cargo-lock` in each profile folder while it builds. The sweep takes
   each of those locks without waiting. A lock that it cannot take keeps
   the folder. The sweep holds the locks while it removes the folder, so
   no build starts in it meanwhile. A cache has no lock that covers a
   compile, so it stays while any cargo or rustc process runs. A machine
   with no `/proc` cannot tell, so its caches always stay. A folder
   used in the last ten minutes stays too: a job between two cargo calls
   holds no lock.
4. **Verus proves the decision.** `littleguy_core::build_sweep::pick`
   decides each folder. `formal/verus/src/build_sweep.rs` proves that a
   busy folder always stays, that a stale folder always goes, and that a
   fresh folder goes only when the disk is short or the owner asked.
   `short_of` is proved to bring the disk exactly to its goal.
5. **The pass holds the Sprite.** It runs on the blocking pool under
   `sprite_task::while_busy` (ADR `background-work-holds-the-sprite`).
   The idle wait between passes holds nothing.
6. **The owner reads and sweeps.** The request `disk` answers the free
   space, each folder with its size, last use and busy mark, the rules,
   and the last sweep. `disk_sweep` asks for a pass now and answers the
   report at once. Its `scope` is `stale`, the rules of the hourly
   sweep, or `idle`, which also removes each build that is not busy or
   fresh. `lg disk` and `lg disk --sweep [--idle]` send them.
7. **`[disk]` is optional.** With no section, the sweep runs with the
   defaults. `sweep = false` stops the hourly sweep. The report and an
   asked sweep work either way.

## Consequences

- A removed build costs a full build the next time. The stale time and
  the fresh guard keep that to builds that sat unused.
- The report keeps the last sweep in memory. A restart forgets it until
  the next pass.
- A build that starts in the instant between the lock check and the
  removal waits for the lock, and then finds its folder gone. cargo
  makes the folder again. The build may fail once, and a retry works.
- A build outside the checkouts and `[disk] roots` is not swept. A
  `run_code` call builds in a scratch folder that the engine removes.
