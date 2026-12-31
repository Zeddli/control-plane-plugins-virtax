import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, failed, id, VirtaxError, type Client, type Plugin } from "virtax";
import { limitTeams, machinesFor, usage } from "../examples/plugins.js";
import { control, type Control } from "../src/testing/control.js";
import { Failed, type Handlers } from "../src/testing/fake.js";

let cluster: Control;
let client: Client;

const at = (iso: string) => ({ seconds: Date.parse(iso) / 1000, nanos: 0 });

/** A plugin as control sends it. */
const seen = {
  id: "plg_1",
  layer: "control",
  enabled: true,
  config: { "team.blue.machines": "10" },
  described: { name: "quota", labels: { labels: { of: "ops" } }, tags: { tags: ["limits"] } },
  version: "0.1.0",
  digest: "ab".repeat(32),
  hooks: ["init", "admit", "event", "call"],
  health: [
    { hook: "event", failures: 16, set_aside: true, last: "it ran out of fuel", missed: 2 ** 40, missed_since: at("2026-12-30T12:00:00Z") },
    { hook: "admit", failures: 0, missed: 0 },
  ],
  installed: at("2026-12-29T08:00:00Z"),
  about: "Refuses what is over a team's limits.",
  rows: 3,
  row_bytes: 2 ** 33,
  calls: [{ name: "usage", about: "What each team has" }, { name: "forget", command: true, about: "Deletes days" }],
};
const quota: Plugin = {
  id: "plg_1",
  name: "quota",
  labels: { of: "ops" },
  tags: ["limits"],
  layer: "control",
  mode: "on",
  config: { "team.blue.machines": "10" },
  version: "0.1.0",
  about: "Refuses what is over a team's limits.",
  digest: "ab".repeat(32),
  hooks: ["init", "admit", "event", "call"],
  calls: [
    { name: "usage", command: false, about: "What each team has" },
    { name: "forget", command: true, about: "Deletes days" },
  ],
  health: [
    { hook: "event", failures: 16, setAside: true, last: "it ran out of fuel", missed: 2 ** 40, missedSince: new Date("2026-12-30T12:00:00Z") },
    { hook: "admit", failures: 0, setAside: false, missed: 0 },
  ],
  rows: 3,
  rowBytes: 2 ** 33,
  installed: new Date("2026-12-29T08:00:00Z"),
};
const bare = { id: "plg_2", layer: "control", described: { name: "near" }, installed: at("2026-12-29T08:00:00Z") };

const answers: Handlers = {
  ...Object.fromEntries(["Install", "Get", "Update", "Upgrade", "Configure", "Enable", "Shadow", "Disable"].map((call) => [`Plugin.${call}`, () => seen])),
  "Plugin.List": () => ({ plugins: [seen, bare] }),
  "Plugin.Remove": () => ({ removed: "plg_1" }),
  "Plugin.Call": () => ({
    rows: [
      { values: [{ name: "team", value: "blue" }, { name: "machines", value: "2" }, { name: "most_machines", value: "" }] },
      { values: [{ name: "team", value: "green" }] },
    ],
  }),
};

