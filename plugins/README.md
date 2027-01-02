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

## The five plugins

| Plugin | What it does |
| --- | --- |
| [`near`](modules/near/src/lib.rs) | Puts a machine on the worker that has the memory it shares with others of the same point |
| [`quota`](modules/quota/src/lib.rs) | Limits the machines, the processors and the memory a team may have |
| [`meter`](modules/meter/src/lib.rs) | Adds up the memory and the processor time each team uses, and says what that costs |
| [`spread`](modules/spread/src/lib.rs) | Keeps the machines of one service on different workers, so that no worker takes all of it down |
| [`guard`](modules/guard/src/lib.rs) | Keeps machines, disks and points with a label from being removed, or for a while everything |

A release has these as files. To build them yourself, and check one with no cluster:

```bash
(cd plugins/modules && cargo build --release --target wasm32v1-none)
cargo run -p virtax-cli -- plugin check --file plugins/modules/target/wasm32v1-none/release/quota.wasm
```

## Using them

Every node of the cluster has to run this build, and `vx` has to be this build's. [Running a cluster with plugins](OPERATING.md) says how to install it on servers of your own, new ones or a cluster that runs virtax's own release already, and how such a cluster goes back.

A machine says whose it is with a label, such as `--label team=payments`. The plugins know no names but those in your labels, so the teams are yours to name.

```bash
vx plugin install --file near.wasm
vx plugin install --file quota.wasm --set team.payments.machines=10 --set team.payments.memory=64GiB
vx plugin install --file meter.wasm
vx plugin set quota team.payments.machines=20
vx plugin list
vx plugin get quota
```

`quota` refuses what would be too much, and says so to whoever asked:

```
error: the plugin quota refused it: team payments would have 3 machines, and may have 2
```

It refuses a machine without the label, too: that would be nobody's.

A team that has no limit may have as much as it likes, and so may one whose name somebody made up. Give all of them one:

```bash
vx plugin set quota default.machines=5 default.memory=32GiB
```

- A default holds for each team that has no such limit of its own. With `default.machines=0` only teams that were given a number of machines have any.
- `team.payments.machines=unlimited` takes the default off a team.
- `label=owner` has another label say whose a machine is, with `quota` and `meter` alike.

`near` keeps the machines of one point together while their worker has room, so they are lost together, too. With `vx plugin set near except=service` it leaves every machine that has a `service` label to the next plugin and to virtax.

`spread` goes by that label. It puts a machine on the worker that has the fewest machines of its service, and of several such workers on the one virtax itself would take:

```
$ vx plugin install --file spread.wasm
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --label service=web
$ vx plugin call spread services
SERVICE  MACHINES  WORKERS  MOST ON ONE
db       3         2        2
web      4         4        1
```

- `MOST ON ONE` is how many of a service are lost at most with one worker. `vx plugin call spread workers service=web` says which workers it is on.
- Of the plugins that choose a worker, the one installed first is asked first, and the first that has an opinion decides. So install `spread` before `near`, or have `near` leave those machines alone.
- It chooses when a machine is placed, and moves none. Several that waited for room and are placed at once do not see each other.
- Two teams that both say `web` are one service to it. With `label=app` it goes by another label.
- When it is installed it counts the machines that are there already. Its fuel lasts for some 5,000.

`guard` keeps what has a `protected` label from being removed:

```
$ vx plugin install --file guard.wasm
$ vx disk update dsk_0b9f37c2e15a4d6b9e70 --label protected=yes
$ vx disk remove dsk_0b9f37c2e15a4d6b9e70
error: the plugin guard refused it: disk orders is protected: its label protected=yes has to come off first
$ vx plugin call guard protected
KIND  ID                        NAME    LABEL
disk  dsk_0b9f37c2e15a4d6b9e70  orders  yes
```

- It looks at machines, disks and points. Networks it does not: virtax asks no plugin about them.
- Any value protects, but `no` and `false`. With `label=keep` it goes by another label.
- `vx disk update --label` puts the labels it is given in place of all that the disk has: name the others, too.
- A machine and its disks are removed one after the other. So a disk that is protected stays when its machine goes, and a machine that is protected can still be stopped.
- A point takes the disks along that are frozen in it, and stays while one of them is protected. `guard` is told of 8 KiB of them at most: a point with more stays in any case.
- `vx plugin set guard "frozen=we move to the new hall today"` has nothing removed at all, and whoever tries is told that. `vx plugin set guard --unset frozen` ends it.

