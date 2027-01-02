# Control-plane plugins for virtax

**Small programs that take part in what a virtax cluster decides.** Each is one WebAssembly file, installed with one command. From then on it runs on every node, inside the cluster's replicated state: it chooses the worker for a machine, refuses a change, counts what is used or answers calls. There is no service beside the cluster that could be down, late or out of step.

This is a hackathon entry, working name Lockstep. It is a changed copy of [virtax v0.1.30](https://github.com/boxd-sh/virtax/tree/v0.1.30), not virtax's own repository. It installs on your own servers like virtax itself, and a cluster that runs virtax's own release can go over to it.

[What it does](#what-it-does) · [How to run it](#how-to-run-it) · [What is new](#what-is-new) · [Why it is hard](#why-it-is-hard) · [How it is built](#how-it-is-built) · [Business value](#business-value-for-virtaxs-ecosystem) · [Limits and licenses](#limits-and-licenses)

## What it does

virtax [works on](#what-we-are-working-on-next) plugins for placement, custom API endpoints and metering next. This entry has all three, for its control plane. virtax now asks a plugin

- **where a machine goes:** it chooses one of the workers that have room;
- **whether a change may be made** to a machine, a disk or a point: it may refuse, and says why;
- **to note every change that was made**, in rows of its own, which are replicated like the rest of the state;
- **whatever somebody calls it for**, with `vx plugin call` or from a program: an API endpoint of its own.

![Three nodes replay the same log of five changes. The second installs the plugin quota, which allows three machines. Each node runs it, and each refuses the fourth machine](plugins/lab/how.png)

Five come with it. This is what they did on 18 real clusters, each started anew, with three control nodes and two workers in [five virtual machines](plugins/lab) on one of GitHub's computers ([the runs](plugins/README.md#on-real-machines)):

| Plugin | What was tried | What came of it |
| --- | --- | --- |
| [`near`](plugins/modules/near/src/lib.rs) puts a machine on the worker that has the memory it shares | Ten machines from one point | virtax alone puts 5 on each worker, and both load the point's memory: 473 to 479 MiB held. With `near` all are on one worker, which loads it once: **256 to 263 MiB** |
| [`spread`](plugins/modules/spread/src/lib.rs) keeps the machines of one service on different workers | Four machines of one service, while one worker has a larger machine already | virtax alone goes by memory and puts all 4 on the other worker. With `spread` there are **2 on each**: two are left if a worker is lost |
| [`quota`](plugins/modules/quota/src/lib.rs) limits what each team may have | 100 creates at once, through three control nodes, for a team that may have 10 machines | When each caller counts first, 76 to 99 go ahead, and 30 machines fill the workers. With `quota` there are **10 machines**, the same on every node |
| [`meter`](plugins/modules/meter/src/lib.rs) adds up what each team uses, and what that costs | Up to 123 starts and stops, while the leader is killed twice | **The same sums** on every node, and the same as a second count from each node's log |
| [`guard`](plugins/modules/guard/src/lib.rs) keeps what has the label `protected` from being removed | A script that removes every machine with its disks | Without a plugin nothing is left. With `guard` **the database and its disk stay**, and the script is told why |

## How to run it

[The release, 0.1.30-lockstep.1](https://github.com/Zeddli/control-plane-plugins-virtax/releases/tag/releases/0.1.30-lockstep.1), goes on servers of your own, as virtax's own releases do: over SSH, from one file that describes the cluster. The commands for servers below install it. To see the plugins without a server, start a cluster [on your own computer](#on-your-own-computer-without-kvm-or-root).

Before it was published, [a run on GitHub](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672345) installed it on 4 new clusters and 9 bare servers. It took 7 running clusters of virtax's own release over to it, back, and over again, and 9 of our release before it, with the plugins on. The run that publishes it does all of that once more, and then installs it from its public page three times, once on a bare server with the commands below.

The teams are yours to name: a machine belongs to whatever its label `team=` says. In the commands below the team is `payments`.

### On one server

A whole cluster on a single server, to see all of it at work. The server needs Ubuntu 24.04 or later or a relative of it, KVM, a generic kernel of 6.17 or later, 4 GiB of memory, 90 GB of disk, and a user who may use `sudo` without a password. From your own computer, with Linux or on a Mac:

```bash
curl -fsSL https://github.com/Zeddli/control-plane-plugins-virtax/releases/download/releases/0.1.30-lockstep.1/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"

# cluster.toml, with your server's address, its user, and the network card that ip -4 addr shows there.
virtax-install init --example single-node
sed -i.bak 's/192.0.2.10/203.0.113.7/; s/ubuntu@/admin@/; s/eth0/ens3/' cluster.toml
virtax-install up cluster.toml
export VIRTAX_API=203.0.113.7 VIRTAX_API_KEY="$(cat .virtax-state/api-key)"

# Team payments may have two machines, and somebody makes three.
vx plugin install --file virtax-plugins/quota.wasm --set team.payments.machines=2
for n in 1 2 3; do
    disk=$(vx disk from-image docker.io/library/busybox:1.37 | awk '$1 == "ID:" { print $2 }')
    vx disk wait "$disk"
    vx machine create "$disk" --label team=payments -- sleep infinity
done
vx plugin call quota usage
```

Two machines run, and the third is refused, by every node alike:

```
error: the plugin quota refused it: team payments would have 3 machines, and may have 2
```

On AWS, GCP and other clouds that translate addresses, the address you sign in at is not the one of the server's card. `cluster.toml` says which of the two goes where.

### On a cluster

For work that matters: three control nodes, so that one may fail, two workers or more, and storage that all of them reach over NVMe-oF. `virtax-install init` writes a file for that, which explains itself. The rest is the same. Given a bare address, as above, `vx` sends its key unencrypted, which is for a trial or a network of your own. To reach a cluster over the internet, give its API a name in the file (`[cluster.api]`), and `vx` that name with `https://` before it.

**A cluster that runs virtax's own release goes over to this one while its machines run**, and for an hour, or as long as you say, back again. [Running a cluster with plugins](plugins/OPERATING.md) has that step by step, and what to look out for when your servers are virtual machines themselves. It also says how to try a plugin before it counts, who may change plugins, what to watch, what to do when something is wrong, and how to update.

### On your own computer, without KVM or root

To look at it without a server you need Linux (WSL 2 will do), Rust from [rustup](https://rustup.rs), a C compiler and Python 3:

```bash
git clone https://github.com/Zeddli/control-plane-plugins-virtax.git
cd control-plane-plugins-virtax
plugins/lab/here
```

It builds first. That took two and a half minutes on eight threads of our computer, once everything was downloaded, and takes 3 GB of disk. Then it starts five nodes of this build and opens a shell in which `vx` speaks to them. The three control nodes are the real ones. The two workers are [stand-ins](control/bin/examples/stand_in.rs): each keeps the replicated state and runs the plugins like any other node, but only says that a machine runs. Try this there:

```bash
vx plugin install --file quota.wasm --set team.payments.machines=2
machine --label team=payments   # makes a disk, and a machine that starts from it
machine --label team=payments
machine --label team=payments   # refused: team payments would have 3 machines, and may have 2
VIRTAX_API=127.77.0.12 vx plugin call quota usage     # another node says the same
kill -9 $(cat $LAB/ctl-1.pid)   # the other nodes go on, and so does the limit
```

`exit` takes all of it away.

### What was run already

Everything in the table above is a run on GitHub that anybody can open, and start again in a fork:

| What | Where |
| --- | --- |
| Every plugin on real machines, on new clusters | [This run](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672377) of [`lab.yml`](.github/workflows/lab.yml) |
| The release, installed on new clusters, on a bare server and on running clusters of virtax's own | [This run](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53255672345) of [`release-with-plugins.yml`](.github/workflows/release-with-plugins.yml) |
| Five hours of work, twice, while nodes are killed | [This run](https://github.com/Zeddli/control-plane-plugins-virtax/actions/runs/53006606046) of [`soak.yml`](.github/workflows/soak.yml) |

[`plugins/lab`](plugins/README.md#on-real-machines) does the same on a computer with Ubuntu, an Intel processor, KVM and 14 GiB of memory.

**What the lab taught us.** Now and then one of virtax's machines crashed or started anew on it, with virtax's own release, too. It was neither virtax nor the plugins: many of GitHub's computers are virtual machines on Hyper-V, and there a machine within a machine may go on with a page of its memory that Linux has moved. [A small program](plugins/lab/nested/try) of ours shows that within seconds. [The guide](plugins/OPERATING.md#a-cluster-that-runs-virtaxs-own-release) says whom it concerns, and what it came to before and after the lab had its memory stay in place.

**The tests** need no more than Rust and a C compiler. [plugins/README.md](plugins/README.md#what-shows-that-it-holds) says what each of them shows:

```bash
cargo test -p lockstep-host
cargo test -p virtax-cluster --test plugins --test plugins_nodes --test plugins_planted
cargo test -p virtax-control --test plugins --test plugins_crash
```

## What is new

virtax 0.1.30 has nothing of this:

| New | Where |
| --- | --- |
| A host that runs a plugin in the middle of applying a change: it is stopped after so many instructions, never after so much time, and in the same way on every node | [`plugins/host`](plugins/host) |
| The places where virtax asks plugins, and their settings, rows and failures as part of the replicated state | [`cluster/src/apply/plugin`](cluster/src/apply/plugin) |
| The time of each change, written in the log and the same for every node | [`cluster/src/asked.rs`](cluster/src/asked.rs) |
| Shadow: a plugin is asked on the running cluster, its answers do not count, and `vx plugin get` says [what it would have refused](plugins/README.md#trying-one) | [`cluster/src/apply/plugin.rs`](cluster/src/apply/plugin.rs) |
| Rules of the cluster that keep a node without plugins out. A cluster of virtax's own takes them up by itself, once all of its nodes have this build and the time to go back in is over | [`cluster/src/rules.rs`](cluster/src/rules.rs) |
| Only the operator changes plugins, or whom the cluster's file names. Everybody else may ask them | [`control/bin/src/gate.rs`](control/bin/src/gate.rs) |
| `virtax-install plugins-off`: one command that gets a cluster going again should plugins ever stop all of its nodes | [`installer/src/plugins_off.rs`](installer/src/plugins_off.rs) |
| A release to install, which is virtax's own with five programs of this build, and [a dashboard and alerts](plugins/OPERATING.md#what-to-watch) for whoever runs it | [`plugins/release`](plugins/release), [`plugins/OPERATING.md`](plugins/OPERATING.md) |
| `vx plugin …`, a plugin service in the control API, `client.plugin` in the TypeScript SDK ([an example](sdk/typescript/examples/plugins.ts)) and `client.plugins()` in the Rust crate | [`cli/src/plugin.rs`](cli/src/plugin.rs), [`plugin.proto`](control/api/proto/virtax/control/plugin.proto) |
| A crate to write plugins with. [A whole one](plugins/README.md#writing-one) is fifteen lines, and is tested on a cluster made up in memory | [`plugins/sdk`](plugins/sdk/src/lib.rs) |
| Five plugins, and a lab that starts real clusters and tests each of them there | [`plugins/modules`](plugins/modules), [`plugins/lab`](plugins/lab) |

## Why it is hard

The nodes of a virtax cluster agree on one log, and each applies it by itself. That works only while all of them come to the same state. A plugin is somebody else's program in the middle of that.

- **It has to come to the same everywhere**, on x86-64 and arm64, in every build, and when a node that was down goes through the log again. So a plugin has no clock, no network, no random numbers and no floating point, is shown everything in one order, and runs in one interpreter that every node has.
- **It has to fail the same everywhere.** An endless loop, too much memory or a senseless answer ends in the same way on every node, and what the plugin wrote meanwhile does not count. Trouble that only one node has must never pass for an answer: that node stops, says so, and catches up once it is started again.
- **Bills need the time, and the clocks of the nodes differ.** So the leader writes its time in the log with each change. It never goes back, not even when the next leader's clock is behind.
- **While a cluster is upgraded its nodes have two builds.** One that knows no plugins would go its own way without a word. Here it cannot join, and cannot open the state either.
- **Every change waits for it**, as changes are applied one after the other. So each question to a plugin has a limit, and so have all questions at one change together.
- **A check beside the cluster comes too late.** Between the count and the create there is room for another create, and that is how most of the 100 callers in the table above got through. A limit holds only where the change itself is made.

## How it is built

It touches little of virtax, so that virtax could take it over. The host, the messages and the crate for plugins stand by themselves, what asks a plugin while a change is applied is in one folder, and of virtax's own lines about 260 are changed or gone: `git diff ffa62d951`, which is virtax v0.1.30, shows everything. From 0.1.29 to 0.1.30 virtax changed 245 files, and bringing that in here met one conflict, in a test. The interpreter is pinned to one release, and a test fails when any limit or price changes, since that takes a new number for the cluster's rules.

This is what shows that it holds. GitHub tries it again whenever code is pushed.

- **Every way to a state leads to the same one.** Logs of thousands of changes, in which plugins are installed, changed, fail and are removed, are applied on x86-64 and arm64, by an optimised build and by one with its checks: [the same state](plugins/README.md#what-shows-that-it-holds) after each of 60,205 changes.
- **A limit holds however many ask at once:** 100 creates through three control nodes, 20 times, and 10 machines each time.
- **An install is on every node or on none**, though the leader is killed in the middle of it, 50 times.
- **No module harms a node.** Programs put together at random are refused, or come to the same every time. 200,000 were tried once, and 800 are at every run.
- **The tests would notice.** What keeps the nodes the same is taken away, one thing at a time, and each time they fail.
- **virtax still does what it did.** Without plugins every change does what it does in virtax 0.1.30, and virtax's own tests of all that is changed here pass: with ours 4,787. [What was run](plugins/README.md#virtaxs-own-tests).
- **A node of virtax's own release stays out.** Its installer refuses to put it on this cluster, and a control node that is given its program by hand leaves the state alone and says why.
- **What it costs:** on GitHub's computers a node needs 254 to 405 µs to make a machine. Each of the five plugins adds 10 to 44 % to that with an AMD processor, and 34 to 130 % with an Intel one. [The figures](plugins/README.md#what-it-costs).

## Business value for virtax's ecosystem

virtax is built to be built on, usually for a product with many customers. It knows no customers, no limits and no bills itself, so each product has to add them. With plugins they have a place inside the cluster.

| Who | What they gain |
| --- | --- |
| Whoever builds a product on virtax | What a product with many customers needs first is there: limits for each of them (`quota`), sums to bill by (`meter`), guard rails (`guard`, `spread`), and less memory for machines from the same point (`near`). Each is one command, and no service to write, to run and to keep up |
| Whoever has a rule of their own | The rule is a small program, tried in shadow on the running cluster before it counts, and no fork of virtax that has to follow every release |
| Whoever writes plugins for others | One file runs on every cluster that has this host, whatever its processors. The crate and the five plugins are under Apache-2.0, so a plugin is its author's, to give away or to sell |
| virtax | The core stays small, as what differs from customer to customer is a file and no option. Products that are finished sooner come sooner to the day they buy a license. And [Virtax Apps](#what-we-are-working-on-next) could bring their limits and their metering along as plugins |

## Limits and licenses

- **Nobody but its author has reviewed it, and nobody runs it in production yet.** It is made to be run there: what it was put through is above, and [what to do when something is wrong](plugins/OPERATING.md#when-something-is-wrong) is written down. Try a plugin in shadow first, and give yourself more than the hour to go back in.
- **It follows virtax by hand.** A cluster with plugins gets virtax's fixes from here alone, one release after virtax's own.
- **virtax has no roles for the rest.** Only the operator changes plugins, but whoever may use the cluster may write any label, another team's too. A limit stops mistakes and races, and nobody who means to get past it.
- **Only the control plane has plugins:** virtax's ingress, worker, network and storage have none.
- **What is ours:** `plugins/`, all but `plugins/try`, and every change since [virtax v0.1.30](https://github.com/boxd-sh/virtax/commit/ffa62d95155b3dc170f036f0379750c07e4de904). The new crates are under Apache-2.0. The files of virtax changed here keep virtax's own licenses: see [LICENSE](LICENSE).

[plugins/README.md](plugins/README.md) says the rest: what a plugin can and cannot do, what happens when one fails, its limits, and how to write one.

The rest of this page is virtax's own README.

---

![Virtax](.github/assets/virtax-logo-light.png#gh-light-mode-only)
![Virtax](.github/assets/virtax-logo-dark.png#gh-dark-mode-only)

<p align="center">
  Virtax is a source-available, fully integrated, and performance focused virtualization platform, built to be built on.<br>
  Fast microVMs, orchestration across nodes, storage and network management, all under a unified, easy to use API.
</p>

<p align="center">
  <b>Free for individuals, homelabs, non-profits and companies under 25 people and $10M revenue.</b><br>
  Build your product on it. Once it makes you significant money, you buy a license.
</p>

<p align="center">
  <a href="#install"><b>Install</b></a> ·
  <a href="#an-example">Example</a> ·
  <a href="https://docs.virtax.dev">Docs</a> ·
  <a href="#more-examples">SDK examples</a> ·
  <a href="#license">License</a> ·
  <a href="https://discord.gg/ka46ermEUB">Discord</a>
</p>

<br>

## Why

Virtualization workloads are changing. It is no longer about running a few dozen virtual machines with no idea what runs inside them. It is about running the same kind of machine at huge scale: hundreds of thousands of CI jobs, AI sandboxes or game servers. You control what runs inside, and you want to own the compute layer too, usually for a multi-tenant product.

Modern microVM hypervisors such as [Firecracker](https://github.com/firecracker-microvm/firecracker) fit these workloads well. What they lack is the infrastructure around them that traditional virtualization platforms such as [ESXi](https://www.vmware.com/products/cloud-infrastructure/vsphere) provide: orchestration, integrated storage and networking, live migration and backups.

That is why we built Virtax: a general-purpose virtualization platform for microVM workloads. It brings copy-on-write primitives for storage and memory, a clean network abstraction, and orchestration across bare-metal machines.

## What is Virtax?

Virtax is a virtualization platform, purpose-built for running thousands of machines at the same time, all started from a template: sandboxes, AI agents, CI jobs, or whatever you build on top. A template is a snapshot of a running machine, so every new machine starts already booted and set up. Compute, storage and network are one system behind one API. Virtax runs workloads in copy-on-write virtual machines, from microVMs that start straight from an OCI image to full virtual machines with [UEFI boot](https://github.com/cloud-hypervisor/edk2). It combines the speed and efficiency of microVMs with built-in orchestration: live migration, placement and detached storage.

## Overview

The main components of Virtax are a virtual machine monitor (VMM), written in Rust on the Linux Kernel Virtual Machine (KVM), and the platform around it: a control plane that places machines across your servers, storage for disks and memory on shared block storage, an S3 bucket or a Google zonal bucket, a network, and ingress. Virtax has a [zero-compromise](#zero-compromise) design. It does not trade performance for live migration, for placement on any server, or for storage that is detached from compute. Memory and disks are copy-on-write by default (memory through a kernel module of our own), and a machine's state lives in the shared storage, so no machine is tied to the server it runs on. This is what makes a clone of a running machine usable in a fraction of a second, lets a machine hibernate and wake on another server, and lets it move while it runs. Virtax is made to be built on. Everything is one API and four things you make with it: machines, disks, networks and points (snapshots of a running machine). The product, the tenant model and the billing on top are yours.

Virtax is built by [Boxd](https://boxd.sh), from the technology that runs its sandboxes. Its source is public; see [License](#license).

## Zero compromise

Workloads now range from a few long-lived servers to thousands of short-lived machines that start in bursts and run in parallel. **Zero compromise means everything a modern workload needs, in one system**: the virtualization of a modern hypervisor and the orchestration of a full platform.

- **Full virtualization platforms ([ESXi](https://www.vmware.com/products/cloud-infrastructure/vsphere), [Proxmox](https://www.proxmox.com/en/products/proxmox-virtual-environment/overview), [OpenStack](https://www.openstack.org/)).** ESXi became the standard because it is a whole platform: install it on a server and you get virtual machines through an API, with storage and network included. But these platforms were built for a company's long-lived servers. A new VM takes seconds, and a running VM cannot be forked with its memory onto another server.
- **Modern hypervisors ([Firecracker](https://github.com/firecracker-microvm/firecracker), [Cloud Hypervisor](https://github.com/cloud-hypervisor/cloud-hypervisor)).** They made the VM itself fast: it starts in a fraction of a second and can be snapshotted with its memory. But each is one process that runs one VM on one host. Placement, shared storage, the network between hosts and everything else a cluster needs is yours to build.
- **Virtax.** Both in one system: our own modern hypervisor, inside a full platform. Memory and disks are copy-on-write, a machine live-migrates and can be placed on any server, storage is detached from compute, and none of that is paid for in performance. It is optimized for overprovisioning.

## Performance

Measured on build `e446862e` in December 2026, on two workers with AMD EPYC processors, by the test suite in `worker/try/nightly`: a machine made from an OCI image runs its first command 0.69 s after the call, and one started from a point 0.09 s after. Hibernating takes 0.16 s and waking 0.09 s. A live move holds the machine still for 31 ms at the median and 55 ms at p99, over 390 moves under load. An fsync from inside a machine returns in 0.08 ms. [Performance](https://docs.virtax.dev/internals/performance) says how each figure is measured, on what, and what it means.

## The four primitives

Everything on Virtax is made from four components, we like to call the virtax primitives. Understand them and you understand the whole system.

![The four primitives of Virtax: machine, disk, network and point](.github/assets/primitives-light.png#gh-light-mode-only)
![The four primitives of Virtax: machine, disk, network and point](.github/assets/primitives-dark.png#gh-dark-mode-only)

| Primitive | What it is | What you do with it |
|---|---|---|
| **Machine** | A KVM virtual machine on our own VMM in Rust. It starts from an OCI image like a container, or boots its own operating system through UEFI. Its disks live in shared storage, so it is not tied to the server it runs on. | create, start, stop, pause, resume, hibernate, wake, move, resize, plug and unplug devices, capture |
| **Disk** | Block storage that exists on its own and outlives its machine. It is copy-on-write: a copy takes no time and no space until something writes to it. | create (empty, from an OCI image or from a URL), copy, grow, pin to every server, remove |
| **Network** | A private network for a set of machines: they reach each other, and nothing on another network reaches them. eBPF programs on every server enforce it, with no bridges and no VLAN per network. | create, remove; a machine joins through a net, with its own address and egress rules |
| **Point** | A machine at one instant: memory, processors, devices and disks. Taking one copies nothing, because memory is copy-on-write too, through our own kernel module. Machines started from it share its memory, so a clone is usable in 0.27 s. | capture from a machine; start new machines from it on any server; pin it to every server so they start without reading the pool |

Together: capture a machine to snapshot it, start machines from the point to fork it, keep the point as a template, and start from an older point to roll back.

## Install

Install `vx`, the command line, on Linux or macOS:

```sh
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
```

To run Virtax on your own servers, `virtax-install` sets up the whole cluster over SSH from one file that describes it. [Install a cluster](https://docs.virtax.dev/setup/install) walks through it, from what the servers need to the first `vx node list`. A Terraform stack that makes the servers can write that file with the [`virtaxinstall` provider](https://docs.virtax.dev/setup/install/terraform).

## The parts

![How the parts of Virtax fit together: control nodes, workers with their machines, ingress, and the shared storage pool](.github/assets/parts-light.png#gh-light-mode-only)
![How the parts of Virtax fit together: control nodes, workers with their machines, ingress, and the shared storage pool](.github/assets/parts-dark.png#gh-dark-mode-only)

**Control nodes** hold the cluster's state and serve the API. They agree on every change before anything acts on it. With three of them the cluster keeps working while one is down, and with five while two are.

**Workers** run the machines. Each worker has a virtual machine monitor per machine, a storage server that serves the machines' disks from the pool, and a network that gives every machine its addresses.

**Ingress nodes** are where the outside reaches the cluster. They hold the public addresses, and they send what arrives to the right machine: public ports, SSH gateways, and hosts reached by a name in DNS, with certificates the cluster gets and renews.

**The console** is a web page served beside every control node. You sign in with your organization's identity provider and see and change everything the API offers.

**`vx`** is the command line. Every command maps to one operation of the API.

**`virtax-install`** sets up a cluster on your servers over SSH from one file that describes it, and upgrades it one node at a time.

**The SDKs** are a TypeScript library, the npm package `virtax`, a Rust crate, the crate `virtax` on crates.io, and a Python package, `virtax` on PyPI, for programs that make and manage machines.

## An example

Install `vx`, and sign in once. `vx login` shows a code, and you approve it in the console:

```text
$ curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
$ vx login --api https://api.example.com
```

Make a network, and a disk from an image. The command answers at once, and the disk is ready when the image has been fetched and turned into a block device:

```text
$ vx network create --name web
  ID: net_7c1e5a90b2d44f0e8a31
Name: web

$ vx disk from-image docker.io/library/busybox:1.37 --name web-boot
   ID: dsk_0b9f37c2e15a4d6b9e70
 Name: web-boot
 Size: 0 B
State: making

$ vx disk wait dsk_0b9f37c2e15a4d6b9e70
The disk dsk_0b9f37c2e15a4d6b9e70 is ready.
```

Start a machine from the disk, with two processors, 2 GiB of memory and a net on the network. The words after `--` are the command it runs, in place of the image's:

```text
$ vx machine create dsk_0b9f37c2e15a4d6b9e70 --name web-1 --cpus 2 --memory 2G \
    --net eth0=net_7c1e5a90b2d44f0e8a31 -- httpd -f -p 8080
        ID: mch_4e2d81f6a09c4b37d512
      Name: web-1
      Kind: oci
     Phase: stopped → running
    Worker: worker-2
Processors: 2 of at most 2
    Memory: 2 GiB of at most 2 GiB
   Devices: boot  block  dsk_0b9f37c2e15a4d6b9e70
            eth0  net  net_7c1e5a90b2d44f0e8a31  10.64.0.2  out: everything
   Command: httpd -f -p 8080
 Variables: PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
```

The answer comes as soon as the cluster has placed the machine. A moment later its worker has booted it and the command runs, and `vx machine get` shows `Phase: running`. Init gives the machine its name as its host name:

```text
$ vx machine exec mch_4e2d81f6a09c4b37d512 -- hostname
web-1
```

Take a point of it while it runs. The machine is held still for an instant and runs on. The point is ready once its memory and disks are in the pool:

```text
$ vx machine capture mch_4e2d81f6a09c4b37d512 --name web-1-ready
        ID: pnt_a83c0e6d27f14b59c6e2
      Name: web-1-ready
   Machine: mch_4e2d81f6a09c4b37d512
     Ready: no
      Kind: oci
Processors: 2
    Memory: 2 GiB
     Disks: boot  dsk_5d10fa7c93e24c08b1a6

$ vx point wait pnt_a83c0e6d27f14b59c6e2
The point pnt_a83c0e6d27f14b59c6e2 is ready.
```

A machine started from the point needs a boot disk of its own, a copy of the point's. It carries on where `web-1` was, with `httpd` already running, on whichever worker has room:

```text
$ vx disk copy dsk_5d10fa7c93e24c08b1a6 --name web-2-boot
       ID: dsk_e7b2c4198a3f4d60b5c9
     Name: web-2-boot
     Size: 10 GiB
    State: ready
    Image: docker.io/library/busybox:1.37
  Command: sh
Variables: PATH

$ vx machine create dsk_e7b2c4198a3f4d60b5c9 --point pnt_a83c0e6d27f14b59c6e2 --name web-2 \
    --net eth0=net_7c1e5a90b2d44f0e8a31
```

`web-2` gets an address of its own on the network. [Points](https://docs.virtax.dev/concepts/points) says what else a machine from a point keeps and what changes.

## More examples

The SDKs come with short programs for the things people build most:

- [Fork a running machine](sdk/typescript/examples/fork.ts) ([Rust](sdk/rust/examples/fork.rs))
- [A template for every new machine](sdk/typescript/examples/template.ts)
- [Roll back to an earlier point](sdk/typescript/examples/rollback.ts)
- [Hibernate and wake](sdk/typescript/examples/hibernate.ts) ([Rust](sdk/rust/examples/hibernate.rs))
- [Resize, plug in a disk, move to another worker](sdk/typescript/examples/operate.ts) ([Rust](sdk/rust/examples/operate.rs))
- [Reach a machine from the outside](sdk/typescript/examples/ingress.ts) ([Rust](sdk/rust/examples/ingress.rs))
- [A fresh machine with a network and a data disk](sdk/typescript/examples/fresh-machine.ts) ([Rust](sdk/rust/examples/fresh_machine.rs))

## The programs

| Program | Where it runs | Directory |
|---|---|---|
| `virtax-control` | every control node | `control/` |
| `virtax-console` | beside every control node | `console/` |
| `virtax-worker` | every worker, with `virtax-storage` and one `virtax-vmm` per machine | `worker/` |
| `virtax-ingress` | every ingress node | `ingress/` |
| `virtax-init` | inside every oci machine, on virtax's own kernel | `guest/` |
| `vx` | your computer | `cli/` |
| `virtax-install` | your computer | `installer/` |
| `virtax` on npm | your programs | `sdk/typescript/` |
| `virtax` on crates.io | your Rust programs | `sdk/rust/` |
| `virtax` on PyPI | your Python programs | `sdk/python/` |

Every node runs Linux on x86-64 or arm64, and one cluster can have workers of both: a Debian-based distribution such as Ubuntu 24.04 or later or Debian 13, Fedora 43 or later, or RHEL 10 and its rebuilds on a newer kernel than their own 6.12. Workers need KVM and a kernel of 6.17 or later, which DKMS builds virtax's host module for. Every node, and the computer `vx` and `virtax-install` run on, needs the GNU C library 2.34 or later (Ubuntu 22.04, Debian 12 and later); `up` refuses a node with an older one. On 2.34 to 2.38, `virtax-worker`, `virtax-ingress` and `vx` print "weak version \`GLIBC_2.39' not found" when they start: it is harmless, and names a function they use only where the library has it. [Install a cluster](https://docs.virtax.dev/setup/install) says how to set up a cluster from a release. To build everything from this repository on Ubuntu 24.04, run `./setup` once to install what the build needs, then `./check`, which builds every program and runs its tests.

## Documentation

The documentation at [docs.virtax.dev](https://docs.virtax.dev) explains each part in more detail:

- [Overview](https://docs.virtax.dev)
- [Machines](https://docs.virtax.dev/concepts/machines)
- [Disks](https://docs.virtax.dev/concepts/disks)
- [Networks](https://docs.virtax.dev/concepts/networks)
- [Points, hibernation and moving](https://docs.virtax.dev/concepts/points)
- [Reaching machines from the outside](https://docs.virtax.dev/concepts/reaching-machines)
- [Running a cluster](https://docs.virtax.dev/setup/workers)
- [vx](https://docs.virtax.dev/reference/vx), the [TypeScript SDK](https://docs.virtax.dev/reference/typescript-sdk) and the [Python SDK](https://docs.virtax.dev/reference/python-sdk)
- [Install a cluster](https://docs.virtax.dev/setup/install)
- [Monitoring](https://docs.virtax.dev/setup/monitoring)
- [How it works inside](https://docs.virtax.dev/internals/cluster-state)

## What we are working on next

**Making Virtax easier to self-host**

- Installer support for cloud providers, starting with GCP and AWS
- More storage integrations: our own simple distributed block storage with RDMA support (source coming soon)
- IPv6 for machines
- More host distributions: Secure Boot, and kernels built with clang

**Making Virtax easier to extend**

- Simpler configuration for custom Linux kernels and inits on OCI machines
- More examples of how the SDK and the host and guest services work
- More integration points: eBPF programs, plugins for placement, custom API endpoints, metering, and many other places
- Virtax Apps: install them in a cluster and let your team use higher abstractions on top of the same compute layer, such as managed databases, managed Kubernetes and AI sandboxes

**Making Virtax safer**

- Hardening: a sandbox around each machine's VMM and an identity for every node
- RBAC and identity management

**Making Virtax run on more hardware**

- GPU virtualization with live migration support

**Making Virtax faster**

- Performance work is always ongoing: faster wakes and moves, and larger clusters

**Making Virtax available to everyone**

- Windows support for the `vx` CLI

## Community

Questions, ideas, or something you built on Virtax: join us in #virtax on the [boxd Discord](https://discord.gg/ka46ermEUB). Bugs and feature requests go to [GitHub issues](https://github.com/boxd-sh/virtax/issues).

## License

**Build on Virtax.** Use it for anything: at home, for research, at a non-profit, or as the base of your own product. It is free until you make significant money with it, meaning your company has 25 or more people or $10M or more in revenue. Then you buy a commercial license, and that pays for the work on Virtax.

**Your code is yours.** What you build against the SDKs, CLI and API is yours, under any license you choose. The SDKs, CLI and API themselves are open source (Apache-2.0).

### Can I...

<table>
  <tr><td>run it at home, in a homelab or for research?</td><td>Yes</td></tr>
  <tr><td>run it at a non-profit, school or government institution?</td><td>Yes</td></tr>
  <tr><td>run it in production at a company under 25 people and $10M revenue?</td><td>Yes</td></tr>
  <tr><td>build and sell my own product on top of it?</td><td>Yes. Your code is yours.</td></tr>
  <tr><td>try it out at a larger company?</td><td>Yes, for 30 days, not in production</td></tr>
  <tr><td>run it at a larger company, also for internal use?</td><td>With a <a href="https://virtax.dev/register">commercial license</a></td></tr>
  <tr><td>fork it and change it?</td><td>Yes. The fork keeps this license.</td></tr>
</table>

People and revenue count for your whole group of companies together, and people include employees and contractors.

### Our commitments

- Your cluster runs without a license key, and never stops for lack of one.
- Once a release is out, its license stays, as long as you keep to its terms. A license change only applies to later releases.
- License changes are announced at least 6 months in advance.
- If your company grows past 25 people or $10M revenue, you have 6 months to get a commercial license.
- If Boxd publishes no new release, or sells no commercial license, for 9 months in a row, the core of the last release also becomes Apache-2.0. The kernel modules and eBPF programs stay GPL-2.0-only.

### The licenses in detail

- **SDKs, CLI and APIs:** [Apache-2.0](LICENSES/Apache-2.0.txt), open source.
- **Virtax core:** source-available under the [PolyForm Noncommercial License 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0), with the [Virtax Small Company Exception](LICENSES/LicenseRef-Virtax-Small-Company-Exception.md).
- **Kernel modules and eBPF programs:** [GPL-2.0-only](LICENSES/GPL-2.0-only.txt).

This is a summary. The license texts in [LICENSES](LICENSES/) are what apply, and [LICENSE](LICENSE) says which part of the repository is under which.

