<script lang="ts">
    import type { ParsedRequest, ParsedFileVariable, Tab, ProjectNode, HistoryEntrySummary } from "$lib/types";
    import { emptyParsedRequest, isHttpFile } from "$lib/types";
    import { request, history, app, project, httpFile, environment } from "$lib/app-state.svelte";
    import { parsedRequestToContent } from "$lib/http-file-utils";
    import { invoke } from "@tauri-apps/api/core";
    import { open, save, message } from "@tauri-apps/plugin-dialog";
    import { getCurrentWindow } from "@tauri-apps/api/window";
    import { listen } from "@tauri-apps/api/event";
    import { confirmUnsavedClose, confirmExternalOverwrite } from "$lib/dialog";
    import { SvelteSet } from "svelte/reactivity";
    import { untrack } from "svelte";
    import { showToast } from "$lib/toast.svelte";
    import { varIndex } from "$lib/vars/var-index.svelte";
    import TitleBar from "$lib/components/TitleBar.svelte";
    import StatusBar from "$lib/components/StatusBar.svelte";
    import HistorySidebar from "$lib/components/HistorySidebar.svelte";
    import ProjectSidebar from "$lib/components/ProjectSidebar.svelte";
    import TabBar from "$lib/components/TabBar.svelte";
    import FileViewer from "$lib/components/FileViewer.svelte";
    import EnvSettingsView from "$lib/components/EnvSettingsView.svelte";
    import MainEditorViewer from "$lib/components/MainEditorViewer.svelte";
    import WelcomeScreen from "$lib/components/WelcomeScreen.svelte";
    import MainEditorToolbar from "$lib/components/MainEditorToolbar.svelte";
    import TabSwitcherPopup from "$lib/components/TabSwitcherPopup.svelte";
    import GoToLinePopup from "$lib/components/GoToLinePopup.svelte";
    import PromptVarsDialog from "$lib/components/modals/PromptVarsDialog.svelte";
    import { registerHotkeys, setTabSwitcherToggle } from "$lib/hotkeys.svelte";
    import { beepJsonKind } from "$lib/vars/beep-files";

    // local UI state
    let sidebarOpen = $state(true);
    let activePanel = $state<"history" | "project">("project");
    let activeFilePath = $state<string | null>(null);
    let expandedProject = new SvelteSet<string>();

    let untitledCounter = $state(1);
    let historyTabCounter = $state(0);
    let tabs = $state<Tab[]>([]);
    let activeTabId = $state<string>("");
    let tabSwitcherOpen = $state(false);
    let tabSwitcherReverse = $state(false);

    // Tab helpers

    function isHttpTab(tab: Tab | undefined): boolean {
        if (!tab) return false;
        return tab.type === "http-file";
    }

    function findTab(id: string): Tab | undefined {
        return tabs.find((t) => t.id === id);
    }

    function createHttpTab(id: string, label: string, filePath?: string, persistent = true): Tab {
        return {
            id,
            type: "http-file",
            label,
            filePath,
            content: "",
            persistent,
            viewMode: "request",
            activeRequestIdx: 0,
            parsedRequests: [emptyParsedRequest()],
            fileVariables: [],
            lastActiveAt: Date.now(),
        };
    }

    function createUntitledTab(): Tab {
        const id = `__untitled_${untitledCounter}__`;
        untitledCounter++;
        const tab = createHttpTab(id, `Untitled-${untitledCounter - 1}.http`, undefined, true);
        tab.content = "### New Request\nGET https://httpbingo.org/get\n";
        tab.originalContent = tab.content; // Purpose: untitled tab can be treat as unchanged save
        return tab;
    }

    // Open file tab
    function openFileTabPersistent(node: ProjectNode) {
        const existing = tabs.find((t) => t.id === node.path);
        if (existing) {
            if (!existing.persistent) existing.persistent = true;
            activeTabId = existing.id;
            return;
        }
        const isHttp = isHttpFile(node.name);
        const tab: Tab = isHttp
            ? createHttpTab(node.path, node.name, node.path, true)
            : {
                id: node.path,
                type: "file",
                label: node.name,
                filePath: node.path,
                content: "",
                persistent: true,
                lastActiveAt: Date.now(),
            };
        tabs.push(tab);
        activeTabId = node.path;
        seedOrLoad(node.path);
    }

    function openFileTabTemp(node: ProjectNode) {
        const persistent = tabs.find((t) => t.id === node.path && t.persistent);
        if (persistent) {
            activeTabId = persistent.id;
            return;
        }
        const isHttp = isHttpFile(node.name);
        const tempIdx = tabs.findIndex((t) => !t.persistent);
        const tab: Tab = isHttp
            ? createHttpTab(node.path, node.name, node.path, false)
            : {
                id: node.path,
                type: "file",
                label: node.name,
                filePath: node.path,
                content: "",
                persistent: false,
                lastActiveAt: Date.now(),
            };
        if (tempIdx !== -1) {
            tabs[tempIdx] = tab;
        } else {
            tabs.push(tab);
        }
        activeTabId = node.path;
        seedOrLoad(node.path);
    }

    // One env settings tab; it keeps the env it shows across tab switches.
    const ENV_TAB_ID = "__env_settings__";
    function openEnvSettings() {
        if (findTab(ENV_TAB_ID)) {
            selectTab(ENV_TAB_ID);
            return;
        }
        tabs.push({
            id: ENV_TAB_ID,
            type: "env-settings",
            label: "Environments",
            content: "",
            originalContent: "",
            persistent: true,
            env: { dir: envDir, name: null, loaded: false },
            lastActiveAt: Date.now(),
        });
        activeTabId = ENV_TAB_ID;
    }

    function openEnvFile(path: string) {
        handleFileDblClick({ name: path.split(/[/\\]/).pop() ?? path, path, is_dir: false });
    }

    /** Other tabs editing the same file (env settings tab + file tab): one buffer, copied on change. */
    function syncSiblings(src: Tab) {
        if (!src.filePath) return;
        for (const t of tabs) {
            if (t.id === src.id || t.filePath !== src.filePath) continue;
            t.content = src.content;
            t.originalContent = src.originalContent;
            t.diskChanged = src.diskChanged;
        }
    }

    /** New file tab: take the buffer of a tab already holding the file, else read disk. */
    function seedOrLoad(path: string) {
        const tab = findTab(path);
        const twin = tabs.find((t) => t.id !== path && t.filePath === path);
        if (!tab || !twin) return void loadFileContent(path);
        tab.content = twin.content;
        tab.originalContent = twin.originalContent;
        tab.diskChanged = twin.diskChanged;
    }

    /** Env files renamed on disk: open tabs follow (path, id, label), unsaved content kept. */
    function retargetTabs(pairs: [string, string][]) {
        for (const [from, to] of pairs) {
            for (const t of tabs) {
                if (t.filePath !== from) continue;
                t.filePath = to;
                if (t.id === from) {
                    t.id = to;
                    t.label = to.split(/[/\\]/).pop() ?? to;
                    if (activeTabId === from) activeTabId = to;
                }
            }
            if (activeFilePath === from) activeFilePath = to;
        }
    }

    /** Env files deleted: close their file tabs (env tab reloads itself), so a save cannot re-create them. */
    function dropTabsOf(paths: string[]) {
        tabs = tabs.filter((t) => t.id === ENV_TAB_ID || !t.filePath || !paths.includes(t.filePath));
        if (!findTab(activeTabId)) activeTabId = tabs[0]?.id ?? "";
    }

    async function loadFileContent(filePath: string) {
        try {
            const raw = await invoke<string>("read_file_content", { path: filePath });
            const tab = findTab(filePath);
            if (tab) {
                tab.content = raw;
                tab.originalContent = raw;
                tab.diskChanged = false;
                // For http files, the MainEditorViewer $effect will re-parse
            }
        } catch (e) {
            console.error(`Failed to read ${filePath}:`, e);
        }
    }

    // -- External change handler

    async function handleExternalChange(filePath: string) {
        // Only open file tabs care (also skips folder events, which cannot be read).
        // The env settings tab edits a file under its own id, so match filePath too.
        const hit = tabs.filter((t) => t.id === filePath || t.filePath === filePath);
        if (hit.length === 0) return;
        try {
            const diskContent = await invoke<string>("read_file_content", { path: filePath });
            for (const tab of hit) {
                if (tab.filePath !== filePath) continue; // tab moved to another file while reading
                if (tab.content === tab.originalContent) {
                    tab.content = diskContent;
                    tab.originalContent = diskContent;
                    tab.diskChanged = false;
                } else if (tab.content !== diskContent) {
                    tab.diskChanged = true;
                }
            }
        } catch (e) {
            console.error(`Failed to handle external change ${filePath}:`, e);
        }
    }

    // -- Save / Save All / Save As

    async function handleSave() {
        const tab = findTab(activeTabId);
        if (!tab) return;

        if (!tab.filePath && tab.type === "env-settings") return; // env not created yet, nothing to save
        if (!tab.filePath) {
            // Untitled tab - Save As
            await handleSaveAs(tab);
            return;
        }

        // Warn if file changed on disk since we started editing
        if (tab.diskChanged) {
            const choice = await confirmExternalOverwrite(tab.label);
            if (choice === "cancel") return;
            if (choice === "discard") {
                // Reload from disk, discard local edits
                try {
                    const diskContent = await invoke<string>("read_file_content", { path: tab.filePath });
                    tab.content = diskContent;
                    tab.originalContent = diskContent;
                    tab.diskChanged = false;
                    syncSiblings(tab);
                } catch (e) {
                    console.error(`Failed to reload ${tab.filePath}:`, e);
                    await message(
                        `Failed to reload "${tab.label}".`,
                        { title: "Error", kind: "error" }
                    );
                }
                return;
            }
            // choice === "overwrite"; proceed
        }

        const err = await doSave(tab);
        if (err) {
            await message(err, { title: "Save Error", kind: "error" });
        }
    }

    async function doSave(tab: Tab): Promise<string | null> {
        if (!tab.filePath || tab.content === undefined) return null; // nothing to save
        // Snapshot: edits made while saving stay dirty; a tab moved to another file is left alone.
        const path = tab.filePath;
        const content = tab.content;
        try {
            await invoke("save_file_content", { path, content });
            if (tab.filePath !== path) return null;
            tab.originalContent = content;
            tab.diskChanged = false;
            syncSiblings(tab);
            return null;
        } catch (e) {
            const errMsg = `Failed to save "${tab.filePath}": ${typeof e === "string" ? e : (e as Error)?.message ?? String(e)}`;
            console.error(errMsg, e);
            return errMsg;
        }
    }

    async function handleSaveAs(tab: Tab): Promise<boolean> {
        const ext = tab.type === "http-file" ? "http" : "json";
        const selected = await save({
            filters: [{ name: ext.toUpperCase(), extensions: [ext] }],
            defaultPath: tab.label,
        });
        if (!selected || typeof selected !== "string") return false;

        // Rename the tab
        const oldId = tab.id;
        tab.id = selected;
        tab.filePath = selected;
        tab.label = selected.split(/[/\\]/).pop() || selected;

        // Update tabs array references
        if (activeTabId === oldId) activeTabId = selected;

        const err = await doSave(tab);
        if (err) {
            await message(err, { title: "Save Error", kind: "error" });
            return false;
        }
        return true;
    }

    async function handleSaveAll() {
        const failed: string[] = [];
        for (const tab of tabs) {
            if (!tab.filePath || tab.content === undefined) continue;
            if (tab.content === tab.originalContent && !tab.diskChanged) continue;
            if (tab.diskChanged) {
                const choice = await confirmExternalOverwrite(tab.label);
                if (choice === "cancel") continue;
                if (choice === "discard") {
                    try {
                        const diskContent = await invoke<string>("read_file_content", { path: tab.filePath });
                        tab.content = diskContent;
                        tab.originalContent = diskContent;
                        tab.diskChanged = false;
                        syncSiblings(tab);
                    } catch (e) {
                        console.error(`Failed to reload ${tab.filePath}:`, e);
                        failed.push(tab.label);
                    }
                    continue;
                }
            }
            const err = await doSave(tab);
            if (err) failed.push(tab.label);
        }
        if (failed.length > 0) {
            const names = failed.map((n) => `"${n}"`).join(", ");
            await message(
                `Failed to save: ${names}.`,
                { title: "Save Error", kind: "error" }
            );
        }
    }

    function hasUnsavedTabs(): boolean {
        return tabs.some((t) =>
            t.originalContent !== undefined && t.content !== t.originalContent
        );
    }

    // -- Close tab

    async function closeTab(id: string) {
        const idx = tabs.findIndex((t) => t.id === id);
        if (idx === -1) return;

        const tab = tabs[idx];
        const wasActive = activeTabId === tab.id;

        // dirty confirmation dialog
        const isDirty = tab.originalContent !== undefined && tab.content !== tab.originalContent;
        if (isDirty) {
            const choice = await confirmUnsavedClose(tab.label);
            if (choice === "cancel") return;
            if (choice === "save") {
                if (tab.filePath) {
                    const err = await doSave(tab);
                    if (err) {
                        await message(err, { title: "Save Error", kind: "error" });
                        return;
                    }
                } else {
                    // Untitled tab; prompt Save As; bail if cancelled
                    const saved = await handleSaveAs(tab);
                    if (!saved) return;
                }
            }
        }

        tabs.splice(idx, 1);
        if (wasActive) {
            if (tabs.length === 0) {
                activeTabId = "";
            } else if (idx < tabs.length) {
                activeTabId = tabs[idx].id;
            } else {
                activeTabId = tabs[tabs.length - 1].id;
            }
        }
    }

    function handleCloseTab() {
        closeTab(activeTabId);
    }

    function selectTab(id: string) {
        if (activeTabId !== id) {
            const tab = findTab(id);
            if (tab) tab.lastActiveAt = Date.now();
        }
        activeTabId = id;
    }

    function makeTabPersistent(id: string) {
        const tab = findTab(id);
        if (tab && !tab.persistent) tab.persistent = true;
    }

    // -- New Request flows

    function handleNewUntitled() {
        request.reset();
        reqError = null;
        const tab = createUntitledTab();
        tabs.push(tab);
        activeTabId = tab.id;
    }

    async function handleNewInFile() {
        const activeTab = findTab(activeTabId);
        if (!activeTab || !isHttpTab(activeTab)) return;

        request.reset();
        reqError = null;

        const newReq: ParsedRequest = {
            ...emptyParsedRequest(),
            title: "New Request",
        };

        try {
            const newContent = await httpFile.appendRequest(activeTab.content, newReq);
            activeTab.content = newContent;
            activeTab.persistent = true;

            // Switch to request mode and select the new request
            activeTab.viewMode = "request";
            // The MainEditorViewer $effect will re-parse and update indices
        } catch (e) {
            console.error("Failed to append request:", e);
        }
    }

    function handleNewRequest() {
        // Smart Mode: in-file if active tab is http, else new untitled
        const activeTab = findTab(activeTabId);
        if (activeTab && isHttpTab(activeTab)) {
            handleNewInFile();
        } else {
            handleNewUntitled();
        }
    }

    // -- Content change (from MainEditorViewer or FileViewer)

    function handleContentChange(newContent: string) {
        const tab = findTab(activeTabId);
        if (!tab) return;
        tab.content = newContent;
        syncSiblings(tab);
        if (!tab.persistent && tab.originalContent !== undefined && newContent !== tab.originalContent) {
            tab.persistent = true;
        }
    }

    function handleTabStateChange(state: Partial<Tab>) {
        const tab = findTab(activeTabId);
        if (!tab) return;
        Object.assign(tab, state);
    }

    // -- Request lifecycle

    let sending = $state(false);
    let reqError = $state<string | null>(null);

    // -- History lifecycle (TODO)

    let histLoading = $state(false);
    let histError = $state<string | null>(null);

    // -- Resizable splitter

    let mainPanelEl = $state<HTMLDivElement | null>(null);
    let requestHeight = $state(300);
    let isDragging = $state(false);
    let _dragStartY = 0;
    let _dragStartHeight = 0;
    let _dragMaxH = 0;

    const MIN_REQUEST = 250;
    const MIN_RESPONSE = 200;

    function splitterStart(e: MouseEvent) {
        isDragging = true;
        _dragStartY = e.clientY;
        _dragStartHeight = requestHeight;
        if (mainPanelEl) {
            _dragMaxH = mainPanelEl.getBoundingClientRect().height - MIN_RESPONSE;
        }
        e.preventDefault();
    }

    function splitterMove(e: MouseEvent) {
        if (!isDragging) return;
        const dy = e.clientY - _dragStartY;
        let h = _dragStartHeight + dy;
        h = Math.max(MIN_REQUEST, Math.min(_dragMaxH, h));
        requestHeight = h;
    }

    function splitterEnd() {
        isDragging = false;
    }

    // -- Sidebar splitter

    let sidebarWidth = $state(260);
    let isDraggingSidebar = $state(false);

    const MIN_SIDEBAR = 180;
    const MAX_SIDEBAR = 480;

    function sidebarSplitterStart(e: MouseEvent) {
        isDraggingSidebar = true;
        e.preventDefault();
    }

    function sidebarSplitterMove(e: MouseEvent) {
        if (!isDraggingSidebar) return;
        let w = e.clientX;
        w = Math.max(MIN_SIDEBAR, Math.min(MAX_SIDEBAR, w));
        sidebarWidth = w;
    }

    function sidebarSplitterEnd() {
        isDraggingSidebar = false;
    }

    function toggleSidebar() {
        sidebarOpen = !sidebarOpen;
    }

    function handleToggleSidebarHotkey() {
        if (sidebarOpen) {
            // Closing: focus editor before sidebar unmounts
            const cm = document.querySelector('.cm-content') as HTMLElement | null;
            if (cm) cm.focus();
            else mainPanelEl?.focus();
            sidebarOpen = false;
        } else {
            // Opening: focus the currently active panel
            sidebarOpen = true;
            requestAnimationFrame(() => {
                const panelEl = document.querySelector(`[data-panel="${activePanel}"]`) as HTMLElement | null;
                panelEl?.focus();
            });
        }
    }

    function togglePanelFocus(panel: "history" | "project") {
        if (!sidebarOpen || activePanel !== panel) {
            activePanel = panel;
            sidebarOpen = true;
            requestAnimationFrame(() => {
                const panelEl = document.querySelector(`[data-panel="${panel}"]`) as HTMLElement | null;
                panelEl?.focus();
            });
        } else {
            // Panel is open, toggle focus between panel and editor
            const panelEl = document.querySelector(`[data-panel="${panel}"]`) as HTMLElement | null;
            const panelFocused = panelEl?.contains(document.activeElement);
            if (panelFocused) {
                const cm = document.querySelector('.cm-content') as HTMLElement | null;
                cm?.focus();
                if (!cm) mainPanelEl?.focus();
            } else {
                panelEl?.focus();
            }
        }
    }

    function toggleProjectFocus() {
        togglePanelFocus("project");
    }

    function toggleHistoryFocus() {
        togglePanelFocus("history");
    }

    // -- Project

    /** Save / drop unsaved edits of tabs about to close (`drop`). Same disk-conflict check as Save.
     *  Asks again when edits came in while saving. false = cancelled or a save failed. */
    async function settleTabs(drop: (t: Tab) => boolean): Promise<boolean> {
        const dropped = new Set<string>(); // "discard" picked in the overwrite dialog
        for (;;) {
            const dirtyTabs = tabs.filter((t) =>
                drop(t) && !dropped.has(t.id) && t.filePath && t.originalContent !== undefined && t.content !== t.originalContent
            );
            if (dirtyTabs.length === 0) return true;
            const choice = await confirmUnsavedClose(
                dirtyTabs.length === 1 ? dirtyTabs[0].label : `${dirtyTabs.length} files`
            );
            if (choice === "cancel") return false;
            if (choice === "dont_save") return true;
            for (const tab of dirtyTabs) {
                if (tab.diskChanged) {
                    const c = await confirmExternalOverwrite(tab.label);
                    if (c === "cancel") return false;
                    if (c === "discard") {
                        dropped.add(tab.id); // tab closes anyway, nothing to reload
                        continue;
                    }
                }
                const err = await doSave(tab);
                if (err) {
                    await message(err, { title: "Save Error", kind: "error" });
                    return false;
                }
            }
        }
    }

    async function handleOpenProject() {
        const selected = await open({ directory: true, multiple: false });
        if (selected && typeof selected === "string") {
            // Closed: file tabs of the old project, and the env tab (its dir belongs to the old project).
            const switching = !!project.path && project.path !== selected;
            const drop = (t: Tab) =>
                t.type === "env-settings" || (switching && !!t.filePath?.startsWith(project.path!));
            if (!(await settleTabs(drop))) return;
            tabs = tabs.filter((t) => !drop(t));
            if (!findTab(activeTabId)) activeTabId = tabs[0]?.id ?? "";
            expandedProject.clear();
            activeFilePath = null;
            await project.open(selected);

            if (project.tree.length > 0) {
                const rootPath = project.tree[0].path.replace(/[/\\][^/\\]*$/, '');
                expandedProject.add(rootPath);
            }
            activePanel = "project";
            sidebarOpen = true;
        }
    }

    async function handleCloseProject() {
        // Confirm if any file-backed tabs have unsaved changes
        const dirtyTabs = tabs.filter((t) =>
            t.filePath && t.originalContent !== undefined && t.content !== t.originalContent
        );

        if (dirtyTabs.length > 0) {
            const label = dirtyTabs.length === 1
                ? dirtyTabs[0].label
                : `${dirtyTabs.length} files`;
            const choice = await confirmUnsavedClose(label);
            if (choice === "cancel") return;
            if (choice === "save") {
                for (const tab of dirtyTabs) {
                    const err = await doSave(tab);
                    if (err) {
                        await message(err, { title: "Save Error", kind: "error" });
                        return;
                    }
                }
            }
        }

        project.close();
        expandedProject.clear();
        activeFilePath = null;

        // Keep only untitled tabs (no filePath)
        tabs = tabs.filter((t) => !t.filePath && t.type !== "env-settings");
        if (!findTab(activeTabId)) activeTabId = tabs[0]?.id ?? "";

        // Close Project now keep sidebar open
        // if (activePanel === "project") {
        //     activePanel = "history";
        //     if (history.entries.length === 0) sidebarOpen = false;
        // }
    }

    async function toggleProjectDir(path: string) {
        if (expandedProject.has(path)) {
            expandedProject.delete(path);
        } else {
            expandedProject.add(path);
            if (!project.isLoaded(path)) {
                await project.expand(path);
            }
        }
    }

    // -- Request / Send

    // `.beep` folder vars changed on disk -> editor var index must reload.
    function isVarsPath(path: string): boolean {
        return /[/\\]\.beep([/\\]|$)/.test(path);
    }

    async function handleSend(req: ParsedRequest, fileVars: ParsedFileVariable[] = []) {
        sending = true;
        reqError = null;
        const sendTabId = activeTabId;
        try {
            const tab = findTab(sendTabId);
            const res = await request.send(req, fileVars, basePath ?? undefined);
            // null = user cancelled the $processEnv prompt, nothing sent.
            if (!res) return;
            // Save response to the active tab so each tab has its own response.
            if (tab) tab.lastResult = res;
            if (res.warnings?.length) showToast("Warning", res.warnings.join("\n"));
        } catch (e) {
            reqError = typeof e === "string" ? e : (e as Error)?.message ?? String(e);
            history.refresh().catch(() => {});
        } finally {
            sending = false;
        }
    }

    // -- History

    async function handleClearHistory() {
        histLoading = true;
        histError = null;
        try {
            await history.clear();
        } catch (e) {
            histError = String(e);
        } finally {
            histLoading = false;
        }
    }

    async function handleDeleteHistory(id: number) {
        histLoading = true;
        histError = null;
        try {
            await history.delete(id);
        } catch (e) {
            histError = String(e);
        } finally {
            histLoading = false;
        }
    }

    async function handleHistorySelect(summary: HistoryEntrySummary) {
        await openHistoryEntry(summary, false);
    }

    async function handleHistoryDblClick(summary: HistoryEntrySummary) {
        await openHistoryEntry(summary, true);
    }

    async function openHistoryEntry(summary: HistoryEntrySummary, persistent: boolean) {
        try {
            await request.loadFromHistory(summary);
            reqError = summary.error ?? null;
            historyTabCounter++;
            const id = `__history_${historyTabCounter}__`;

            // Temp clicks: replace the single temp slot
            if (!persistent) {
                const tempIdx = tabs.findIndex((t) => !t.persistent);
                if (tempIdx !== -1) tabs.splice(tempIdx, 1);
            }

            const content = parsedRequestToContent(request.current);
            tabs.push({
                id, type: "http-file" as const,
                label: `${summary.method} ${summary.url.slice(0, 50)}.http`,
                content, originalContent: content, persistent, diskChanged: false,
                viewMode: "request", activeRequestIdx: 0,
                parsedRequests: [], fileVariables: [],
                lastResult: request.result,
                lastActiveAt: Date.now(),
            });
            activeTabId = id;
        } catch (e) {
            reqError = typeof e === "string" ? e : (e as Error)?.message ?? String(e);
        }
    }

    function handleFileSelect(node: ProjectNode) {
        activeFilePath = node.path;
        openFileTabTemp(node);
    }

    function handleFileDblClick(node: ProjectNode) {
        activeFilePath = node.path;
        openFileTabPersistent(node);
        // Focus the code editor after render
        requestAnimationFrame(() => {
            const cm = document.querySelector('.cm-content') as HTMLElement | null;
            cm?.focus();
        });
    }

    // -- Initialise

    let _appInitialized = false;
    $effect(() => {
        if (_appInitialized) return;
        _appInitialized = true;
        // Default: empty request tab + project sidebar open
        handleNewUntitled();
        environment.load().catch((e) => console.error("load env", e));
    });

    $effect(() => {
        histLoading = true;
        histError = null;
        history.refresh()
            .catch((e) => (histError = String(e)))
            .finally(() => (histLoading = false));
    });

    // Var popup: open a folder vars json file in a tab.
    $effect(() => {
        varIndex.setActions({
            openFile: (path: string) => {
                const name = path.split(/[/\\]/).pop() ?? path;
                openFileTabPersistent({ name, path, is_dir: false });
            },
        });
        return () => varIndex.setActions({ openFile: undefined });
    });

    // -- Watch project

    $effect(() => {
        const p = project.path;
        if (!p) return;
        invoke("watch_project", { path: p });
        const unlistenChange = listen<{ parent_path: string; children: ProjectNode[] }>("fs-change", (event) => {
            project.applyNode(event.payload.parent_path, event.payload.children);
            if (isVarsPath(event.payload.parent_path)) varIndex.refresh();
        });
        const unlistenContent = listen<{ path: string }>("fs-content-change", (event) => {
            handleExternalChange(event.payload.path);
            if (isVarsPath(event.payload.path)) varIndex.refresh();
        });
        return () => {
            invoke("unwatch_project");
            unlistenChange.then((fn) => fn());
            unlistenContent.then((fn) => fn());
        };
    });

    // -- Window close guard (Alt+F4, X button, Ctrl+Q, File > Quit)
    let closing = $state(false);
    $effect(() => {
        const unlisten = getCurrentWindow().onCloseRequested(async (event) => {
            if (closing) {
                // already mid-prompt; ignore duplicate close attempts
                event.preventDefault();
                return;
            }

            if (hasUnsavedTabs()) {
                event.preventDefault();
                closing = true;
                try {
                    const dirtyTabs = tabs.filter((t) =>
                        t.originalContent !== undefined
                            && t.content !== t.originalContent
                    );
                    const label = dirtyTabs.length === 1
                        ? dirtyTabs[0].label
                        : `${dirtyTabs.length} files`;
                    const choice = await confirmUnsavedClose(label);
                    if (choice === "cancel") {
                        closing = false;
                        return;
                    }
                    if (choice === "save") {
                        for (const tab of dirtyTabs) {
                            if (tab.filePath) {
                                const err = await doSave(tab);
                                if (err) {
                                    await message(err, { title: "Save Error", kind: "error" });
                                    closing = false;
                                    return;
                                }
                            } else {
                                const saved = await handleSaveAs(tab);
                                if (!saved) {
                                    closing = false;
                                    return;
                                }
                            }
                        }
                    }
                } catch (_) {
                    closing = false;
                    return;
                }
            }

            await getCurrentWindow().destroy();
            // closing stays true; window is gone, no need to reset
        });
        return () => { unlisten.then((fn) => fn()); };
    });

    // -- Derived

    let activeTab = $derived(findTab(activeTabId));
    let activeFileName = $derived(activeTab?.label ?? null);
    let hasActiveHttpTab = $derived(isHttpTab(activeTab));
    let basePath = $derived(
        activeTab?.filePath
            ? activeTab.filePath.replace(/[/\\][^/\\]*$/, "")
            : project.path
    );
    // Env lookup dir: a `.beep` file tab looks up from the folder that owns `.beep`.
    let envDir = $derived(basePath?.replace(/[/\\]\.beep$/, "") ?? project.path);
    // env-settings counts as a file tab for Save / Close in the File menu
    let hasActiveFileTab = $derived(activeTab?.type === "file" || activeTab?.type === "env-settings");

    $effect(() => {
        const tab = activeTab;
        if (tab?.filePath) {
            activeFilePath = tab.filePath;
            const dirs: string[] = [];
            let parent = tab.filePath.replace(/[/\\][^/\\]*$/, "");
            while (parent && parent !== project.path) {
                expandedProject.add(parent);
                dirs.unshift(parent);
                const next = parent.replace(/[/\\][^/\\]*$/, "");
                if (next === parent) break;
                parent = next;
            }
            // Lazy tree: load folders top-down so the file shows (e.g. `.beep` opened from the env picker).
            untrack(() => void revealDirs(dirs));
        }
    });

    async function revealDirs(dirs: string[]) {
        for (const d of dirs) {
            if (!project.isLoaded(d)) await project.expand(d).catch(() => {});
        }
    }

    // -- Global hotkeys
    registerHotkeys({
        onSave: handleSave,
        onSaveAll: handleSaveAll,
        onNewRequest: handleNewRequest,
        onOpenProject: handleOpenProject,
        onCloseTab: handleCloseTab,
        onToggleProjectFocus: toggleProjectFocus,
        onToggleHistoryFocus: toggleHistoryFocus,
        onToggleSidebar: handleToggleSidebarHotkey,
    });

    // Tab switcher toggle, open-only, suppressed when no tabs are open
    setTabSwitcherToggle((reverse?: boolean) => {
        if (!tabSwitcherOpen && tabs.length > 0) {
            tabSwitcherReverse = reverse ?? false;
            tabSwitcherOpen = true;
        }
    });
