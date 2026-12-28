<script lang="ts">
  // Send text: type a text, or a vault password, into an iLO console as key presses.
  // Nothing is sent before Send. A vault password is read and typed in Rust; this box
  // only knows its name.
  import { onDestroy, onMount } from "svelte";
  import { desktopType, desktopTypeCheck, desktopTypeStop, vaultList, type DesktopSettings, type KeyLayout, type SecretMeta, type TextCheck } from "./api";

  let { sid, settings, typing, onclose }: {
    sid: string;
    settings: DesktopSettings;
    typing: { sent: number; total: number } | null;
    onclose: () => void;
  } = $props();

  let text = $state("");
  /** A vault credential instead of the text. */
  let credential = $state("");
  let creds = $state<SecretMeta[]>([]);
  // svelte-ignore state_referenced_locally
  let layout = $state<KeyLayout>(settings.key_layout ?? "us");
  // svelte-ignore state_referenced_locally
  let delay = $state<number | null>(settings.key_delay_ms ?? 15);
  let check = $state<TextCheck | null>(null);
  let busy = $state(false);
  let error = $state("");
  let el = $state<HTMLTextAreaElement | null>(null);

  $effect(() => {
    const t = text, l = layout;
    check = null;
    if (!t || credential) return;
    const timer = setTimeout(async () => {
      const c = await desktopTypeCheck(t, l).catch((e) => { error = String(e); return null; });
      if (t === text && l === layout) check = c;
    }, 120);
    return () => clearTimeout(timer);
  });
  const delayOk = $derived(typeof delay === "number" && Number.isInteger(delay) && delay >= 0 && delay <= 1000);
  const ready = $derived(!busy && delayOk && (credential !== "" || (!!check && check.keys > 0 && !check.unsupported.length && !check.too_long)));
  const shown = (c: string) => (/[\p{L}\p{N}\p{P}\p{S}]/u.test(c) ? c : `U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`);

  async function send() {
    if (!ready) return;
    busy = true; error = "";
    try {
      const r = await desktopType({ id: sid, layout, delay_ms: delay ?? undefined, ...(credential ? { credential } : { text }) });
      if (r.cancelled) error = credential ? "cancelled" : `cancelled after ${r.sent} of ${r.total} keys`;
      else { text = ""; onclose(); }
    } catch (e) { error = String(e); }
    busy = false;
  }
  const cancel = () => { desktopTypeStop(sid).catch(() => {}); };
  function onkeydown(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    e.stopPropagation();
    if (busy) cancel(); else onclose();
  }

  onMount(() => {
    el?.focus();
    vaultList().then((l) => (creds = l.filter((c) => c.kind === "password"))).catch(() => {}); // locked: the text box still works
  });
  onDestroy(() => { text = ""; });
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="send" role="group" aria-label="Send text" {onkeydown}>
  {#if credential}
    <div class="masked mono" aria-label="Password from the vault">••••••••••••</div>
  {:else}
    <textarea bind:this={el} bind:value={text} rows="4" class="mono" placeholder="Text to type into the console" spellcheck="false" autocomplete="off" disabled={busy}></textarea>
  {/if}
  <div class="row">
    {#if creds.length}
      <label>Vault password
        <select bind:value={credential} disabled={busy}>
          <option value="">(none, use the text)</option>
          {#each creds as c (c.name)}<option value={c.name}>{c.name}</option>{/each}
        </select>
      </label>
    {/if}
    <label title="The layout set on the server, not on this computer">Server's keyboard
      <select bind:value={layout} disabled={busy}><option value="us">US</option><option value="uk">UK</option></select>
    </label>
    <label>Delay <input type="number" min="0" max="1000" bind:value={delay} disabled={busy} class="mono" /> ms</label>
    <span class="spacer"></span>
    {#if busy}
      <span class="dim">{typing && !credential ? `${typing.sent} of ${typing.total}` : "typing…"}</span>
      <button type="button" onclick={cancel}>Cancel</button>
    {:else}
      <button type="button" onclick={onclose}>Close</button>
      <button type="button" class="primary" disabled={!ready} onclick={send}>Send</button>
    {/if}
  </div>
  {#if check && !credential}
    <div class="dim">{check.keys} key{check.keys === 1 ? "" : "s"}</div>
    {#if check.newlines}<div class="warn">{check.newlines} line break{check.newlines === 1 ? "" : "s"}: each one presses Enter, so a command line runs at once.</div>{/if}
    {#if check.unsupported.length}<div class="err">No key for: <span class="mono">{check.unsupported.map(shown).join("  ")}</span></div>{/if}
    {#if check.too_long}<div class="err">Too long to type.</div>{/if}
  {/if}
  {#if error}<div class="err">{error}</div>{/if}
</div>

<style>
  .send { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; background: var(--bg-raised); border-top: 1px solid var(--line); font-size: 12px; }
  textarea { width: 100%; box-sizing: border-box; resize: vertical; min-height: 40px; max-height: 40vh; }
  .masked { padding: 6px 8px; border: 1px solid var(--line); color: var(--fg-dim); letter-spacing: 2px; }
  .row { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; }
  .row label { display: flex; align-items: center; gap: 5px; color: var(--fg-dim); }
  .row input { width: 60px; }
  .spacer { flex: 1; }
  .mono { font-family: var(--font-mono); }
  .dim { color: var(--fg-dim); } .warn { color: var(--warn); } .err { color: var(--danger); }
  .primary { border-color: var(--accent); }
</style>
