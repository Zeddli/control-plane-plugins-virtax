import type { Bytes, Described, Matching, PluginId, Ref } from "./common.js";

/** Where a plugin runs: the control plane is the only layer that has plugins. */
export type Layer = "control";

/** Where the cluster asks a plugin: when it is set up (`init`), where a machine goes (`place`), whether a change may stand (`admit`), what follows from one (`event`), and when somebody calls it (`call`). */
export type PluginHook = "init" | "place" | "admit" | "event" | "call";

/** Something a plugin can be called for. */
export interface PluginCall {
  readonly name: string;
  /** Whether it is a command, which every node does at a place in the cluster's log, and not a query, which one node answers. */
  readonly command: boolean;
  /** What it is for, as the plugin's module says itself. */
  readonly about: string;
}

/** How a hook of a plugin does that failed when it was last asked, or that missed something. */
export interface HookHealth {
  readonly hook: PluginHook;
  /** How many times in a row it failed. */
  readonly failures: number;
  /** Whether it failed so often that it is asked no more until the plugin is enabled again. */
  readonly setAside: boolean;
  /** Why it failed last; not there when it never did. */
  readonly last?: string;
  /** How many changes it was not told of, or not to their end: what the plugin adds up from what it is told lacks them. */
  readonly missed: number;
  /** When the first of them was made. */
  readonly missedSince?: Date;
}

export interface Plugin extends Described {
  readonly id: PluginId;
  /** The name its module gives itself, unless it was given another. No two plugins have the same. */
  readonly name: string;
  readonly layer: Layer;
  /** Whether it is asked anything. */
  readonly enabled: boolean;
  readonly config: Readonly<Record<string, string>>;
  /** The version its module gives itself. */
  readonly version: string;
  /** What it is for, as its module says itself. */
  readonly about: string;
  /** The SHA-256 of its module, in hex. */
  readonly digest: string;
  readonly hooks: readonly PluginHook[];
  readonly calls: readonly PluginCall[];
  /** The hooks that failed when they were last asked, or that missed something. */
  readonly health: readonly HookHealth[];
  /** How many rows it keeps in the cluster's state. */
  readonly rows: number;
  /** How large its rows are together. */
  readonly rowBytes: Bytes;
  readonly installed: Date;
}

export type PluginName = string;

/** A plugin, its id or its name. */
export type PluginRef = Ref<Plugin> | PluginName;

/** One row of what a plugin answers: its texts by their names. */
export type PluginRow = Readonly<Record<string, string>>;

/** The plugins of the cluster's control plane: WebAssembly modules that every control node runs at the same place in the cluster's one log, so that what one decides holds however many ask at once. */
export interface Plugins {
  /** Installs a module, on unless `enabled` is false. Refused `plugin-not-taken` when it is no plugin the cluster can run or another plugin has its name, and `plugin-refused` when the plugin cannot go by its settings. */
  install(options: { module: Uint8Array; config?: Readonly<Record<string, string>>; enabled?: boolean } & Described): Promise<Plugin>;
  get(plugin: PluginRef): Promise<Plugin>;
  /** In the order they are asked in. */
  list(options?: Matching): Promise<Plugin[]>;
  /** Changes its name, labels or tags. */
  update(plugin: PluginRef, described: Described): Promise<Plugin>;
  /** Sets some of its settings and takes others away; those not named stay as they are. Refused `plugin-refused` when the plugin cannot go by what it would have: nothing is changed then. */
  configure(plugin: PluginRef, changes: { set?: Readonly<Record<string, string>>; unset?: readonly string[] }): Promise<Plugin>;
  /** Puts another version of its module in the place of the one it has. Its settings and rows stay. Refused as `install` is: it is as it was then. */
  upgrade(plugin: PluginRef, module: Uint8Array): Promise<Plugin>;
  /** Turns it on. How often its hooks failed is forgotten, so that one that was set aside is asked again. */
  enable(plugin: PluginRef): Promise<Plugin>;
  /** Turns it off: it is asked nothing, and keeps its settings and rows. */
  disable(plugin: PluginRef): Promise<Plugin>;
  /** Removes it with its settings and rows. */
  remove(plugin: PluginRef): Promise<void>;
  /** Calls it for one of its `calls`, and answers its rows in the order it gave them. Refused `no-such-plugin-call` when it has no such call, `plugin-is-off`, and `plugin-refused` when it refuses or fails: nothing is left of a command then. */
  call(plugin: PluginRef, call: string, args?: Readonly<Record<string, string>>): Promise<PluginRow[]>;
}
