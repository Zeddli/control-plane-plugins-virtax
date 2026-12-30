import type { Described, Matching } from "../common.js";
import type { HookHealth, Layer, Plugin, PluginCall, PluginHook, PluginRef, PluginRow, Plugins } from "../plugin.js";
import { described, describing, matching, present, ref, time } from "./convert.js";
import { inward, outward } from "./ids.js";
import type { Wire } from "./wire.js";

type W = Record<string, any>;

function named(plugin: PluginRef): W {
  return { plugin: inward("plugin", ref<string>(plugin)) };
}

function healthOut(wire: W): HookHealth {
  return {
    hook: wire["hook"] as PluginHook,
    failures: wire["failures"] ?? 0,
    setAside: wire["set_aside"] ?? false,
    ...(wire["last"] ? { last: String(wire["last"]) } : {}),
    missed: Number(wire["missed"] ?? 0),
    ...(present(wire, "missed_since") ? { missedSince: time(wire["missed_since"]) } : {}),
  };
}

function callOut(wire: W): PluginCall {
  return { name: wire["name"] ?? "", command: wire["command"] ?? false, about: wire["about"] ?? "" };
}

export function pluginOut(wire: W): Plugin {
  // What describes a plugin comes as a request gives it: its labels and its tags each in a message of their own.
  const given: W = wire["described"] ?? {};
  return {
    ...described({ labels: given["labels"]?.["labels"], tags: given["tags"]?.["tags"] }),
    name: given["name"] ?? "",
    id: outward("plugin", wire["id"]),
    layer: wire["layer"] as Layer,
    enabled: wire["enabled"] ?? false,
    config: { ...wire["config"] },
    version: wire["version"] ?? "",
    about: wire["about"] ?? "",
    digest: wire["digest"] ?? "",
    hooks: [...(wire["hooks"] ?? [])],
    calls: (wire["calls"] ?? []).map(callOut),
    health: (wire["health"] ?? []).map(healthOut),
    rows: wire["rows"] ?? 0,
    rowBytes: Number(wire["row_bytes"] ?? 0),
    installed: time(wire["installed"]),
  };
}

function rowOut(wire: W): PluginRow {
  return Object.fromEntries((wire["values"] ?? []).map((value: W) => [value["name"], value["value"]]));
}

export class Plugins$ implements Plugins {
  constructor(private readonly wire: Wire) {}

  async install(options: { module: Uint8Array; config?: Readonly<Record<string, string>>; enabled?: boolean } & Described): Promise<Plugin> {
    const { module, config = {}, enabled = true } = options;
    return this.made("Install", { layer: "control", module, config: { ...config }, mode: enabled ? "MODE_ON" : "MODE_OFF", ...describing(options) });
  }

  get(plugin: PluginRef): Promise<Plugin> {
    return this.made("Get", named(plugin));
  }

  async list(options: Matching = {}): Promise<Plugin[]> {
    return ((await this.wire.unary("Plugin", "List", matching(options)))["plugins"] ?? []).map(pluginOut);
  }

  update(plugin: PluginRef, given: Described): Promise<Plugin> {
    return this.made("Update", { ...named(plugin), ...describing(given) });
  }

  configure(plugin: PluginRef, changes: { set?: Readonly<Record<string, string>>; unset?: readonly string[] }): Promise<Plugin> {
    return this.made("Configure", { ...named(plugin), config: { ...changes.set }, unset: [...(changes.unset ?? [])] });
  }

  upgrade(plugin: PluginRef, module: Uint8Array): Promise<Plugin> {
    return this.made("Upgrade", { ...named(plugin), module });
  }

  enable(plugin: PluginRef): Promise<Plugin> {
    return this.made("Enable", named(plugin));
  }

  disable(plugin: PluginRef): Promise<Plugin> {
    return this.made("Disable", named(plugin));
  }

  async remove(plugin: PluginRef): Promise<void> {
    await this.wire.unary("Plugin", "Remove", named(plugin));
  }

  async call(plugin: PluginRef, call: string, args: Readonly<Record<string, string>> = {}): Promise<PluginRow[]> {
    const request = { ...named(plugin), call, args: Object.entries(args).map(([name, value]) => ({ name, value })) };
    return ((await this.wire.unary("Plugin", "Call", request))["rows"] ?? []).map(rowOut);
  }

  private async made(call: string, request: W): Promise<Plugin> {
    return pluginOut(await this.wire.unary("Plugin", call, request));
  }
}
