import { invoke } from "@tauri-apps/api/core";
import type {
  AppConstants,
  EnvInfo,
  HistoryEntry,
  HistoryEntrySummary,
  ParsedRequest,
  ParsedFileVariable,
  HttpFile,
  ProjectNode,
  HttpResult,
} from "./types";
import { emptyParsedRequest } from "./types";
import { varIndex } from "./vars/var-index.svelte";
import { confirmProcessEnv } from "./dialog";
import { askPromptVars } from "./prompt-vars.svelte";

function mergeChildren(
  tree: ProjectNode[],
  targetPath: string | null,
  newChildren: ProjectNode[],
): ProjectNode[] {
  if (targetPath === null) {
    // root level - merge into top-level tree entries
    return newChildren.map((nc) => {
      if (nc.is_dir && !nc.children) {
        const old = tree.find((c) => c.path === nc.path);
        if (old?.children) return { ...nc, children: old.children };
      }
      return nc;
    });
  }

  return tree.map((node) => {
    if (node.path === targetPath) {
      const merged = newChildren.map((nc) => {
        if (nc.is_dir && !nc.children) {
          const old = node.children?.find((c) => c.path === nc.path);
          if (old?.children) return { ...nc, children: old.children };
        }
        return nc;
      });
      return { ...node, children: merged };
    }
    if (node.children) {
      return {
        ...node,
        children: mergeChildren(node.children, targetPath, newChildren),
      };
    }
    return node;
  });
}

// Internal state
let _request = $state<ParsedRequest>(emptyParsedRequest());
let _result = $state<HttpResult | null>(null);
let _history = $state<HistoryEntrySummary[]>([]);
let _constants = $state<AppConstants | null>(null);
let _projectPath = $state<string | null>(null);
let _envSelected = $state<string | null>(null);
let _envs = $state<EnvInfo[]>([]);
let _projectName = $state<string | null>(null);
let _projectTree = $state<ProjectNode[]>([]);
// Pending env selection load; send waits on it so it never uses the previous project's env.
let _envLoad: Promise<void> = Promise.resolve();

// Eagerly load constants at module init (SSR is disabled so invoke is safe).
invoke<AppConstants>("get_app_constants").then((c) => {
  _constants = c;
  varIndex.setDynamic(c.dynamic_vars ?? []);
});

// request domain
export const request = {
  // current draft request
  get current() {
    return _request;
  },

  // Full result (request echo + response), null before first send.
  get result() {
    return _result;
  },

  // Convenience: just the response part, for code that only needs response data.
  get response() {
    return _result?.response ?? null;
  },

  // Returns null when the user cancels the @prompt or $processEnv dialog (nothing sent).
  async send(req: ParsedRequest, fileVars: ParsedFileVariable[] = [], sourceFileDir?: string): Promise<HttpResult | null> {
    await _envLoad;
    let promptValues: Record<string, string> | null = null;
    if (req.prompts?.length) {
      promptValues = await askPromptVars(req.prompts);
      if (!promptValues) return null;
    }
    const envNames = await invoke<string[]>("find_process_env", {
      payload: req,
      fileVars,
      sourceFileDir: sourceFileDir ?? null,
      projectRoot: _projectPath,
      promptValues,
    });
    if (envNames.length > 0) {
      if (!(await confirmProcessEnv(envNames))) return null;
      await invoke("allow_process_env", { names: envNames });
    }
    try {
      const res = await invoke<HttpResult>("execute_request", {
        payload: req,
        fileVars,
        sourceFileDir: sourceFileDir ?? null,
        projectRoot: _projectPath,
        promptValues,
      });
      _result = res;
      history.refresh().catch(() => {});
      return res;
    } catch (e) {
      _result = null;
      throw e;
    } finally {
      // Scripts may change client.vars even when the request fails.
      session.refresh().catch(() => {});
      varIndex.refresh().catch(() => {});
    }
  },

  // Update the draft request (called on every form edit).
  update(req: ParsedRequest) {
    _request = req;
  },

  reset() {
    _request = emptyParsedRequest();
    _result = null;
  },

  async loadFromHistory(summary: HistoryEntrySummary) {
    try {
      const entry = await invoke<HistoryEntry>("get_history_entry", {
        id: summary.id,
      });
      _request = { ...entry.parsed };
      _result = entry.result ? { ...entry.result } : null;
    } catch (e) {
      throw e;
    }
  },
};

