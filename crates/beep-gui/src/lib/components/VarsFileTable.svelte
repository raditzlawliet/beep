<script lang="ts">
    // File mode of a `.beep` env/vars JSON file: key/value form; edits rewrite the file text.
    import VarInput from "$lib/components/VarInput.svelte";
    import DeleteRowButton from "$lib/components/buttons/DeleteRowButton.svelte";
    import AddRowButton from "$lib/components/buttons/AddRowButton.svelte";
    import { EyeIcon, EyeOffIcon, LockIcon, LockOpenIcon } from "@lucide/svelte";
    import { app, environment } from "$lib/app-state.svelte";
    import { showToast } from "$lib/toast.svelte";
    import { parseVarsJson, serializeVarsJson, typedValue, VAR_KINDS, type VarKind, type VarsRow } from "$lib/vars/beep-files";

    interface Props {
        content: string;
        onchange: (content: string) => void;
        onShowCode: () => void;
        /** Env file path: enables secret rows (value in the OS secret store). Unset for collection vars. */
        secretFile?: string;
    }

    let { content, onchange, onShowCode, secretFile }: Props = $props();

    // Secret values by key (from the store, never from the file) + keys shown in clear.
    let secretValues = $state<Record<string, string>>({});
    let revealed = $state<Set<string>>(new Set());
    // Store values read for this file: turning secret off needs them (else it would write "").
    let secretsLoaded = $state(false);
    let _secretSeq = 0;

    async function loadSecrets(list: VarsRow[]) {
        const seq = ++_secretSeq;
        secretsLoaded = false;
        if (!secretFile) return;
        const keys = list.filter((r) => r.secret).map((r) => r.key);
        try {
            const values = await environment.getSecrets(secretFile, keys);
            if (seq === _secretSeq) {
                secretValues = values;
                secretsLoaded = true;
            }
        } catch (e) {
            showToast("Secret store", String(e));
        }
    }

    async function saveSecret(rawKey: string, value: string): Promise<boolean> {
        const key = rawKey.trim(); // the file key is written trimmed
        if (!secretFile || !key) return false;
        try {
            await environment.setSecret(secretFile, key, value);
            _secretSeq++; // a load started before this save must not overwrite it
            secretValues[key] = value;
            secretsLoaded = true;
            return true;
        } catch (e) {
            showToast("Secret not saved", String(e));
            return false;
        }
    }

    /** On: value moves to the store, the file keeps only the flag. Off: value back into the file. */
    async function toggleSecret(idx: number) {
        const r = rows[idx];
        const file = secretFile;
        if (r.secret) {
            if (!secretsLoaded) return showToast("Secret", "Stored value not loaded yet");
            updateRow(idx, { secret: false, kind: "string", value: secretValues[r.key.trim()] ?? "" });
        } else if (r.key.trim() === "") {
            showToast("Secret", "Set a key first");
        } else if ((await saveSecret(r.key, r.value)) && rows[idx] === r && secretFile === file) {
            // row unchanged while saving (not edited / removed / other file)
            updateRow(idx, { secret: true, kind: "string", value: "" });
        }
    }

    let rows = $state<VarsRow[]>([]);
    let error = $state<string | null>(null);
    // Last text we parsed or wrote - skip re-parsing our own edits.
    let _last: string | null = null;
    let _lastFile: string | undefined;

    $effect(() => {
        if (content === _last && secretFile === _lastFile) return;
        if (secretFile !== _lastFile) {
            secretValues = {};
            revealed = new Set();
        }
        _last = content;
        _lastFile = secretFile;
        const parsed = parseVarsJson(content, !!secretFile);
        if (typeof parsed === "string") {
            error = parsed;
        } else {
            error = null;
            rows = parsed;
            loadSecrets(parsed);
        }
    });

    function emit() {
        const eol = content.includes("\r\n") ? "\r\n" : "\n";
        const text = serializeVarsJson(rows, eol);
        _last = text;
        onchange(text);
    }

    function updateRow(idx: number, patch: Partial<VarsRow>) {
        rows[idx] = { ...rows[idx], ...patch };
        emit();
    }

    function changeKind(idx: number, kind: VarKind) {
        const v = rows[idx].value.trim();
        // empty / plain text has no valid object form; start from `{}`
        updateRow(idx, kind === "object" && !v.startsWith("{") && !v.startsWith("[") ? { kind, value: "{}" } : { kind });
    }

    function removeRow(idx: number) {
        rows.splice(idx, 1);
        emit();
    }

    function addRow() {
        rows = [...rows, { key: "", value: "", enabled: true, description: "", kind: "string" }];
    }
</script>