</script>

<div class="flex flex-col h-screen">
    <TitleBar
        {activeFileName}
        projectName={project.name}
        {hasActiveHttpTab}
        {hasActiveFileTab}
        hasUnsavedTabs={hasUnsavedTabs()}
        onNewUntitled={handleNewUntitled}
        onNewInFile={handleNewInFile}
        onNewRequest={handleNewRequest}
        onOpenProject={handleOpenProject}
        onCloseProject={handleCloseProject}
        onCloseTab={handleCloseTab}
        onSave={handleSave}
        onSaveAll={handleSaveAll}
        onToggleProjectFocus={toggleProjectFocus}
        onToggleHistoryFocus={toggleHistoryFocus}
        {envDir}
        onOpenEnvFile={openEnvFile}
        onManageEnvs={openEnvSettings}
    />

    <div class="flex flex-1 overflow-hidden">
        {#if sidebarOpen}
            <div class="shrink-0 overflow-hidden" style="width: {sidebarWidth}px">
                {#if activePanel === "project"}
                    <ProjectSidebar
                        tree={project.tree}
                        projectName={project.name ?? ''}
                        {activeFilePath}
                        expanded={expandedProject}
                        loadingDirs={project.loadingDirs}
                        onToggleDir={toggleProjectDir}
                        onFileSelect={handleFileSelect}
                        onFileDblClick={handleFileDblClick}
                        onOpenProject={handleOpenProject}
                    />
                {:else}
                    <HistorySidebar
                        entries={history.entries}
                        onSelect={handleHistorySelect}
                        onDblClick={handleHistoryDblClick}
                        onClearAll={handleClearHistory}
                        onDelete={handleDeleteHistory}
                    />
                {/if}
            </div>

            <div
                role="presentation"
                class="w-1 bg-base-300 hover:bg-primary cursor-col-resize shrink-0 transition-colors"
                class:bg-primary={isDraggingSidebar}
                onmousedown={sidebarSplitterStart}
            ></div>
        {/if}

        <div
            class="flex flex-col flex-1 overflow-hidden"
            bind:this={mainPanelEl}
            tabindex="-1"
            class:select-none={isDragging || isDraggingSidebar}
        >
            {#if tabs.length > 0}
                <TabBar
                    {tabs}
                    {activeTabId}
                    onSelectTab={selectTab}
                    onCloseTab={closeTab}
                    onDblClickTab={makeTabPersistent}
                />
            {/if}

            {#if activeTab?.type === "http-file"}
                <MainEditorViewer
                    tab={activeTab}
                    {sending}
                    {reqError}
                    result={activeTab?.lastResult ?? null}
                    basePath={basePath}
                    projectPath={project.path}
                    onContentChange={handleContentChange}
                    onTabStateChange={handleTabStateChange}
                    onSend={handleSend}
                    {requestHeight}
                    onSplitterStart={splitterStart}
                />
            {:else if activeTab?.type === "file"}
                <MainEditorToolbar
                    fileName={activeTab.filePath
                        ? (project.path && activeTab.filePath.startsWith(project.path)
                            ? activeTab.filePath.slice(project.path.length).replace(/^[/\\]/, "")
                            : activeTab.label)
                        : activeTab.label}
                    tabType="file"
                    hasFileMode={!!activeTab.filePath && beepJsonKind(activeTab.filePath) !== null}
                    requests={[]}
                    activeRequestIdx={0}
                    viewMode={activeTab.filePath && beepJsonKind(activeTab.filePath) ? (activeTab.beepView ?? "file") : "code"}
                    onSelectRequest={() => {}}
                    onSetMode={(m) => {
                        if (activeTab && (m === "code" || m === "file")) activeTab.beepView = m;
                    }}
                    onSend={() => {}}
                />
                <div class="flex-1 min-h-0 overflow-hidden">
                    <FileViewer
                        fileName={activeTab.label}
                        filePath={activeTab.filePath}
                        content={activeTab.content ?? ""}
                        beepView={activeTab.beepView}
                        onBeepViewChange={(v) => {
                            if (activeTab) activeTab.beepView = v;
                        }}
                        language={activeTab.language ?? "text"}
                        languageManual={activeTab.languageManual}
                        onLanguageDetected={(lang) => {
                            if (activeTab) activeTab.language = lang;
                        }}
                        initialCursorPos={activeTab.cursorPos}
                        oncursorchange={(pos) => {
                            if (activeTab) activeTab.cursorPos = pos;
                        }}
                        onContentChange={handleContentChange}
                    />
                </div>
            {:else if activeTab?.type === "env-settings"}
                <div class="flex-1 min-h-0">
                    <EnvSettingsView
                        tab={activeTab}
                        onOpenFile={openEnvFile}
                        twinOf={(p) => tabs.find((t) => t.id !== ENV_TAB_ID && t.filePath === p)}
                        onSync={() => activeTab && syncSiblings(activeTab)}
                        onRenamed={retargetTabs}
                        onRemoved={dropTabsOf}
                    />
                </div>
            {:else if !project.path}
                <!-- No project + no tab - welcome state -->
                <WelcomeScreen
                    onNewRequest={handleNewRequest}
                    onOpenProject={handleOpenProject}
                />
            {/if}
        </div>
    </div>

    <StatusBar
        onToggleHistoryFocus={toggleHistoryFocus}
        onToggleProjectFocus={toggleProjectFocus}
        {activePanel}
        {sidebarOpen}
        hasProject={project.path !== null}
        response={activeTab?.lastResult?.response ?? request.response}
        loading={sending}
        error={reqError}
        language={activeTab?.type === "file"
            ? (activeTab.filePath && beepJsonKind(activeTab.filePath) && (activeTab.beepView ?? "file") === "file"
                ? null // `.beep` table view: no editor, no language
                : (activeTab.language ?? "text"))
            : activeTab?.type === "http-file" && activeTab.viewMode === "code"
              ? (activeTab.language ?? "http")
              : null}
        onLanguageSelect={(lang) => {
            if (!activeTab) return;
            activeTab.language = lang;
            activeTab.languageManual = true;
        }}
    />

    <TabSwitcherPopup
        open={tabSwitcherOpen}
        {tabs}
        {activeTabId}
        reverse={tabSwitcherReverse}
        onSelect={(id) => { selectTab(id); tabSwitcherOpen = false; }}
        onClose={() => { tabSwitcherOpen = false; }}
    />

    <GoToLinePopup />
    <PromptVarsDialog />
</div>

<svelte:window
    onmousemove={(e) => { splitterMove(e); sidebarSplitterMove(e); }}
    onmouseup={() => { splitterEnd(); sidebarSplitterEnd(); }}
/>
