"""What the tests share: the cluster that plugins/lab/up made, vx, and how a
test says what it found.

LAB is the folder `up` was given, and MODULES where the plugins are,
when they are not where cargo puts them.
"""

import json
import os
import pathlib
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

LAB = pathlib.Path(os.environ.get("LAB") or sys.exit("LAB is not set: it is the folder plugins/lab/up made")).resolve()
PLUGINS = pathlib.Path(__file__).resolve().parent.parent
# This build's release, and the one of virtax's own that it is made of.
VERSION = (PLUGINS / "release/version").read_text().strip()
OFFICIAL = VERSION.split("-")[0]
MODULES = pathlib.Path(os.environ.get("MODULES", PLUGINS / "modules/target/wasm32v1-none/release"))
# What machines are made of: the same image from one registry or the other.
IMAGES = ("docker.io/library/busybox:1.37", "public.ecr.aws/docker/library/busybox:1.37")

NODES = dict(line.split() for line in (LAB / "nodes").read_text().splitlines())
CONTROLS = [name for name in NODES if name.startswith("ctl-")]
WORKERS = [name for name in NODES if name.startswith("worker-")]
# What a machine runs and has, when a test asks for nothing else.
SMALL = ("--cpus", 1, "--memory", "256M")
IDLE = ("--", "sleep", "infinity")
# The machines that did not come to run, for `slow`.
NAMED, STUCK = LAB / "stuck.json", threading.RLock()


class Refused(Exception):
    """A call of vx that failed. `kind` is vx's word for it, such as forbidden,
    exhausted or unavailable, and `why` what it says besides the reason."""

    def __init__(self, said):
        super().__init__(said.get("reason") or str(said))
        self.kind = said.get("failure", "")
        self.why = said.get("why") or ""


def surroundings(at):
    key = (LAB / ".virtax-state/api-key").read_text().strip()
    return {**os.environ, "VIRTAX_API": NODES[at], "VIRTAX_API_KEY": key}


def vx(*words, at=CONTROLS[0], seconds=180):
    """What vx answers through the control node `at`."""
    call = [LAB / "bin/vx", "--json", *map(str, words)]
    try:
        done = subprocess.run(call, env=surroundings(at), capture_output=True, text=True, timeout=seconds)
    except subprocess.TimeoutExpired:
        raise Refused({"failure": "late", "reason": f"no answer in {seconds} s: vx {' '.join(call[2:])}"}) from None
    if done.returncode == 0:
        return json.loads(done.stdout) if done.stdout.strip() else {}
    last = (done.stderr.strip() or f"vx ended with {done.returncode}").splitlines()[-1]
    raise Refused(json.loads(last) if last.startswith("{") else {"reason": last})


def inside(machine, *command, seconds=0):
    """What a command prints that is run in a machine, or None when it fails.
    With `seconds` it is run again and again for that long until it does not,
    and when that helped, it is said what had kept it, and for how long."""
    call = [LAB / "bin/vx", "machine", "exec", machine, "--no-terminal", "--", *command]
    began, why = time.monotonic(), None
    while True:
        done = subprocess.run(call, env=surroundings(CONTROLS[0]), stdin=subprocess.DEVNULL, capture_output=True, text=True)
        late = time.monotonic() - began
        if done.returncode == 0:
            if why is not None:
                say(f"  {machine} answered after {late:.1f} s. Before that: {why}")
            return done.stdout.strip()
        why = why or " ".join((done.stderr or done.stdout).split()) or f"vx ended with {done.returncode}"
        if late > seconds:
            if seconds:
                say(f"  {machine} did not answer in {late:.0f} s: {why}")
            return None
        time.sleep(0.5)


def ssh(node, command, input=b""):
    """What a command prints that is run on a node, with that at its input."""
    call = [LAB / "bin/ssh", NODES[node], command]
    return subprocess.run(call, input=input, capture_output=True, check=True, timeout=120).stdout


def installs(installer, cluster, *more, does=("up",), seconds=1500):
    """Runs an installer on a cluster file, as an operator does. Gives how it
    ended, and what it said."""
    path = f"{LAB / 'bin'}:{os.environ['PATH']}"
    done = subprocess.run(
        [installer, *does, cluster, *map(str, more)],
        env={**os.environ, "PATH": path},
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=seconds,
    )
    return done.returncode, re.sub(r"\x1b\[[0-9;]*m", "", done.stdout)


def rules():
    """The rules that the cluster applies its changes by."""
    return vx("cluster", "version")["rules"]