beforeEach(async () => {
  cluster = await control({ handlers: { ...answers } });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

/** What control was last asked for of plugins. */
function asked(): [string, Record<string, unknown>] {
  const call = cluster.server.calls.filter(({ method }) => method.startsWith("Plugin.")).at(-1)!;
  return [call.method, call.request as Record<string, unknown>];
}

test("a plugin reads as the cluster has it, and what it does not have is not there", async () => {
  const [first, second] = await client.plugin.list();
  expect(first).toEqual(quota);
  expect(Object.keys(first!.health[1]!)).toEqual(["hook", "failures", "setAside", "missed"]);
  expect(second).toEqual({
    id: "plg_2",
    name: "near",
    layer: "control",
    mode: "off",
    config: {},
    version: "",
    about: "",
    digest: "",
    hooks: [],
    calls: [],
    health: [],
    rows: 0,
    rowBytes: 0,
    installed: new Date("2026-12-29T08:00:00Z"),
  });
  expect("labels" in second!).toBe(false);
  expect("tags" in second!).toBe(false);
});

test("a module is installed as it is, on unless it is to be off, under its own name unless it is given one", async () => {
  const module = Uint8Array.from({ length: 300_000 }, (_, at) => at % 251);
  expect(await client.plugin.install({ module })).toEqual(quota);
  const [method, plain] = asked();
  expect(method).toBe("Plugin.Install");
  expect(plain).toMatchObject({ layer: "control", mode: "MODE_ON", config: {} });
  expect(Buffer.from(plain["module"] as Uint8Array).equals(module)).toBe(true);
  expect((plain["described"] as Record<string, unknown>)["name"]).toBeUndefined();

  await client.plugin.install({ module, config: { "team.blue.machines": "10" }, mode: "off", name: "limits", labels: { of: "ops" }, tags: ["a", "b"] });
  expect(asked()[1]).toMatchObject({
    mode: "MODE_OFF",
    config: { "team.blue.machines": "10" },
    described: { name: "limits", labels: { labels: { of: "ops" } }, tags: { tags: ["a", "b"] } },
  });
});

test("a plugin is meant by itself, by its id and by its name, in every call about one", async () => {
  const module = new Uint8Array([0, 97, 115, 109]);
  const calls: [string, (plugin: Plugin | string) => Promise<unknown>, object][] = [
    ["Get", (plugin) => client.plugin.get(plugin), {}],
    ["Update", (plugin) => client.plugin.update(plugin, { name: "limits", tags: [] }), { described: { name: "limits", tags: { tags: [] } } }],
    ["Configure", (plugin) => client.plugin.configure(plugin, { set: { a: "1" }, unset: ["b", "c"] }), { config: { a: "1" }, unset: ["b", "c"] }],
    ["Upgrade", (plugin) => client.plugin.upgrade(plugin, module), { module: Buffer.from(module) }],
    ["Enable", (plugin) => client.plugin.enable(plugin), {}],
    ["Shadow", (plugin) => client.plugin.shadow(plugin), {}],
    ["Disable", (plugin) => client.plugin.disable(plugin), {}],
    ["Remove", (plugin) => client.plugin.remove(plugin), {}],
    ["Call", (plugin) => client.plugin.call(plugin, "usage"), { call: "usage", args: [] }],
  ];
  for (const [name, call, request] of calls) {
    for (const [given, sent] of [[quota, "plg_1"], [id.plugin("plg_1"), "plg_1"], ["quota", "quota"]] as const) {
      const answer = await call(given);
      const [method, got] = asked();
      expect(method).toBe(`Plugin.${name}`);
      expect(got).toMatchObject({ plugin: sent, ...request });
      if (name === "Remove") expect(answer).toBeUndefined();
      else if (name !== "Call") expect(answer).toEqual(quota);
    }
  }
});

test("a plugin in shadow says what it would have made different, and since when", async () => {
  const why = "the plugin quota refused it: team blue would have 12 machines, and may have 10";
  const { enabled: _, ...off } = seen;
  const noted = [
    { since: at("2026-12-30T13:00:00Z"), refused: 2 ** 33, why, elsewhere: 5 },
    { since: at("2026-12-30T13:00:00Z") },
  ];
  await client.close();
  await cluster.close();
  cluster = await control({ handlers: { ...answers, "Plugin.Install": () => ({ ...off, shadow: noted[0] }), "Plugin.Shadow": () => ({ ...off, shadow: noted[1] }) } });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });

  const { mode: _on, ...same } = quota;
  const tried = await client.plugin.install({ module: new Uint8Array([0]), mode: "shadow" });
  expect(asked()[1]).toMatchObject({ mode: "MODE_SHADOW" });
  expect(tried).toEqual({ ...same, mode: "shadow", shadow: { since: new Date("2026-12-30T13:00:00Z"), refused: 2 ** 33, why, elsewhere: 5 } });
  const anew = await client.plugin.shadow("quota");
  expect(anew.shadow).toEqual({ since: new Date("2026-12-30T13:00:00Z"), refused: 0, elsewhere: 0 });
  expect("why" in anew.shadow!).toBe(false);
  expect("shadow" in (await client.plugin.enable("quota"))).toBe(false);
});

test("only what is given of the settings is changed, and a list is narrowed by what describes a plugin", async () => {
  await client.plugin.configure("quota", { set: { a: "1" } });
  expect(asked()[1]).toMatchObject({ config: { a: "1" }, unset: [] });
  await client.plugin.configure("quota", { unset: ["a"] });
  expect(asked()[1]).toMatchObject({ config: {}, unset: ["a"] });
  await client.plugin.list({ name: "quota", labels: { of: "ops" }, tags: ["limits"] });
  expect(asked()[1]).toMatchObject({ matching: { name: "quota", labels: { of: "ops" }, tags: ["limits"] } });
});

