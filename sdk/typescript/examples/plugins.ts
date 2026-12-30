import { failed, MiB, type Client, type Machine, type OciImage, type Plugin, type PluginRow } from "virtax";

/** Says how many machines each team may have. `quota` is the plugin plugins/examples/quota, which is installed when the cluster does not have it yet. */
export async function limitTeams(client: Client, quota: Uint8Array, machines: Readonly<Record<string, number>>): Promise<Plugin> {
  const limits = Object.fromEntries(Object.entries(machines).map(([team, most]) => [`team.${team}.machines`, String(most)]));
  const [installed] = await client.plugin.list({ name: "quota" });
  return installed ? client.plugin.configure(installed, { set: limits }) : client.plugin.install({ module: quota, config: limits });
}

/** Asks for a small machine of each image for the team, all at once: the machines it got, and the plugin's words where it had enough. */
export async function machinesFor(client: Client, team: string, images: readonly OciImage[]): Promise<{ machines: Machine[]; refused: string[] }> {
  const refused: string[] = [];
  const asked = images.map(async (from) => {
    try {
      return await client.machine.create({ from, labels: { team }, memory: MiB(256), command: ["sleep", "infinity"] });
    } catch (error) {
      if (!failed(error, "forbidden") || error.failure.code !== "plugin-refused") throw error;
      refused.push(error.failure.why);
      return undefined;
    }
  });
  const machines = (await Promise.all(asked)).filter((machine) => machine !== undefined);
  return { machines, refused };
}

/** What each team has and may have, as the plugin answers it. */
export function usage(client: Client): Promise<PluginRow[]> {
  return client.plugin.call("quota", "usage");
}