def kept():
    """Whether every node keeps the same state, once each has what is agreed:
    the program of each is stopped for a moment, what it keeps is copied, and
    the copies are held against each other, row by row. Gives for each node
    what its copy says of itself, and which differ from the first one's. No
    machine may run then: a worker is not stopped as it is for an upgrade."""
    programs = {name: "virtax-control" if name in CONTROLS else "virtax-worker" for name in NODES}

    def copied(name):
        program = programs[name]
        keeps = "/var/lib/virtax/control" if name in CONTROLS else "/var/lib/virtax/worker"
        packed = ssh(
            name,
            f"sudo systemctl stop {program}; sudo tar -C {keeps} -cf - state.rows; "
            f"sudo systemctl reset-failed {program}; sudo systemctl start {program}",
        )
        with tempfile.TemporaryDirectory() as into:
            subprocess.run(["tar", "-C", into, "-xf", "-"], input=packed, check=True)
            done = subprocess.run([LAB / "bin/kept_state", into, LAB / f"{name}.state"], capture_output=True, text=True)
        return json.loads(done.stdout) if done.returncode == 0 else {"applied": None, "why": done.stderr.strip()}

    for _ in range(10):
        said = dict(zip(NODES, at_once(list(NODES), copied), strict=True))
        until("the cluster answers again", leader)
        # Those that were stopped a little later may have a change more.
        if len({one["applied"] for one in said.values()}) == 1 and all(one["applied"] for one in said.values()):
            break
        time.sleep(5)
    first, *others = NODES
    differ = [
        name
        for name in others
        if subprocess.run([LAB / "bin/same", LAB / f"{first}.state", LAB / f"{name}.state"], capture_output=True).returncode
    ]
    return said, differ


def at_once(things, do):
    """What `do` gives for each of the things, all begun at the same moment.
    A Refused is an answer like any other."""
    begin = threading.Barrier(len(things))

    def one(thing):
        begin.wait()
        try:
            return do(thing)
        except Refused as refused:
            return refused

    with ThreadPoolExecutor(len(things)) as pool:
        return list(pool.map(one, things))


def until(what, holds, seconds=120, but=lambda: ""):
    """Looks again and again until `holds` gives something, and gives that.
    When it takes too long the test ends, with what `but` says there is."""
    end = time.monotonic() + seconds
    while True:
        found = holds()
        if found:
            return found
        if time.monotonic() > end:
            say(f"FAIL: after {seconds} s still not: {what} {but()}")
            stuck()
            sys.exit(1)
        time.sleep(0.2)