// history domain
export const history = {
  get entries() {
    return _history;
  },

  // Fetch all latest history
  async refresh(): Promise<HistoryEntrySummary[]> {
    _history = await invoke<HistoryEntrySummary[]>("get_history");
    return _history;
  },

  // Clear all history entries
  async clear() {
    await invoke("clear_history");
    _history = [];
  },

  // Delete a single history entry
  async delete(id: number) {
    await invoke("delete_history_entry", { id });
    _history = await invoke<HistoryEntrySummary[]>("get_history");
  },
};

// session domain (client.vars, in-memory for the app lifetime)
let _sessionVars = $state<ParsedFileVariable[]>([]);

export const session = {
  get vars() {
    return _sessionVars;
  },

  async refresh(): Promise<ParsedFileVariable[]> {
    _sessionVars = await invoke<ParsedFileVariable[]>("get_client_vars");
    return _sessionVars;
  },

  async clear() {
    await invoke("clear_client_vars");
    _sessionVars = [];
  },
};

// project domain
let _loadingDirs = $state<Set<string>>(new Set());

export const project = {
  get path() {
    return _projectPath;
  },

  get name() {
    return _projectName;
  },

  get tree() {
    return _projectTree;
  },

  get loadingDirs() {
    return _loadingDirs;
  },

  async open(folderPath: string) {
    _projectPath = folderPath;
    _envLoad = environment.load().catch((e) => console.error("load env", e));
    _projectName = folderPath.split(/[/\\]/).pop() || folderPath;
    _projectTree = await invoke<ProjectNode[]>("read_dir_children", {
      path: folderPath,
    });
  },

  // expand folders and Lazy-load children of a directory
  async expand(dirPath: string) {
    _loadingDirs.add(dirPath);
    try {
      const children = await invoke<ProjectNode[]>("read_dir_children", {
        path: dirPath,
      });
      project.applyNode(dirPath, children);
    } finally {
      _loadingDirs.delete(dirPath);
    }
  },

  // Merge children from a watcher event into the tree.
  applyNode(parentPath: string, newChildren: ProjectNode[]) {
    if (!_projectPath) return;
    _projectTree = mergeChildren(
      _projectTree,
      parentPath === _projectPath ? null : parentPath,
      newChildren,
    );
  },

  // Check if a directory has been lazy-loaded.
  isLoaded(dirPath: string): boolean {
    function findNode(nodes: ProjectNode[], path: string): ProjectNode | null {
      for (const n of nodes) {
        if (n.path === path) return n;
        if (n.children) {
          const found = findNode(n.children, path);
          if (found) return found;
        }
      }
      return null;
    }
    const node = findNode(_projectTree, dirPath);
    return node ? node.children !== undefined : false;
  },

  close() {
    _projectPath = null;
    _envLoad = environment.load().catch((e) => console.error("load env", e));
    _projectName = null;
    _projectTree = [];
    _loadingDirs.clear();
  },
};