Only the operator may change `quota` or turn it off, or [whom the cluster's file names](OPERATING.md#who-may-change-plugins). But virtax has no roles for the rest: whoever may start a machine may write another team's label on it, and whoever may remove a disk may take its label off. So a limit stops mistakes and races, and nobody who means to get past it.

### Asking a plugin

```
$ vx plugin call quota usage
TEAM      MACHINES  MOST MACHINES  CPUS  MOST CPUS  MEMORY  MOST MEMORY
payments  2         2              2                2 GiB   64 GiB
search    1                        1                1 GiB

$ vx plugin call meter usage from=2026-12-30
TEAM      GIB HOURS  CPU HOURS
payments  0.002      0.002
search    0.001      0.001
```

- `meter` counts a machine from when it is to run until it is to stop, a paused one included. A machine without the label is on nobody's sum.
- `from` and `to` are days, in UTC, and both count. `team=payments` asks for one team, and `by=day` for each day by itself. `exact=yes` gives whole numbers, of mebibytes and of processors, each times milliseconds. They are the same on every node.
- An answer holds 64 KiB, some hundreds of teams. With more, ask for one team at a time.
- `vx plugin call meter forget before=2026-12-01` deletes the days before that one, 2,500 rows at a time. Its answer says whether there is more.

Give `meter` prices, and it says what each team comes to. For one that used 40 GiB hours and 20 processor hours, and another with 10 of each:

```
$ vx plugin set meter price.gib_hour=0.005 price.cpu_hour=0.04
$ vx plugin call meter usage
TEAM      GIB HOURS  CPU HOURS  COST
payments  40.000     20.000     1.0000
search    10.000     10.000     0.4500
```

- `price.gib_hour` is for a GiB of memory and `price.cpu_hour` for a processor, each for an hour, in whatever currency you reckon in.
- `meter` keeps what was used and no money. So a new price holds for the days that are past, too.

`vx plugin get` lists what a plugin can be called for. A query is answered by the node that is asked, from what it has agreed. A command is a change in the log, like any other.

### Trying one

A plugin in shadow is asked as one that is on, and its answers do not count. What they would have made different is noted:

```
$ vx plugin install --file quota.wasm --set team.payments.machines=10 --shadow
$ vx plugin get quota
…
In shadow: since 2026-12-30 14:20:11Z
           it would have refused 3 changes, the last with: the plugin quota refused it: team payments would have 13 machines, and may have 10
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
await client.plugin.install({ module: await readFile("quota.wasm"), config: { "team.payments.machines": "10" } });

const image = await client.image.oci("docker.io/library/alpine:3.22");
try {
  await client.machine.create({ from: image, labels: { team: "payments" } });
} catch (error) {
  if (!failed(error, "forbidden") || error.failure.code !== "plugin-refused") throw error;
  console.log(error.failure.why); // team payments would have 11 machines, and may have 10
}

console.table(await client.plugin.call("quota", "usage"));
```

[`examples/plugins.ts`](../sdk/typescript/examples/plugins.ts) has all of it. The packages on npm, PyPI and crates.io are virtax's own, and cannot install or ask plugins. Programs that use them work with such a cluster all the same: what a plugin refuses reaches them as `forbidden`, with the plugin's sentence.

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

Should every node stop at the same change, `virtax-install plugins-off cluster.toml` [gets the cluster going again](OPERATING.md#when-every-node-has-stopped): from that change on all plugins are off, on every node alike, and can be turned on again one by one.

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

| What | How | Where |
| --- | --- | --- |
| Every way to a state leads to the same one | Four logs of thousands of changes, in which plugins are installed, changed, fail and are removed: applied once, repeated on a spare copy, and by a node that starts again every few changes. The states are compared after every change | [`plugins.rs`](../cluster/tests/plugins.rs) |
| So does every build | Eight such logs on x86-64 and arm64, by an optimised build and by one with its checks: the four came to the same after each of 60,205 changes | [`agree.yml`](../.github/workflows/agree.yml), with [`one_log.rs`](../cluster/examples/one_log.rs) |
| What a plugin says of the cluster is so | In each of the four logs, whatever the other plugins do: after every change `spread` says of each service what a count of the machines comes to, and nothing is gone that `guard` protects. At the end `meter` has the sums of a count beside it | [`plugins.rs`](../cluster/tests/plugins.rs) |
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
| Nor can it be installed, or put there by hand | On real machines virtax's own installer refuses to put its own release on the cluster. A control node that is given its program by hand refuses to open a state with plugins in it, the others go on, and with this build back the node catches up | [`lab/stock`](lab/stock) |

```bash
cargo test -p lockstep-host
cargo test -p virtax-cluster --test plugins --test plugins_nodes --test plugins_planted
cargo test -p virtax-control --test plugins --test plugins_crash
```

### virtax's own tests

[`check.yml`](../.github/workflows/check.yml) runs virtax's own tests of everything that is changed here, together with ours: 4,787 in all, with virtax's lints and the checks of its other clients. It leaves out the crates that no change here reaches, the arm64 half of virtax's `./check`, and the tests that run as root or boot a kernel.

Some of virtax's tests of the worker do not pass every time. When this copy was still one of virtax 0.1.25, two runs ([1](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52790931906), [2](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/52791424833)) tried them again and again, as 0.1.25 has them and as they were here:

- One cannot pass alone in 0.1.25: it failed 90 times of 90. virtax has repaired it since, and with that repair it failed in none of 30.
- Now and then the tests never end. After two hours 2 of 8 jobs with 0.1.25 were still at it, and 3 of 8 with this copy.
- One more had failed once in this copy. It failed in none of these 33 rounds of all the tests.

So `check.yml` tries what failed or never ended once more, alone, and the same with the tests of the TypeScript SDK. If it passes then, the run counts as passed, and its page names the test. A test of the plugins gets no second try. In [the run of this version](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53256395017) no test needed one.

One more, in 0.1.30, depends on the computer. It asks virtax's DNS server 261 questions at once and wants the last five refused. On some of GitHub's computers a socket [keeps only 221](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53256403255) that nobody has read yet: the rest is lost, and none is refused. So `check.yml` gives sockets more room first.

### On real machines

[`lab.yml`](../.github/workflows/lab.yml) starts five virtual machines on one of GitHub's computers, has virtax's own installer make a cluster of three control nodes and two workers of them, and starts real machines on it from a real image. One [such run](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672377) made eighteen clusters:

| Test | What it does | What came of it |
| --- | --- | --- |
| [`near`](lab/near) | Starts ten machines from one point, first without the plugin | On 18 of 18 clusters one worker loaded the point's memory in place of two, and the workers held 256 to 263 MiB in place of 473 to 479 |
| [`quota`](lab/quota) | Asks for 100 machines at once, for a team that may have 10 | On 18 of 18 there were 10 machines, the same on every control node, and 90 creates were refused. A team that nobody gave a limit got the two that were the default |
| [`meter`](lab/meter) | Has three teams start and stop machines for a minute, and kills the leader twice. Then asks what it costs | On 18 of 18 every control node had the same sums, and so had a count of its log by another program. The costs were right, too |
| [`spread`](lab/spread) | Starts the four machines of a service while one worker has a larger machine, first without the plugin | On 18 of 18 virtax alone put all four on the other worker, and with `spread` there were two on each. Every control node said so |
| [`guard`](lab/guard) | Runs a script that removes every machine with its disks, first without the plugin | On 18 of 18 nothing was left without it. With `guard` the database and its disk stayed, and while it was frozen everything did |
| [`shadow`](lab/shadow) | Tries `quota` in shadow with a limit of three machines, makes five, then turns it on | On 18 of 18 all five were made, every control node noted the two it would have refused, and the sixth was refused |
| [`typescript`](lab/typescript) | Has a program install, ask, set, try and remove a plugin through the TypeScript SDK | On 18 of 18 all of it went as it should |
| [`off`](lab/off) | Has every plugin turned off by `virtax-install plugins-off`, the way out should plugins ever stop all nodes, on a cluster that is well | On 18 of 18 all of them were off from the same change on, on every node, and a machine ran on. Turned on again, `quota` held its limit |
| [`stock`](lab/stock) | Puts virtax's own 0.1.30 on the cluster, by its installer and then by hand | On 18 of 18 it was refused both ways, and the node caught up once it had this build again |

`near` saves memory, and no time. Of 180 starts with it and 180 without, half took up to 0.85 s. virtax's own release 0.1.30 started the same ten machines on a cluster of its own on each of these computers, and there it was 0.85 s, too.

Now and then a start takes 3 s more. That is `vx` and not the machine: `vx machine create --wait` hears from the node it asks that the machine runs, and reads it from the one that leads. When that one is a moment behind, `vx` [reads it again](../cli/src/arrive.rs) after 3 s. virtax's own build does the same. We put control nodes of both builds of 0.1.29 on one computer: when the one that was asked did not lead, 24 of 1,040 waits took 3 s more with virtax's and 29 of 1,040 with ours. When it led, none of 120 did with either.

This needs an Intel processor. On AMD's, virtax's machines often hang while they boot in a virtual machine inside another: 29 of 88 did, on four of five computers ([1](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255687164), [2](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53256403255)). So a run asks for forty-eight computers and uses those that fit. The servers' memory is set aside before they start, so that it stays in its place: on 9 of these 18 computers a machine within a machine goes on reading a page that Linux has moved, as [a small program](lab/nested/try) shows that runs there first. A test waits 90 seconds for a machine that hangs, says what the cluster knows of it, and goes on without it. Here none did.

It runs on a computer of your own as well: an Ubuntu with such a processor, `sudo` without a password, KVM, 14 GiB of memory and 25 GB of disk. A run of `lab.yml` keeps the programs of this build for a week, as its artifacts `built-worker`, `built-nodes` and `built-tools`. With the contents of all three in one folder, `BUILT`:

```bash
sudo apt-get install qemu-system-x86 qemu-utils cloud-image-utils
chmod +x BUILT/x86_64/* BUILT/lab/*
plugins/lab/release BUILT RELEASE                 # the release that servers get, and what the tests ask with
plugins/lab/up RELEASE LAB                        # five virtual machines, and the installer
LAB=LAB MODULES=BUILT/plugins plugins/lab/near    # one of the tests
plugins/lab/down LAB                              # takes all of it away
```

### Without KVM

[`plugins/lab/here`](lab/here) starts a cluster on a Linux computer that has rustup, a C compiler and Python 3, without root. Its three control nodes are real programs of this build. Its two workers are [stand-ins](../control/bin/examples/stand_in.rs): each is a member like any other, with the state and the plugins, but it only says that a machine runs. A shell opens in which `vx` speaks to the cluster, and `exit` takes it away. With names of tests, such as `plugins/lab/here quota spread guard shadow`, it runs those. `lab.yml` has it do so on a new Ubuntu of GitHub's whenever code is pushed.

### For hours

`MINUTES=30 plugins/lab/here soak` keeps such a cluster busy with all five plugins on, while the program of one node after the other is killed, the next one once the last is back. [`soak`](lab/soak) has six callers make machines, end them, change labels and settings and ask the plugins, as fast as the cluster answers. All the while nobody may be told anything but what they asked for, a refusal that has its reason, or to ask again; no team may have more than its limit; and what is protected has to be there. At the end every node has to keep the same state, row by row, and none may have grown without end. [`soak.yml`](../.github/workflows/soak.yml) does it for five hours, twice.

[The last time](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53006606046), on 1 January 2027, 124,596 machines were made, and a node was killed 456 times, 88 times the one that led. Of 1,376,637 answers none was wrong, and the five nodes kept the same state, row by row, after 746,040 changes on one cluster and 614,151 on the other. No node took more than 306 MiB of memory.

## What it costs

Making a machine asks the most of plugins: `place`, `admit` and `event` all have a part in it. They cost more on some processors than on others, and nobody can ask GitHub for one by its processor. So [one run](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53240888580) measured it on six computers, on each by itself: two had an AMD EPYC 7763, one an AMD EPYC 9V74, one an Intel Xeon 6973P-C, one an Intel Xeon 6975P-C and one an Intel Xeon Platinum 8573C. All 1,000 machines are one team's, so `quota`, `meter` and `spread` have the most to count.

What one node does for each of these machines, which start from one point. Every node does it. Half of the machines take up to this long without a plugin, and so much more with one:

| Processor | Computers | No plugin | `near` | `quota` | `meter` | `spread` | `guard` | All five |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| AMD EPYC 7763 | 2 | 397 to 405 µs | +10 to 13 % | +19 to 22 % | +22 to 24 % | +39 to 42 % | +15 to 16 % | +83 to 89 % |
| AMD EPYC 9V74 | 1 | 374 µs | +15 % | +26 % | +27 % | +44 % | +17 % | +93 % |
| Intel Xeon 6973P-C | 1 | 254 µs | +54 % | +53 % | +58 % | +130 % | +46 % | +198 % |
| Intel Xeon 6975P-C | 1 | 264 µs | +49 % | +52 % | +56 % | +122 % | +46 % | +180 % |
| Intel Xeon Platinum 8573C | 1 | 349 µs | +36 % | +42 % | +45 % | +99 % | +34 % | +164 % |

The slowest 1 % of them take from 607 to 812 µs without a plugin, and from 1,124 to 1,372 µs with all five.

What 16 clients see that make machines at once, through three control nodes on that one computer. These machines share no memory, so `near` looks at every worker and leaves the choice to the next. Machines a second, each the middle of 15 rounds:

| Processor | Computers | No plugin | `near` | `quota` | `meter` | `spread` | `guard` | All five |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| AMD EPYC 7763 | 2 | 1,041 to 1,055 | 903 to 919 | 881 to 889 | 862 to 882 | 768 to 775 | 911 to 913 | 612 to 623 |
| AMD EPYC 9V74 | 1 | 1,015 | 905 | 877 | 842 | 742 | 911 | 615 |
| Intel Xeon 6973P-C | 1 | 1,201 | 955 | 958 | 963 | 768 | 984 | 623 |
| Intel Xeon 6975P-C | 1 | 1,402 | 1,072 | 1,041 | 1,036 | 787 | 1,099 | 561 |
| Intel Xeon Platinum 8573C | 1 | 916 | 743 | 745 | 726 | 609 | 768 | 470 |

- The three control nodes and the clients share four processors there, so what the plugins add counts three times. Others use these computers as well, so compare the figures of one row.
- `spread` adds the most, as it is asked twice for a machine: where it goes, and once it is there. The others are asked once.
- Among all five `spread` comes before `near`. It always has a worker to choose here, so `near` is not asked.
- Every call gets a new memory, which the node clears first. So a plugin should ask for no more than it needs: its `build.rs` says how much.
- With no plugin on there is nobody to ask, and every change does what it does in virtax 0.1.30.

[`cost.yml`](../.github/workflows/cost.yml) measures it whenever code is pushed.

## Writing one

This is a whole plugin, 19 KB once it is built:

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
            return refuse!("a machine may have 8 processors, and not {}", machine.cpus);
        }
    }
    Verdict::Allow
}
```

To build it, copy the folder [`modules/near`](modules/near) and put this in its `src/lib.rs`. Give it its name in its `Cargo.toml` and among the members in [`modules/Cargo.toml`](modules/Cargo.toml). Its `build.rs` says how much memory it has.

`machines_that_grew` are those a change makes, starts or gives more to, so a rule that looks at them never stands in the way of a change that takes less. The crate [`lockstep-plugin`](sdk/src/lib.rs) has the rest: what a plugin can read of the cluster, its rows, its calls, and a cluster made up in memory to test it on. `guard` is 256 lines with its tests.

## What is here

| Folder | What it is |
| --- | --- |
| [`types`](types) | The messages a plugin is handed and answers with |
| [`host`](host) | What runs a module: the checks before it is installed, the fuel, the functions it may call |
| [`sdk`](sdk) | `lockstep-plugin` |
| [`modules`](modules), [`built`](built) | The five plugins, and what the tests take them from. A sixth, [`chaos`](modules/chaos/src/lib.rs), misbehaves in every way a plugin can: it is for the tests alone, and no release has it |
| [`lab`](lab) | Three control nodes and two workers as virtual machines on one computer, a test of each plugin on them, what becomes of a node without plugins, and how a cluster of virtax's own goes over. [`nested`](lab/nested) says whether a machine within a machine can be relied on |
| [`release`](release) | What makes a release of this build, installs it on an operator's computer and publishes it |
| [`try`](try) | virtax's own, for guest services. It has nothing to do with these plugins |

Where virtax asks them is in [`cluster/src/apply/plugin`](../cluster/src/apply/plugin).
