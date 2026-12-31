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

**Use a cluster made for this: there is no way back.** A cluster that is there already takes up the rules for plugins by itself, an hour after the last of its nodes has this build (`raise_after`). From then on no release of virtax's own can join it or take it over. We have only ever started new clusters with this build, and moved none to it.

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

A limit stops mistakes and races, and nobody who means to get past it. virtax has no roles: whoever may start a machine may also change `quota`, or turn it off.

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

### Trying one

A plugin in shadow is asked as one that is on, and its answers do not count. What they would have made different is noted:

```
$ vx plugin install --file quota.wasm --set team.blue.machines=10 --shadow
$ vx plugin get quota
…
In shadow: since 2026-12-30 14:20:11Z
           it would have refused 3 changes, the last with: the plugin quota refused it: team blue would have 13 machines, and may have 10
$ vx plugin enable quota
```

- `vx plugin shadow` puts one in shadow that is there already. The count starts anew then, and whenever its settings or its module change.
- It keeps its own rows and can be called, so the books of `meter` can be read before anybody goes by them.
- It is told of the cluster as it is. A machine it would have refused is there, and it counts when the next one is asked for.
- It takes nothing from those that are on: what it uses of the limits below is counted apart.

### From a program

The TypeScript SDK in this repository has plugins as `client.plugin`, and the Rust crate as `client.plugins()`:

```ts
const client = await connect();
await client.plugin.install({ module: await readFile("quota.wasm"), config: { "team.blue.machines": "10" } });

const image = await client.image.oci("docker.io/library/alpine:3.22");
try {
  await client.machine.create({ from: image, labels: { team: "blue" } });
} catch (error) {
  if (!failed(error, "forbidden") || error.failure.code !== "plugin-refused") throw error;
  console.log(error.failure.why); // team blue would have 11 machines, and may have 10
}

console.table(await client.plugin.call("quota", "usage"));
```

[`examples/plugins.ts`](../sdk/typescript/examples/plugins.ts) has all of it. The packages on npm and crates.io are virtax's own, and know no plugins.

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
- In shadow it fails in the same way, and what its failure would have refused is made and noted.

A failure of the node itself, such as no memory for the plugin to run in, is something else. That node must not guess what the others came to: it keeps its state as it was, stops applying, says why, and goes on once it is started again.

Should every node stop at the same change, each says its log position. Start all of them with `--plugins-off-from POSITION`, which `virtax-control`, `virtax-worker` and `virtax-ingress` take: from there on all plugins are off, on every node alike, and can be turned on again one by one.

## Limits

A million units of fuel are about a millisecond. Before each call a plugin is started anew, which uses no fuel and takes less than half a millisecond: that is what the limits on imports, exports and the like are for.

| | At most |
| --- | --- |
| Plugins in a cluster | 16 |
| A module, and its memory while it runs | 1 MiB, 4 MiB |
| Its imports, exports, table entries and local variables | 100, 100, 10,000 and 1,000,000 |
| Settings of a plugin | 2,000, or 256 KiB |
| Rows of a plugin | 20,000, or 8 MiB |
| Fuel for one `place` | 2 million |
| Fuel for one `admit`, one `event` | 5 million each |
| Fuel for all plugins at one change, and for `init` | 50 million, and as much again for those in shadow |
| Fuel for a command, a query | 20 million, 200 million |

All of them are in [`limits.rs`](host/src/limits.rs), with the reasons. They are frozen: a node with another value would come to another state, so changing one takes a new number for the cluster's rules. [`frozen.rs`](host/tests/frozen.rs) fails when one changes.

## Why every node comes to the same

