<script lang="ts">
  // A desktop-like tab that isn't connected: disconnected by the user, or ended by
  // itself, with the ways back (DesktopPane, ConsolePane).
  import type { DeskLink } from "./desklink.svelte";
  let { link, active, onreconnect }: { link: DeskLink; active: boolean; onreconnect: () => void } = $props();
  let btn = $state<HTMLButtonElement | null>(null);
  // Enter connects again: the button has the keyboard while the tab is the visible one.
  $effect(() => { if (active && link.off) btn?.focus({ preventScroll: true }); });
</script>

{#if link.off}
  <p>Disconnected{link.offByAgent ? " by the agent that opened it" : ""}</p>
  {#if link.offNote}<p class="err">{link.offNote}</p>{/if}
  <p><button type="button" class="primary" bind:this={btn} onclick={onreconnect}>Reconnect</button></p>
  <p class="dim">or press Enter</p>
{:else}
  <p class="err">{link.message || "disconnected"}</p>
  {#if link.retry}<p class="dim">{link.retryLine} <button type="button" onclick={() => link.giveUp()}>Cancel</button></p>{/if}
  <p><button type="button" onclick={onreconnect}>{link.retry ? "Reconnect now" : "Reconnect"}</button></p>
{/if}

<style>
  p { text-align: center; }
  .err { color: var(--danger); max-width: 70ch; }
  .dim { color: var(--fg-dim); }
  .primary { border-color: var(--accent); }
</style>