{#snippet lockButton(i: number, row: VarsRow)}
    {#if secretFile}
        {@const tip = row.secret ? "Secret: stored on this machine, click to change store in the file" : "Make secret: store on this machine"}
        <button class="btn btn-ghost btn-xs shrink-0 tooltip {i === 0 ? 'tooltip-bottom' : 'tooltip-top'} {row.secret ? 'text-warning' : 'opacity-50 hover:opacity-100'}"
            aria-label={row.secret ? "Turn off secret" : "Make secret"} aria-pressed={row.secret}
            onclick={() => toggleSecret(i)}>
            {#if row.secret}<LockIcon class="w-3 h-3" />{:else}<LockOpenIcon class="w-3 h-3" />{/if}
            <div class="tooltip-content text-xs">{tip}</div>
        </button>
    {/if}
{/snippet}

{#if error}
    <div class="p-4 text-sm flex flex-col items-start gap-2">
        <span class="text-error">Invalid JSON: {error}</span>
        <button class="btn btn-xs" onclick={onShowCode}>Open code view</button>
    </div>
{:else}
    {#if secretFile && app.constants?.secret_store_weak && rows.some((r) => r.secret)}
        <div class="px-2 py-1 text-xs text-warning">
            No OS secret store: secrets are kept in a machine-id encrypted file (weaker; anyone on this machine can decrypt).
        </div>
    {/if}
    <table class="table table-xs table-pin-rows table-fixed w-full">
        <thead>
            <tr>
                <th class="w-8"></th>
                <!-- table-fixed: w-8 columns stay exact, the 4 auto columns share the rest; Value spans 2 -> key : value : description = 1 : 2 : 1 -->
                <th class="text-xs">Key</th>
                <th class="text-xs" colspan="2">Value</th>
                <th class="text-xs">Description</th>
                <!-- action column: just fits the delete button (td p-0) -->
                <th class="w-8"></th>
            </tr>
        </thead>
        <tbody>
            {#each rows as row, i (i)}
                <tr class="group hover:bg-base-300 divide-x divide-base-content/10" class:opacity-50={!row.enabled}>
                    <td class="text-center p-0">
                        <input type="checkbox" class="checkbox checkbox-xs" checked={row.enabled}
                            disabled={row.kind === "other"}
                            aria-label="Enabled"
                            onchange={(e) => updateRow(i, { enabled: (e.target as HTMLInputElement).checked })} />
                    </td>
                    <td>
                        <!-- secret key is read-only: its stored value is keyed by name (turn secret off to rename) -->
                        <input class="input input-ghost input-xs w-full font-mono p-0"
                            placeholder="Key" value={row.key} readonly={row.secret}
                            oninput={(e) => updateRow(i, { key: (e.target as HTMLInputElement).value })} />
                    </td>
                    <td colspan="2" class="pr-0">
                        {#if row.secret}
                            {@const shown = revealed.has(row.key)}
                            <div class="flex items-center">
                                <input class="input input-ghost input-xs flex-1 min-w-0 font-mono p-0"
                                    type={shown ? "text" : "password"} autocomplete="off"
                                    placeholder="Not set on this machine" aria-label="Secret value"
                                    value={secretValues[row.key] ?? ""}
                                    onchange={(e) => saveSecret(row.key, (e.target as HTMLInputElement).value)} />
                                <button class="btn btn-ghost btn-xs shrink-0 opacity-0 group-hover:opacity-100 tooltip {i === 0 ? 'tooltip-bottom' : 'tooltip-top'}"
                                    aria-label={shown ? "Hide value" : "Show value"}
                                    onclick={() => {
                                        const s = new Set(revealed);
                                        if (shown) s.delete(row.key); else s.add(row.key);
                                        revealed = s;
                                    }}>
                                    {#if shown}<EyeOffIcon class="w-3 h-3" />{:else}<EyeIcon class="w-3 h-3" />{/if}
                                    <div class="tooltip-content text-xs">{shown ? "Hide value" : "Show value"}</div>
                                </button>
                                {@render lockButton(i, row)}
                            </div>
                        {:else if row.kind === "other"}
                            <span class="font-mono text-xs opacity-50 tooltip tooltip-top" data-tip="null or an object without &quot;value&quot;">
                                {row.value} (ignored by Beep)
                            </span>
                        {:else}
                            {@const invalid = typedValue(row) === null}
                            <div class="flex items-center">
                                <div class="flex-1 min-w-0" class:tooltip={invalid} class:tooltip-top={invalid}
                                    data-tip={invalid ? `Not a valid ${row.kind} - saved as string until valid` : undefined}>
                                    <VarInput class="input input-ghost input-xs w-full font-mono p-0 {invalid ? 'underline decoration-wavy decoration-error' : ''}"
                                        placeholder="Value" value={row.value}
                                        oninput={(v) => updateRow(i, { value: v })} />
                                </div>
                                <select class="select select-ghost select-xs w-18 shrink-0 ps-1 pe-5 opacity-60 hover:opacity-100"
                                    aria-label="Value type" value={row.kind}
                                    onchange={(e) => changeKind(i, (e.target as HTMLSelectElement).value as VarKind)}>
                                    {#each VAR_KINDS as k (k)}
                                        <option value={k}>{k}</option>
                                    {/each}
                                </select>
                                {@render lockButton(i, row)}
                            </div>
                        {/if}
                    </td>
                    <td>
                        {#if row.kind !== "other"}
                            <input class="input input-ghost input-xs w-full p-0"
                                placeholder="Description" value={row.description}
                                oninput={(e) => updateRow(i, { description: (e.target as HTMLInputElement).value })} />
                        {/if}
                    </td>
                    <td class="text-center p-0">
                        <DeleteRowButton label="Delete variable" onclick={() => removeRow(i)} />
                    </td>
                </tr>
            {/each}
            <tr>
                <td class="p-0" colspan="6">
                    <AddRowButton onclick={addRow} text="Add variable" />
                </td>
            </tr>
        </tbody>
    </table>
{/if}