- **One engine, set up one way.** Every node has [wasmi](https://github.com/wasmi-labs/wasmi) 2.0.6. It goes from one instruction to the next by a loop, in every build: no compiler can make a build that runs out of stack where another does not.
- **Fuel, and no clock.** A plugin is stopped after so many instructions, never after so many milliseconds.
- **Little to differ in.** It is WebAssembly 1.0 without floating point numbers. A plugin's memory has one size and is new at every call, and all it is told has one form and one order.
- **Nodes that differ are found out.** A node that cannot apply the cluster's rules is refused as it joins. One whose code for this is another is named in the logs and by `vx cluster version`.

## What shows that it holds

The claim is one sentence: the same log gives the same state on every node, whatever a plugin does. Each of these can be run again.

**On 31 December 2026 this copy moved from virtax 0.1.25 to 0.1.28.** What was measured before that, here and under [What it costs](#what-it-costs), is being measured again.

| What | How | Where |
| --- | --- | --- |
| Every way to a state leads to the same one | Four logs of thousands of changes, in which plugins are installed, changed, fail and are removed: applied once, repeated on a spare copy, and by a node that starts again every few changes. The states are compared after every change | [`plugins.rs`](../cluster/tests/plugins.rs) |
| So does every build | Eight such logs on x86-64 and arm64, by an optimised build and by one with its checks: the four came to the same after each of 53,375 changes | [`agree.yml`](../.github/workflows/agree.yml), with [`one_log.rs`](../cluster/examples/one_log.rs) |
| A plugin that is only tried changes nothing | Each of the four logs with all of its plugins in shadow, beside the same log with all of them off: what differs is what the cluster keeps of the plugins themselves | [`plugins.rs`](../cluster/tests/plugins.rs) |
| A cluster takes up what is new in virtax, and its plugins stay as they are | In the middle of each of the four logs, with plugins on, a cluster of the build before this one goes from its rules to this one's. Every way to a state still leads to the same one, and the plugins keep their settings and rows | [`plugins.rs`](../cluster/tests/plugins.rs), [`admit_tests.rs`](../cluster/src/apply/plugin/admit_tests.rs) |
| Nodes that agree over the network come to the same | Three control nodes, of which a follower and then the leader is stopped and started again, and a worker that joins late and is sent the whole state | [`plugins_nodes.rs`](../cluster/tests/plugins_nodes.rs) |
| These tests would notice | What keeps nodes the same is taken away, one thing at a time, and each time they fail | [`plugins_planted.rs`](../cluster/tests/plugins_planted.rs) |
| A node that cannot run a plugin does not guess | It stops and says so, the others go on, and it catches up | the same |
| A module cannot harm a node | Wrong modules are refused, and what misbehaves is stopped in the same way every time | [`host/tests`](host/tests) |
| Not even one that nobody thought of | Programs put together at random, and such programs with bytes changed: each is refused, or comes to the same every time and leaves the node alone. 800 are tried at every run, and 200,000 were tried once | [`random.rs`](host/tests/random.rs) |
| A limit holds however many ask at once | 100 creates through three control nodes for a team that may have 10 machines, 20 times: 10 machines each time | [`control/bin/tests/plugins.rs`](../control/bin/tests/plugins.rs) |
| An install is on every node or on none | The leader is killed in the middle of 50 installs, each time at another moment | [`plugins_crash.rs`](../control/bin/tests/plugins_crash.rs) |
| A node that knows nothing of plugins stays out | It is refused as it joins, and told why | [`control/bin/tests/plugins.rs`](../control/bin/tests/plugins.rs) |
| Nor can it be installed, or put there by hand | On real machines virtax's own installer refuses to put 0.1.25 on the cluster. A control node that is given its program by hand refuses to open a state with plugins in it, the others go on, and with this build back the node catches up | [`lab/stock`](lab/stock) |

```bash
cargo test -p lockstep-host
cargo test -p virtax-cluster --test plugins --test plugins_nodes --test plugins_planted
cargo test -p virtax-control --test plugins --test plugins_crash
```

### virtax's own tests

[`check.yml`](../.github/workflows/check.yml) runs virtax's own tests of everything that is changed here, together with ours: 4,162 in all, with virtax's lints and the checks of its other clients. It leaves out the crates that no change here reaches, the arm64 half of virtax's `./check`, and the tests that run as root or boot a kernel.

Some of virtax's tests of the worker do not pass every time. Two runs ([1](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52790931906), [2](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52791424833)) tried them again and again, as 0.1.25 has them and as they are here:

- One cannot pass alone in 0.1.25: it failed 90 times of 90. virtax has repaired it since, and with that repair, which this copy has, it failed in none of 30.
- Now and then the tests never end. After two hours 2 of 8 jobs with 0.1.25 were still at it, and 3 of 8 with this copy.
- One more had failed once in this copy. It failed in none of these 33 rounds of all the tests.

So `check.yml` tries what failed or never ended once more, alone. If it passes then, the run counts as passed, and its page names the test.

### On real machines

[`lab.yml`](../.github/workflows/lab.yml) starts five virtual machines on one of GitHub's computers, has virtax's own installer make a cluster of three control nodes and two workers of them, and starts real machines on it from a real image. Eleven such runs ([1](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52751288945), [2](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52757062854), [3](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52759630006), [4](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52762502166), [5](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52770152446), [6](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52770847338), [7](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52774583067), [8](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52776566194), [9](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52781179157), [10](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52785492727), [11](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52791424850)) made 39 clusters:

| Demo | What it does | What came of it |
| --- | --- | --- |
| [`near`](lab/near) | Starts ten machines from one point, first without the plugin | On 39 of 39 clusters one worker loaded the point's memory in place of two, and the workers held 255 to 262 MiB in place of 472 to 480 |
| [`quota`](lab/quota) | Asks for 100 machines at once, for a team that may have 10 | On 39 of 39 there were 10 machines, the same on every control node, and 90 creates were refused |
| [`meter`](lab/meter) | Has three teams start and stop machines for a minute, and kills the leader twice | On 39 of 39 every control node had the same sums, and so had a count of its log by another program |
| [`shadow`](lab/shadow) | Tries `quota` in shadow with a limit of three machines, makes five, then turns it on | On 26 of 26 all five were made, every control node noted the two it would have refused, and the sixth was refused |
| [`typescript`](lab/typescript) | Has a program install, ask, set, try and remove a plugin through the TypeScript SDK | On 23 of 23 all of it went as it should. On the six before that its machines were larger, and the workers were full before its last step |
| [`stock`](lab/stock) | Puts virtax's own 0.1.25 on the cluster, by its installer and then by hand | On 36 of 36 it was refused both ways, and the node caught up once it had this build again. The first run gave the installer a file it could not read |

`near` saves memory, and no time. Of 360 starts with it and 360 without, half took up to 0.17 s, with it and without. Eighteen of the first and thirteen of the second took 3 s more, but only for `vx`. In the ten we looked into, the cluster had the machine running less than a fifth of a second after it was made. `vx machine create --wait` hears of that and reads the machine from a node that may be a moment behind. When it is, `vx` [reads it again](../cli/src/arrive.rs) after 3 s.

This needs an Intel processor. On AMD's, virtax's machines hang while they boot in a virtual machine inside another, so a run asks for sixteen computers and uses those that fit.

It runs on a computer of your own as well. [`lab/release`](lab/release) puts a release together, [`lab/up`](lab/up) starts the five machines and says what it needs for that, and `LAB=… plugins/lab/near` is one of the demos. [`lab/down`](lab/down) takes all of it away again.

## What it costs

Making a machine asks the most of plugins: `place`, `admit` and `event` all have a part in it. GitHub gave the two runs measured here different processors, an [AMD EPYC 9V74](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52755557636) and an [Intel Xeon 6975P-C](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52759630129), and plugins cost more on the second. All 1,000 machines are one team's, so `quota` and `meter` have the most to count.

What one node does for each of these machines, which start from one point. Every node does it:

| | AMD: half take | The slowest 1 % from | Intel: half take | The slowest 1 % from |
| --- | --- | --- | --- | --- |
| No plugin | 274 µs | 587 µs | 251 µs | 595 µs |
| `near` | 307 µs | 597 µs | 380 µs | 727 µs |
| `quota` | 343 µs | 639 µs | 390 µs | 770 µs |
| `meter` | 349 µs | 654 µs | 405 µs | 782 µs |
| All three | 431 µs | 723 µs | 543 µs | 938 µs |

Six more runs on AMD processors took [184](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52768053253), [274](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52774583163), [281](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52770152470), [382](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52762502142), [390](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52779476966) and [393 µs](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52776566109) without a plugin. In all seven on AMD `near` adds 11 to 14 %, `quota` 21 to 26 %, `meter` 24 to 31 %, and all three together 48 to 61 %. A second run on the Intel processor took [248 µs](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52791424834) without a plugin. In the two, `near` adds 51 and 54 %, `quota` 55 and 57 %, `meter` 61 and 62 %, and all three together 116 and 118 %.

What 16 clients see that make machines at once, through three control nodes on that one computer. These share no memory, so `near` looks at every worker and leaves the choice to virtax. Machines a second are the middle of 15 rounds, with the slowest and the fastest of them:

| | AMD: machines a second | Half take, the slowest 1 % from | Intel: machines a second | Half take, the slowest 1 % from |
| --- | --- | --- | --- | --- |
| No plugin | 1,417 (429 to 1,464) | 10.7 ms, 41.3 ms | 1,375 (1,340 to 1,496) | 10.8 ms, 18.9 ms |
| `near` | 1,217 (704 to 1,256) | 12.3 ms, 96.4 ms | 1,078 (1,017 to 1,147) | 13.7 ms, 25.1 ms |
| `quota` | 1,195 (420 to 1,286) | 12.6 ms, 42.5 ms | 1,019 (937 to 1,112) | 13.8 ms, 32.4 ms |
| `meter` | 1,161 (1,125 to 1,203) | 12.8 ms, 21.8 ms | 1,014 (801 to 1,084) | 14.2 ms, 30.7 ms |
| All three | 997 (424 to 1,054) | 15.0 ms, 63.6 ms | 771 (644 to 820) | 16.7 ms, 60.1 ms |

- The three control nodes and the clients share four processors there, so what the plugins add counts three times. Others use that computer as well, which is why the rounds differ.
- Every call gets a new memory, which the node clears first. So a plugin should ask for no more than it needs: its `build.rs` says how much.
- With no plugin on there is nobody to ask, and every change does what it does in virtax 0.1.28.

[`cost.yml`](../.github/workflows/cost.yml) measures it whenever code is pushed.

## Writing one

This is a whole plugin, 18 KB once it is built:

```rust
#![no_std]
use lockstep_plugin::prelude::*;

plugin! {
    name: "small",
    about: "Allows machines of up to eight processors",
    hooks: { admit },
}

fn admit(change: &Admit, _: &Cluster) -> Verdict {
    for machine in change.machines_that_grew("team") {
        if machine.cpus > 8 {
            return refuse!("{} would have {} processors", machine.name, machine.cpus);
        }
    }
    Verdict::Allow
}
```

To build it, copy the folder [`examples/near`](examples/near) and put this in its `src/lib.rs`. Give it its name in its `Cargo.toml` and among the members in [`examples/Cargo.toml`](examples/Cargo.toml). Its `build.rs` says how much memory it has.

`machines_that_grew` are those a change makes, starts or gives more to, so a rule that looks at them never stands in the way of a change that takes less. The crate [`lockstep-plugin`](sdk/src/lib.rs) has the rest: what a plugin can read of the cluster, its rows, its calls, and a cluster made up in memory to test it on. `quota` is 350 lines with its tests.

## What is here

| Folder | What it is |
| --- | --- |
| [`types`](types) | The messages a plugin is handed and answers with |
| [`host`](host) | What runs a module: the checks before it is installed, the fuel, the functions it may call |
| [`sdk`](sdk) | `lockstep-plugin` |
| [`examples`](examples), [`built`](built) | The four plugins, and their modules for the tests |
| [`lab`](lab) | Three control nodes and two workers as virtual machines on one computer, a demo of each example on them, and what becomes of a node without plugins |
| [`try`](try) | virtax's own, for guest services. It has nothing to do with these plugins |

Where virtax asks them is in [`cluster/src/apply/plugin`](../cluster/src/apply/plugin).
