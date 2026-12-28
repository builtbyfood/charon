<script lang="ts">
  // The AGENT CONTROL banner of a desktop-like tab (DesktopPane, ConsolePane).
  import type { DeskLink } from "./desklink.svelte";
  let { link }: { link: DeskLink } = $props();
</script>

{#if link.granted}
  <div class="agent" role="alert">
    <span class="tag">AGENT CONTROL</span>
    <span class="msg">An MCP agent can click and type on this desktop{link.grantLeft ? ` (${link.grantLeft})` : " until you revoke it or close the tab"}.</span>
    <button type="button" class="revoke" onclick={() => link.revoke()}>Revoke</button>
  </div>
{/if}

<style>
  .agent { display: flex; align-items: center; gap: 8px; padding: 5px 10px; background: color-mix(in srgb, var(--danger) 22%, var(--bg-raised)); border-bottom: 2px solid var(--danger); font-size: 12px; color: var(--fg); }
  .tag { font-weight: 700; color: var(--danger); letter-spacing: .04em; }
  .msg { margin-right: auto; }
  .revoke { border-color: var(--danger); color: var(--fg); }
</style>