// environment domain - selected env (null = Default, `.beep/env.json`), remembered per project
export const environment = {
  get selected() {
    return _envSelected;
  },

  /** Default first, then named envs, each with its files in load order; refreshed when the picker opens. */
  get envs() {
    return _envs;
  },

  /** Load the remembered env of the current project (also on app start / project close). */
  async load() {
    _envSelected = await invoke<string | null>("load_env_selection", { projectRoot: _projectPath });
    _envs = [];
    await varIndex.refresh();
  },

  async refresh(sourceFileDir: string | null) {
    const p = _projectPath;
    const envs = await invoke<EnvInfo[]>("list_envs", { sourceFileDir, projectRoot: p });
    if (p === _projectPath) _envs = envs; // project switched meanwhile -> stale list
  },

  /** Path of the file to edit env `name` (null = Default); created at the project root if none exists. */
  async fileForEdit(sourceFileDir: string | null, name: string | null): Promise<string> {
    return invoke<string>("open_env_file", { sourceFileDir, projectRoot: _projectPath, name });
  },

  async select(name: string | null) {
    await invoke("select_env", { projectRoot: _projectPath, name });
    _envSelected = name;
    await varIndex.refresh();
  },

  /** Create `<project>/.beep/env.<name>.json` (if missing) and select it; returns the file path. */
  async create(name: string): Promise<string> {
    const path = await invoke<string>("create_env", { projectRoot: _projectPath, name });
    await environment.select(name.trim());
    return path;
  },

  /** Rename env `name` (null = Default) to `newName` (all its files). The selection follows the renamed vars.
   *  Returns `[old, new]` file path pairs (open tabs must follow them). */
  async rename(sourceFileDir: string | null, name: string | null, newName: string): Promise<[string, string][]> {
    const to = newName.trim();
    const p = _projectPath;
    const pairs = await invoke<[string, string][]>("rename_env", { sourceFileDir, projectRoot: p, name, newName: to });
    await environment.refresh(sourceFileDir);
    if (p !== _projectPath) return pairs;
    if (_envSelected === name) await environment.select(to);
    else await varIndex.refresh();
    return pairs;
  },

  /** Store a secret value of env file `filePath` (OS secret store, never the file). */
  async setSecret(filePath: string, key: string, value: string) {
    await invoke("set_secret", { filePath, key, value });
    await varIndex.refresh();
  },

  /** Stored secret values of `keys` in env file `filePath` (unset keys left out). */
  async getSecrets(filePath: string, keys: string[]): Promise<Record<string, string>> {
    return keys.length ? invoke<Record<string, string>>("get_secrets", { filePath, keys }) : {};
  },

  /** Delete env `name` files: only `path` or all. Falls back to Default when the selected env is gone. */
  async remove(sourceFileDir: string | null, name: string | null, path: string | null) {
    const p = _projectPath;
    await invoke("delete_env", { sourceFileDir, projectRoot: p, name, path });
    await environment.refresh(sourceFileDir);
    if (p !== _projectPath) return;
    const left = _envs.find((e) => e.name === name)?.files.length ?? 0;
    if (_envSelected === name && name !== null && left === 0) await environment.select(null);
    else await varIndex.refresh();
  },
};

// http-file domain - parse, serialize, update .http file content
export const httpFile = {
  async parse(content: string): Promise<HttpFile> {
    return invoke<HttpFile>("http_parse", { content });
  },

  async updateVars(
    content: string,
    variables: ParsedFileVariable[],
  ): Promise<string> {
    return invoke<string>("http_update_vars", { content, variables });
  },

  async updateRequest(
    content: string,
    requestIdx: number,
    updated: ParsedRequest,
  ): Promise<string> {
    return invoke<string>("http_update_req", { content, requestIdx, updated });
  },

  async appendRequest(
    content: string,
    newRequest: ParsedRequest,
  ): Promise<string> {
    return invoke<string>("http_append_req", { content, newRequest });
  },
};

// app domain
export const app = {
  // App-wide constants loaded once from the Tauri
  get constants() {
    return _constants;
  },

  // Default request headers from the Tauri (for auto-generated headers in the form).
  get defaultHeaders(): [string, string][] {
    return _constants?.default_headers ?? [];
  },

  // Platform-aware modifier label: "⌘" on macOS, "Ctrl" otherwise.
  // TODO real test on Mac... I don't have one.
  get modKey(): string {
    return _constants?.platform === "macos" ? "⌘" : "Ctrl";
  },
};
