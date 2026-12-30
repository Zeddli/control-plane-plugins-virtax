import { readFileSync } from "node:fs";
import type { DiskId, Machine } from "virtax";
import { limitTeams, machinesFor, usage } from "../examples/plugins.js";
import { api, describeFailure, reach, shown } from "./reach.js";

// The plugin quota through this SDK, on a real cluster: a limit, more machines asked for at once than it lets stand, a
// higher limit, and the plugin in shadow, off, on and gone. The machines go at the end. Until then no machine without
// a team can be made on the cluster, which is the plugin's to refuse, too.
const [module, copied] = process.argv.slice(2);
if (module === undefined) {
  console.error("usage: try/plugins QUOTA.wasm [DISK]\n  DISK  is copied for each machine, in place of an image from a registry");
  process.exit(2);
}
const target = api();
console.log(`plugins: ${shown(target)}, ${target.key === undefined ? "no API key" : "with an API key"}`);
const client = await reach(target);
const team = "typescript";
const made: Machine[] = [];
let failures = 0;

function holds(what: string, does: boolean): void {
  if (!does) failures += 1;
  console.log(`${does ? "ok   " : "fail "} ${what}`);
}

async function ask(count: number): Promise<{ got: number; refused: string[] }> {
  const image = async () => (copied === undefined ? client.image.oci("docker.io/library/busybox:1.37") : client.image.oci(await client.disk.copy(copied as DiskId)));
  const { machines, refused } = await machinesFor(client, team, await Promise.all(Array.from({ length: count }, image)));
  made.push(...machines);
  return { got: machines.length, refused };
}

const quota = readFileSync(module);
const had = await client.plugin.list({ name: "quota" });
try {
  const plugin = await limitTeams(client, quota, { [team]: 3 });
  holds(`plugin.install: ${plugin.name} ${plugin.version}, asked at ${plugin.hooks.join(", ")}`, plugin.mode === "on" && plugin.config[`team.${team}.machines`] === "3");

  const first = await ask(10);
  holds(`10 machines asked for at once, with a limit of 3: ${first.got} made, ${first.refused.length} refused`, first.got === 3 && first.refused.length === 7);
  console.log(`        ${first.refused[0] ?? "nobody was refused"}`);

  const [mine] = (await usage(client)).filter((row) => row["team"] === team);
  holds(`plugin.call: ${JSON.stringify(mine)}`, mine?.["machines"] === "3" && mine["most_machines"] === "3");

  await limitTeams(client, quota, { [team]: 4 });
  const second = await ask(2);
  holds(`plugin.configure, to 4: 1 of 2 more is made, and ${second.refused.length} refused`, second.got === 1 && second.refused.length === 1);

  await client.plugin.shadow("quota");
  const third = await ask(1);
  // Another control node than the one that made the machine may answer this, and hear of it a moment later.
  let noted = (await client.plugin.get("quota")).shadow;
  for (let tries = 0; tries < 50 && noted?.refused === 0; tries += 1) {
    await new Promise((later) => setTimeout(later, 100));
    noted = (await client.plugin.get("quota")).shadow;
  }
  holds(`plugin.shadow: one more is made, and it notes ${JSON.stringify(noted?.why)}`, third.got === 1 && noted?.refused === 1);

  await client.plugin.disable("quota");
  const fourth = await ask(1);
  holds("plugin.disable: one more is made", fourth.got === 1);
  const again = await client.plugin.enable("quota");
  const fifth = await ask(1);
  holds("plugin.enable: the next one is refused", again.mode === "on" && fifth.got === 0);

  const missing = await client.plugin.call("quota", "nothing").catch(describeFailure);
  holds(`a call it does not have: ${String(missing)}`, String(missing).includes("no-such-plugin-call"));
} catch (error) {
  holds(describeFailure(error), false);
} finally {
  const gone = async (machine: Machine) => {
    await client.machine.stop(machine, { force: true, wait: true });
    await client.machine.remove(machine, { disks: "all" });
  };
  await Promise.all(made.map(gone));
  // One that was there before stays, with this team's limit.
  if (had.length === 0) await client.plugin.remove("quota");
  holds(`plugin.remove: ${(await client.plugin.list({ name: "quota" })).length} left`, (await client.plugin.list({ name: "quota" })).length === had.length);
  await client.close();
}
process.exit(failures === 0 ? 0 : 1);