def leader(asked=CONTROLS):
    """The control node that leads, as one of those asked knows it."""
    for at in asked:
        # vx goes on to say who leads next, so its first line is all of it.
        call = [LAB / "bin/vx", "--json", "cluster", "leader"]
        with subprocess.Popen(call, env=surroundings(at), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as asking:
            late = threading.Timer(5, asking.kill)
            late.start()
            said = asking.stdout.readline()
            late.cancel()
            asking.kill()
        if said:
            return json.loads(said)["leader"]["name"]
    return None


def image():
    """The disk that every machine's is a copy of."""
    kept = [disk["id"] for disk in vx("disk", "list", "--name", "lab-image")["disks"] if disk["ready"]]
    if kept:
        return kept[0]
    for name in IMAGES:
        disk = vx("disk", "from-image", name, "--name", "lab-image")["id"]
        try:
            vx("disk", "wait", disk)
            return disk
        except Refused as refused:
            say(f"no disk from {name}: {refused}")
            vx("disk", "remove", disk)
    sys.exit("FAIL: there is no image to make machines of")


def disks(count, of=None):
    """That many disks, each for one machine to start from: copies of this one,
    or of the image's."""
    of = of or image()
    with ThreadPoolExecutor(8) as pool:
        return list(pool.map(lambda _: vx("disk", "copy", of)["id"], range(count)))


def machines(*of, at=CONTROLS[0]):
    return vx("machine", "list", *of, at=at)["machines"]


def remove(machine):
    """Ends a machine and removes it with its disks, whichever node answers."""
    def gone():
        for at in CONTROLS:
            try:
                vx("machine", "stop", machine, "--force", "--wait", at=at)
                vx("machine", "remove", machine, "--disks", "all", at=at)
                return True
            except Refused as refused:
                if refused.kind == "missing":
                    return True
        return False

    # Many may be starting still, and a worker does few things at a time.
    until(f"{machine} is removed", gone, seconds=300, but=lambda: vx("machine", "get", machine))


def booted(*words):
    """A machine with these words of `vx machine create` that boots from the
    image, once it runs. Two virtual machines deep one hangs now and then
    before it has started, though most are up in ten seconds. That is no word
    on what a test is about: it says so, and what the machine wrote to its
    serial port last, and goes on with another."""
    for more in (2, 1, 0):
        machine = vx("machine", "create", disks(1)[0], *words)["id"]
        with tempfile.TemporaryFile() as wrote:
            # The port is there once the worker has started the machine.
            listen = 'until "$0" machine console "$1" </dev/null 2>/dev/null; do sleep 0.1; done'
            port = subprocess.Popen(
                ["sh", "-c", listen, LAB / "bin/vx", machine], env=surroundings(CONTROLS[0]), stdout=wrote, start_new_session=True
            )
            try:
                vx("machine", "wait", machine, "running", seconds=90)
                return machine
            except Refused as refused:
                if refused.kind != "late" or not more:
                    raise
            finally:
                os.killpg(port.pid, signal.SIGKILL)
                port.wait()
            wrote.seek(0)
            last = re.sub(r"\x1b\[[0-9;]*m|[^\n -~]", "", wrote.read().decode(errors="replace")).splitlines()[-12:]
        with STUCK:
            stuck(machine)
            say("It hung, and another takes its place. What it wrote last to its serial port:", *(f"  {line}" for line in last))
        remove(machine)


def point_of(machine):
    """A point of a machine, and the disk to copy for one that starts from it.
    The machine itself is gone then."""
    taken = vx("machine", "capture", machine)["id"]
    vx("point", "wait", taken)
    remove(machine)
    [boot] = [disk["disk"] for disk in vx("point", "get", taken)["disks"] if disk["name"] == "boot"]
    return taken, boot


def events_of(machine):
    """What the events of the cluster say of a machine. vx goes on to follow
    them, so it is stopped when it had the time to say what there is."""
    call = [LAB / "bin/vx", "--json", "cluster", "events", "--after", "0", "--machine", machine]
    try:
        said = subprocess.run(call, env=surroundings(CONTROLS[0]), capture_output=True, timeout=2).stdout
    except subprocess.TimeoutExpired as stopped:
        said = stopped.stdout or b""
    return [json.loads(line) for line in said.splitlines() if line.startswith(b"{")]


def stuck(*late):
    """Says what the cluster knows of these machines, or of each that is to run
    and does not. A test that ends before its time says so: the machines are
    gone soon after, and `slow` finds what the nodes wrote of them."""
    late = late or [one["id"] for one in machines() if one["wanted"] == "running" and one["phase"] != "running"]
    with STUCK:
        before = json.loads(NAMED.read_text()) if NAMED.exists() else []
        NAMED.write_text(json.dumps(list(dict.fromkeys([*before, *late]))) + "\n")
        for machine in late:
            say("", f"{machine} is to run and does not:", json.dumps(vx("machine", "get", machine)))
            say(*(json.dumps(event) for event in events_of(machine)))


def before_its_time(kind, error, trace):
    sys.__excepthook__(kind, error, trace)
    try:
        stuck()
    except Refused as refused:
        say(f"what does not run is not known: {refused}")


sys.excepthook = before_its_time


def clear():
    """Removes every machine."""
    with ThreadPoolExecutor(16) as pool:
        list(pool.map(remove, [machine["id"] for machine in machines()]))


def plugins():
    return {plugin["name"] for plugin in vx("plugin", "list")["plugins"]}


def bare():
    """Removes every machine and every plugin, whichever test left it there.
    What is seen next is virtax by itself."""
    clear()
    for plugin in plugins():
        vx("plugin", "remove", plugin)


def install(plugin, *settings):
    """Installs a plugin, in place of the one there may be of an
    earlier try."""
    if plugin in plugins():
        vx("plugin", "remove", plugin)
    more = [word for setting in settings for word in ("--set", setting)]
    vx("plugin", "install", "--file", MODULES / f"{plugin}.wasm", *more)


def say(*lines):
    print(*lines, sep="\n", flush=True)


class Typed:
    """What a test says that types commands as a person would: it is the test's
    page, too."""

    def __init__(self):
        self.lines = []

    def told(self, *lines):
        say(*lines)
        self.lines.extend(lines)

    def typed(self, *words):
        """Says a command of vx and runs it, where the plugins are. Gives how it
        ended, and the lines it printed."""
        words = list(map(str, words))
        self.told(f"  $ vx {shlex.join(words)}")
        done = subprocess.run(
            [LAB / "bin/vx", *words],
            cwd=MODULES,
            env=surroundings(CONTROLS[0]),
            capture_output=True,
            text=True,
            timeout=180,
        )
        return done.returncode, (done.stdout + done.stderr).rstrip().splitlines()

    def whole(self):
        return "\n".join(["```", *self.lines, "```"])


def table(head, *rows):
    """Says a table, and gives it as one of a page."""
    rows = [[str(cell) for cell in row] for row in rows]
    wide = [max(map(len, column)) for column in zip(head, *rows, strict=True)]
    for row in (head, *rows):
        say("  " + "   ".join(cell.ljust(width) for cell, width in zip(row, wide, strict=True)).rstrip())
    return "\n".join("| " + " | ".join(row) + " |" for row in (head, ["---"] * len(head), *rows))


def ends(test, holds, found, page):
    """Ends a test with whether what it is about holds, in a sentence. A run
    on GitHub shows the sentence and the page on its own page, too."""
    word = "PASS" if holds else "FAIL"
    say("", f"{word}: {found}")
    result = {"test": test, "holds": bool(holds), "found": found, "page": page}
    (LAB / f"{test}.json").write_text(json.dumps(result) + "\n")
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as to:
            to.write(f"### {test}: {word}\n\n{found}\n\n{page}\n\n")
        told = f"{found}\n\n{page}".replace("%", "%25").replace("\n", "%0A")
        say(f"::{'notice' if holds else 'error'} title={test}::{told}")
    sys.exit(not holds)
