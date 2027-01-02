# Running a cluster with plugins

This is for whoever runs virtax on servers of their own and wants plugins on it. [The page about plugins](README.md) says what the five do and how to write one.

The teams are yours to name: a machine belongs to whatever its label `team=` says, and the plugins know no team by themselves. Here they are `payments` and `search`: put in your own.

- [What you install](#what-you-install)
- [A new cluster](#a-new-cluster)
- [A cluster that runs virtax's own release](#a-cluster-that-runs-virtaxs-own-release)
- [Going back](#going-back)
- [Putting a plugin to work](#putting-a-plugin-to-work)
- [Who may change plugins](#who-may-change-plugins)
- [What to watch](#what-to-watch)
- [When something is wrong](#when-something-is-wrong)
- [Updating](#updating)

## What you install

A release here is virtax's own release of the same number, such as 0.1.30, with five programs built from this repository in place of virtax's: `virtax-control`, `virtax-worker`, `virtax-ingress`, `vx` and `virtax-install`. The guest's kernel, the module for the workers' kernel and everything else are virtax's own files, byte for byte.

**It is a changed copy. virtax's authors neither made nor checked it, and nobody but its author has reviewed it.** What is tested, and how, is in [the page about plugins](README.md#what-shows-that-it-holds). Whatever is not about plugins is as in virtax's own release, its license and the hourly usage report to its makers too (`usage_reports` in `cluster.toml`).

It needs what virtax needs of servers. To update a cluster while its machines run on, there have to be three control nodes, and room on the other workers for the machines of one. It is built for x86-64 and arm64. Whole clusters were only tried on x86-64: for arm64 there are the tests, which show that such a node comes to the same state.

On the computer you work from, which reaches the servers over SSH:

```bash
curl -fsSL https://github.com/Zeddli/control-plane-plugins-virtax/releases/download/releases/0.1.30-lockstep.1/install.sh | sh
```

This puts `vx` and `virtax-install` into `~/.local/bin` and the five plugins into `./virtax-plugins`. It holds every file against the release's `SHA256SUMS`. Use these two from now on: virtax's own `vx` knows no plugins.

## A new cluster

```bash
virtax-install init                      # writes cluster.toml, which explains itself
virtax-install up cluster.toml --dry-run
virtax-install up cluster.toml
```

`init` writes this release into the file. A new cluster can have plugins at once.

`vx` finds the cluster by `VIRTAX_API`, and its key in `VIRTAX_API_KEY`: the operator's is in `.virtax-state/api-key`. As virtax's own, it sends the key unencrypted to a bare address or name, which is for your own network. From elsewhere, give the API a name with `[cluster.api]` in `cluster.toml`, and set `VIRTAX_API=https://` and that name.

## A cluster that runs virtax's own release

It can run 0.1.30 or an older one whose rules are 5 or later: `vx cluster version` says "It applies changes by rules 16" for 0.1.30. The way over from 0.1.30 is the one we try for every release.

**1. Name this release in the cluster's `cluster.toml`**, the one it was installed with, beside its `.virtax-state`:

```toml
[release]
url = "https://github.com/Zeddli/control-plane-plugins-virtax/releases/download"
version = "0.1.30-lockstep.1"

[cluster]
raise_after = 86400   # a day to go back in. An hour when this is not given
```

**2. Install it:**

```bash
virtax-install up cluster.toml
```

The control nodes are updated one after the other, then the workers. Each worker's machines move to the others first and run on. If there is no room for them, or only one worker, `virtax-install` says so and changes nothing: stop or hibernate those machines, or add a worker.

On thirty clusters of five virtual machines each, every one on one of GitHub's computers, this took 42 to 60 s, over as well as back ([1](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53240888612), [2](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53244928250), [3](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53249509207), [4](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53251408842), [5](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672345)). A control node answered again after 1.1 s at most, and the longest pause measured in a machine was 3 s. Larger machines take longer to move.

**If your servers are virtual machines on a computer of your own, read this first.** In our tests a machine crashed, hung or started anew now and then, most often just after it had come to another worker. virtax's own release did it without this one, too. It was the computer underneath. Our servers are virtual machines on GitHub's computers, and many of those are virtual machines themselves, on Hyper-V. When Linux there moves a page of a server's memory, a machine on that server may go on with the old place, and with whatever is there by then.

- [A small program](lab/nested/try) shows it within seconds, with nothing of virtax in it. On [9 of 18](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672377) of GitHub's computers the machine within another one read the old place, and then nearly every time.
- [A run of its own](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53258922464) has Linux move all of the servers' memory again and again, with virtax's own release on them and two machines on each worker. On both computers with Hyper-V one of the four machines started anew by itself, the 5th and the 7th time round. In twelve times round none did on four computers without Hyper-V, and none on four where the memory is set aside, two of them with Hyper-V.

So have your servers' memory set aside, in pages of 2 MiB that Linux leaves where they are. libvirt calls it `<memoryBacking><hugepages/></memoryBacking>`. [Our lab](lab/up) does it by now, and this is what it came to:

| On how many clusters a machine was lost | While the memory could move (runs 1 to 4) | Since it stays (run 5) |
| --- | --- | --- |
| virtax's own 0.1.30: a worker is emptied, then all go over to this release, back, and over again | 6 of 26, each time on a worker that still ran virtax's own | none of 7 |
| This release goes from 0.1.29 on to 0.1.30, back, and on again | 6 of 20 | none of 9 |

It takes three layers: Hyper-V, Linux with KVM on it, and your servers on that. Servers of metal have none of them. On a virtual machine that you rent, virtax's machines have one layer less. There the program counts 0 of 2,000, and the servers of the run above, which are as deep, all ran on. We had neither to try a whole cluster on.

**3. Look at it:**

```
$ vx cluster version
The cluster runs build 7c1f0a….
It applies changes by rules 16.
Every node can apply rules 1016. They are raised at 2027-01-05 09:12:44Z, and from then on no node can be given a build that applies only rules 16.
```

Until that moment the cluster decides everything as virtax's own does, and plugins have to wait. Whoever installs one is told:

```
error: the cluster has not taken up the rules that this needs yet (needs 1013, agreed 16)
```

To have them sooner, set `raise_after = 0` and run `virtax-install up` again.

## Going back

**Before that moment** virtax's own release takes the cluster over again, in the same way. Put it in `cluster.toml`, take `plugins_changed_by` out, which virtax's own does not know, and leave the rest as it is:

```toml
[release]
url = "https://storage.googleapis.com/virtax-releases"
version = "0.1.30"
```

```bash
virtax-install up cluster.toml
```

This has to be the `virtax-install` of this release, which you have from the way over. virtax's own cannot find out what this release knows, and refuses a file that has `raise_after` or some other keys in it.

**After it there is no way back.** The cluster's log may then hold what only this build can apply. `virtax-install` refuses, virtax's own too, and a node that is given virtax's own program by hand refuses to start and leaves its state as it was. What remains is to [go on to later releases of this one](#updating), or to move the machines to another cluster.

A plugin itself can be turned off or removed at any time.

## Putting a plugin to work

1. **Try it in shadow.** It is asked about everything, and what it answers does not count:

   ```bash
   vx plugin install --file virtax-plugins/quota.wasm --set team.payments.machines=20 --set default.machines=5 --shadow
   ```

2. **After some days look at what it would have done.** `vx plugin get quota` says how often it would have refused, and why the last time. `vx plugin call quota usage` shows what each team has: a team without a limit, and machines without a team, are easier to find now than when somebody is refused.
3. **Turn it on:** `vx plugin enable quota`. It says no to what comes from now on. It stops and removes nothing that is there.
4. **Keep its settings where you keep the cluster's.** A script of your `vx plugin install` and `vx plugin set` lines in version control is enough. `vx plugin get quota --json` prints what is set. Everyone who may use the cluster can read that, so nothing secret belongs in it.

`vx plugin upgrade quota --file quota.wasm` puts another version in its place, with its settings and what it has written down. If the new one cannot go by those settings it is refused, and the old one stays.

Plugins need no backup of their own. Their modules, settings and rows are part of the cluster's state, which every control node and every worker has.

## Who may change plugins

Installing, setting, turning off, upgrading and removing plugins, and giving them commands, is the operator's. Asking them (`vx plugin list`, `get`, and calls that only answer) is open to everyone who may use the cluster.

- **The operator is whoever has a key that was made on a control node:** the installer's, in `.virtax-state/api-key`, and those of `virtax-control key`. Give these to nobody who is to be held to a limit.
- **Everyone else signs in** through your identity provider, set up as `[cluster.sign_in]` in `cluster.toml`, and makes keys of their own with `vx key create`. Only somebody whom the provider's tokens call `operator` cannot, as that is what the operator's own keys are called. The others can use the cluster, and are refused this:

  ```
  $ vx plugin disable quota
  error: only the operator, or whoever the configuration names for it, can change the cluster's plugins
  ```

- **To narrow it down**, name the keys or the people. Then nobody else may, the operator's other keys included. With `[]` it is nobody at all, until you change the file:

  ```toml
  [cluster]
  plugins_changed_by = ["key_0b9f37c2e15a4d6b9e70"]
  ```

  `virtax-control keys` on a control node lists the operator's keys, and `vx whoami` says who you are. Then run `virtax-install up cluster.toml`: it starts the control nodes anew, one by one, and touches no worker.

This is a rule about plugins, and no roles for the rest of virtax: everyone who may use the cluster can still change any machine and any disk, their labels too. `quota` refuses a machine that names no team or one that is full, but it cannot know whether whoever writes `team=search` belongs to that team. And whoever takes `protected=yes` off a disk can remove it. So limits and protection stop mistakes and races, and hold everyone who uses a team's own name.

## What to watch

The nodes send their measurements over OpenTelemetry, as virtax's own do, once `[cluster.telemetry]` is in `cluster.toml`. [`virtax-plugins.json`](../monitoring/dashboards/virtax-plugins.json) is a dashboard for Grafana that shows what the plugins decide, what they cost and whether one fails.

These are worth an alert, in Prometheus' words:

| Alert | When | What it means |
| --- | --- | --- |
| A plugin fails | `sum by (virtax_plugin_name) (increase(virtax_plugin_calls_total{virtax_outcome="failed"}[10m])) > 0` | It trapped, used up its fuel or answered nonsense. If that was at `admit`, somebody was refused |
| A plugin misses changes | `sum by (virtax_plugin_name) (increase(virtax_plugin_calls_total{virtax_outcome="missed"}[10m])) > 0` | It is behind: `meter` lacks the time of those changes, and `spread` may count wrongly |
| A node has stopped | `max(virtax_raft_log_index) - min(virtax_raft_applied_index) > 1000` for 5 minutes | It could not run a plugin, or is lost for another reason. The others go on |
| Plugins take most of a node's time | `sum by (virtax_node_name) (rate(virtax_plugin_time_seconds_sum[5m])) > 0.5` | The cluster comes near what it can take. A second of a second is all there is |

## When something is wrong

| What you see | What it is | What to do |
| --- | --- | --- |
| `the plugin quota refused it: …` | It does its work | Raise the limit with `vx plugin set quota team.payments.machines=30`, or remove something |
| `the plugin quota failed, and what it does not allow is refused: …` | The plugin itself is broken. A limit has to hold even then, so everything it is asked about is refused | `vx plugin get quota` says why. `vx plugin disable quota` lets changes through again. Then upgrade it, or go back to the version before with `vx plugin upgrade` |
| `vx plugin list` says `set aside` | The plugin failed 16 times in a row where machines are placed, or where it is told what happened. It is not asked there any more | `vx plugin get` says why. Then `vx plugin enable` |
| `the cluster has not taken up the rules that this needs yet` | The time to go back in is not over | Wait, or set `raise_after = 0` |
| `the cluster's nodes do not all run a build that can do this yet` | A node was not updated | `vx cluster version` names it. Run `virtax-install up` again |
| One node says `this node is held up` in its log and stops at a change | It could not run a plugin at all, for want of memory for example. It does not guess what the others came to | `sudo systemctl restart virtax-control` on it, or `virtax-worker`. It goes on where it stopped |
| Every node says so, at the same log position, and nothing can be changed any more | No node can run a plugin at that change | `virtax-install plugins-off cluster.toml`, see below |

### When every node has stopped

We know of nothing that does this, and it is the one way in which plugins could stop a whole cluster. Machines run on meanwhile, but nobody can start, stop or change one, nor turn the plugin off. So there is a command for it:

```bash
virtax-install plugins-off cluster.toml
```

It reads from every control node where it stopped. If all of them name the same change, it starts every node so that all plugins are off from that change on, on each alike. Then the cluster agrees on changes again, that one among them, and `vx plugin enable` turns the plugins on one by one.

If a host is gone, name its nodes with `--without ctl-2`. Such a node must not run on as it was: it would go on with the plugins, and come to another state than the rest. So should its host come back, run the command again at once for all of them, with the `--from` that it told you the first time. A node that has gone on by itself by then does not start. It says so, and which two folders to move away: `log` and `state.rows` in its part of `/var/lib/virtax`. Move those two and nothing else, as a worker may have the disks of machines beside them. Then it takes the state from the others.

## Updating

Put the later version into `cluster.toml`, get its `vx` and `virtax-install` with its `install.sh`, and run `virtax-install up cluster.toml`. As with virtax's own releases, a cluster takes up new rules `raise_after` after its last node has them.

**The plugins stay on all the while,** with their settings and what they have written down: a limit holds while some of the nodes have the one release and some the other. The cluster keeps the plugins' files that it has. You put those of the later release in their place, [one by one](#putting-a-plugin-to-work), when you want to.

This was tried from this release's 0.1.29 on to its 0.1.30, with the five plugins on, in four runs ([1](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53244928250), [2](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53249509207), [3](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53251408842), [4](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672345)). On 23 clusters all three ways, over, back and over again, went to their end. At no time could a team have a machine too many: between 425 and 589 creates were refused on each of them on the way. Each way took 72 to 106 s, as every worker builds virtax's module for its kernel anew. On the others [a machine was lost](#a-cluster-that-runs-virtaxs-own-release) to the computer underneath, and the test ends then.

The way back is the same, with the older number in `cluster.toml` and the later `virtax-install`, as long as the older release knows the rules that the cluster has taken up by then. When it does not, `virtax-install` says so and changes nothing.

A release here follows a release of virtax's. A cluster with plugins can take virtax's fixes only from here, so before you depend on it, decide who will bring them over: [the page about plugins](README.md) says where this build differs from virtax's.
