# Control-plane plugins

A plugin is one WebAssembly file that takes part in what a virtax cluster decides. Every node runs it at the same place in the same log, so every node comes to the same answer. A plugin can say where a machine goes, refuse a change and keep books, and there is no service beside the cluster that can be down, late or of another opinion.

## What a plugin does

| Part | When it is asked | What it may do |
| --- | --- | --- |
| `place` | A machine needs a worker | Choose one of those that have room for it |
| `admit` | Somebody asked for a change of a machine, a disk or a point | Refuse it, and say why |
| `event` | A change altered a machine, a disk, a point or a worker | Write rows of its own |
| calls | Somebody runs `vx plugin call` | Answer. A call that is a command may write rows, too |
| `init` | It is installed, upgraded, configured or turned on | Refuse settings it cannot go by |

It reads the cluster as it is at that place in the log, its own settings and its own rows. It has no network, no files, no clock and no random numbers. What it is told of the time is the log's (below).

## The examples

| Plugin | What it does |
| --- | --- |
| [`near`](examples/near/src/lib.rs) | Puts a machine on the worker that has the memory it shares with others of the same point |
| [`quota`](examples/quota/src/lib.rs) | Limits the machines, the processors and the memory a team may have |
| [`meter`](examples/meter/src/lib.rs) | Adds up the memory and the processor time each team uses |
| [`chaos`](examples/chaos/src/lib.rs) | Misbehaves in every way a plugin can. It is for the tests |

Build them, and check one with no cluster:

```bash
(cd plugins/examples && cargo build --release --target wasm32v1-none)
cargo run -p virtax-cli -- plugin check --file plugins/examples/target/wasm32v1-none/release/quota.wasm
```

## Using them

Every node of the cluster has to run this build, and `vx` has to be this build's. A machine says whose it is with a label, such as `--label team=blue`.

```bash
vx plugin install --file near.wasm
vx plugin install --file quota.wasm --set team.blue.machines=10 --set team.blue.memory=64GiB
vx plugin install --file meter.wasm
vx plugin set quota team.blue.machines=20
vx plugin list
vx plugin get quota
```

`quota` refuses what would be too much, and says so to whoever asked:

```
error: the plugin quota refused it: team blue would have 3 machines, and may have 2
```

It refuses a machine without the label, too: that would be nobody's.

### Asking a plugin

```
$ vx plugin call quota usage
TEAM   MACHINES  MOST MACHINES  CPUS  MOST CPUS  MEMORY  MOST MEMORY
blue   2         2              4                4 GiB   64 GiB
green  1                        2                2 GiB

$ vx plugin call meter usage from=2026-12-30
TEAM   GIB HOURS  CPU HOURS
blue   0.009      0.009
green  0.003      0.003
```

- `meter` counts a machine from when it is to run until it is to stop, a paused one included. A machine without the label is on nobody's sum.
- `from` and `to` are days, in UTC, and both count. `team=blue` asks for one team. `exact=yes` gives whole numbers, of mebibytes and of processors, each times milliseconds. They are the same on every node.
- An answer holds 64 KiB, some hundreds of teams. With more, ask for one team at a time.
- `vx plugin call meter forget before=2026-12-01` deletes the days before that one, 2,500 rows at a time. Its answer says whether there is more.

`vx plugin get` lists what a plugin can be called for. A query is answered by the node that is asked, from what it has agreed. A command is a change in the log, like any other.

## Time

A plugin's time is written in the log: the leader's clock when it put the change in. It is the same for every node, however late it applies the change, and it never goes back: where the next leader's clock is behind, it stands still until that clock gets there.

## When a plugin fails

A plugin that traps, uses up its fuel or answers nonsense fails in the same way on every node, so the nodes still agree:

| It failed at | What happens |
| --- | --- |
| `place` | virtax chooses the worker, as without the plugin |
| `admit` | The change is refused, and the error names the plugin |
| `event` | The change stands, and the plugin has missed it |
| a call or `init` | The call, or the install or change of settings, is refused |

- After 16 failures in a row the plugin is no longer asked at `place` or told at `event`, until `vx plugin enable`. `admit` is never set aside: a limit has to hold even when its plugin is broken.
- `vx plugin get` says how often in a row it failed and why, how many changes it missed and since when.
- `vx plugin disable` turns a plugin off, and it keeps its settings and rows.

A failure of the node itself, such as no memory for the plugin to run in, is something else. That node must not guess what the others came to: it keeps its state as it was, stops applying, says why, and goes on once it is started again.

Should every node stop at the same change, each says its log position. Start all of them with `--plugins-off-from POSITION`, which `virtax-control`, `virtax-worker` and `virtax-ingress` take: from there on all plugins are off, on every node alike, and can be turned on again one by one.

## Limits

A million units of fuel are about a millisecond.

| | At most |
| --- | --- |
| Plugins in a cluster | 16 |
| A module, and its memory while it runs | 1 MiB, 4 MiB |
| Settings of a plugin | 2,000, or 256 KiB |
| Rows of a plugin | 20,000, or 8 MiB |
| Fuel for one `place` | 2 million |
| Fuel for one `admit`, one `event` | 5 million each |
| Fuel for all plugins at one change, and for `init` | 50 million |
| Fuel for a command, a query | 20 million, 200 million |

All of them are in [`limits.rs`](host/src/limits.rs), with the reasons.

## Writing one

The crate [`lockstep-plugin`](sdk/src/lib.rs) has all that a plugin needs beside its own code, and a cluster made up in memory to test it on. `quota` is 350 lines with its tests.

## What is here

| Folder | What it is |
| --- | --- |
| [`types`](types) | The messages a plugin is handed and answers with |
| [`host`](host) | What runs a module: the checks before it is installed, the fuel, the functions it may call |
| [`sdk`](sdk) | `lockstep-plugin` |
| [`examples`](examples), [`built`](built) | The four plugins, and their modules for the tests |
| [`lab`](lab) | Three control nodes and two workers as virtual machines on one computer, and three demos on them |
| [`try`](try) | virtax's own, for guest services. It has nothing to do with these plugins |

Where virtax asks them is in [`cluster/src/apply/plugin`](../cluster/src/apply/plugin).