test("a call takes its arguments by name, and answers its rows with their texts by name, in the plugin's order", async () => {
  const rows = await client.plugin.call("meter", "usage", { from: "2026-12-30", exact: "yes" });
  expect(asked()[1]).toMatchObject({ plugin: "meter", call: "usage", args: [{ name: "from", value: "2026-12-30" }, { name: "exact", value: "yes" }] });
  expect(rows).toEqual([{ team: "blue", machines: "2", most_machines: "" }, { team: "green" }]);
  expect(Object.keys(rows[0]!)).toEqual(["team", "machines", "most_machines"]);
});

test("a plugin has an id of its own kind", () => {
  expect(id.kind("plg_1")).toBe("plugin");
  expect(id.plugin("plg_1")).toBe("plg_1");
  expect(() => id.plugin("mch_1")).toThrow(VirtaxError);
});

test("a machine a plugin refuses is forbidden, with the plugin's name and its words, and settings it refuses are invalid", async () => {
  const words = "team blue would have 11 machines, and may have 10";
  const refusing = (cls: "forbidden" | "invalid", why: string) => () => {
    throw new Failed(cls, `the plugin quota refused it: ${why}`, { plugin: "quota", why, failed: false }, "virtax.cluster.PluginRefused");
  };
  await client.close();
  await cluster.close();
  cluster = await control({ handlers: { "Machine.Create": refusing("forbidden", words), "Plugin.Configure": refusing("invalid", "ten is not a number") } });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });

  const machine = await client.machine.create({ from: await client.image.oci("docker.io/library/alpine:3"), labels: { team: "blue" } }).catch((error: unknown) => error);
  expect(failed(machine, "forbidden")).toBe(true);
  expect((machine as VirtaxError).failure).toEqual({
    class: "forbidden",
    code: "plugin-refused",
    plugin: "quota",
    why: words,
    failed: false,
    message: `the plugin quota refused it: ${words}`,
  });
  const settings = await client.plugin.configure("quota", { set: { "team.blue.machines": "ten" } }).catch((error: unknown) => error);
  expect(failed(settings, "invalid") && settings.failure.code).toBe("plugin-refused");
});

test("a cluster whose nodes do not all have plugins says what it waits for", async () => {
  await client.close();
  await cluster.close();
  cluster = await control({
    handlers: {
      "Plugin.Install": () => {
        throw new Failed("unavailable", "the cluster's nodes do not all run a build that can do this yet", { needs: 1013, agreed: 15, waits_for: ["ctl-2"] }, "virtax.control.machine.RulesNotAgreed");
      },
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const refused = await client.plugin.install({ module: new Uint8Array([0]) }).catch((error: unknown) => error);
  expect((refused as VirtaxError).failure).toEqual({
    class: "unavailable",
    code: "rules-not-agreed",
    needs: 1013,
    agreed: 15,
    waitsFor: ["ctl-2"],
    message: "the cluster's nodes do not all run a build that can do this yet",
  });
});

test("the example installs quota or changes its limits, tells a refusal of the plugin from any other failure, and shows what each team has", async () => {
  const module = new Uint8Array([0, 97, 115, 109]);
  await limitTeams(client, module, { blue: 20, green: 5 });
  expect(asked()).toEqual(["Plugin.Configure", expect.objectContaining({ plugin: "plg_1", config: { "team.blue.machines": "20", "team.green.machines": "5" } })]);
  expect((await usage(client)).map((row) => row["team"])).toEqual(["blue", "green"]);
  await client.close();
  await cluster.close();

  const refusals = [new Failed("forbidden", "the plugin quota refused it: enough", { plugin: "quota", why: "enough" }, "virtax.cluster.PluginRefused"), new Failed("exhausted", "no worker has room for the machine")];
  cluster = await control({
    handlers: {
      ...answers,
      "Plugin.List": () => ({ plugins: [] }),
      "Machine.Create": () => {
        throw refusals[0];
      },
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  await limitTeams(client, module, { blue: 20 });
  expect(asked()).toEqual(["Plugin.Install", expect.objectContaining({ config: { "team.blue.machines": "20" }, mode: "MODE_ON" })]);
  const images = [await client.image.oci("docker.io/library/alpine:3"), await client.image.oci("docker.io/library/alpine:3")];
  expect(await machinesFor(client, "blue", images)).toEqual({ machines: [], refused: ["enough", "enough"] });
  refusals.shift();
  expect(await machinesFor(client, "blue", images).catch((error: VirtaxError) => error.failure.code)).toBe("no-room");
});
