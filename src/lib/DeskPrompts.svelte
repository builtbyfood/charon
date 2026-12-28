<script lang="ts">
  // The certificate, jump-host key and login prompts of a desktop-like tab
  // (DesktopPane, ConsolePane).
  import type { DeskLink } from "./desklink.svelte";
  let { link, title = "" }: { link: DeskLink; title?: string } = $props();
  const kind = $derived(link.open.kind);
</script>

{#if link.status === "cert" && link.cert}
  {@const cert = link.cert}
  <div class="prompt">
    {#if cert.changed}
      <div class="p-title danger">The certificate of <span class="mono">{cert.host}:{cert.port}</span> CHANGED</div>
      <div class="p-note">It is not the one you accepted before (<span class="mono">{cert.changed}</span>). {kind === "ilo" ? "An iLO makes a new one after a reset to defaults or when someone installs one" : "Windows hosts renew their own certificate now and then"}; anything else may mean the connection is being intercepted.</div>
    {:else}
      <div class="p-title">New certificate for <span class="mono">{cert.host}:{cert.port}</span></div>
    {/if}
    <div class="p-note">{cert.cert.subject}{cert.cert.self_signed ? " (self-signed)" : ` · issued by ${cert.cert.issuer}`}
      {#if cert.cert.not_after} · valid until {new Date(cert.cert.not_after * 1000).toLocaleDateString()}{#if cert.cert.not_after * 1000 < Date.now()} <span class="err">(expired)</span>{/if}{/if}</div>
    <div class="p-fp mono">SHA-256 {cert.cert.fingerprint}</div>
    <div class="p-btns">
      {#if link.certAnswered}<span class="dim">…</span>{/if}
      <button type="button" disabled={link.certAnswered} onclick={() => link.answerCert(false)}>Reject</button>
      <button type="button" class="primary" disabled={link.certAnswered} onclick={() => link.answerCert(true)}>{cert.changed ? "Replace & connect" : "Accept & save"}</button>
    </div>
  </div>
{/if}
{#if link.status === "hostkey" && link.hostkey}
  <div class="prompt">
    <div class="p-title">Unknown host key for the jump host <span class="mono">{link.hostkey.host}:{link.hostkey.port}</span></div>
    <div class="p-fp mono">{link.hostkey.key_type} {link.hostkey.fingerprint}</div>
    <div class="p-btns">
      <button type="button" onclick={() => link.answerHostKey(false)}>Reject</button>
      <button type="button" class="primary" onclick={() => link.answerHostKey(true)}>Accept &amp; save</button>
    </div>
  </div>
{/if}
{#if link.status === "auth"}
  <form class="auth" onsubmit={(e) => { e.preventDefault(); link.submitAuth(); }}>
    <input class="user" placeholder={kind === "rdp" ? "user or DOMAIN\\user" : kind === "ilo" ? "iLO user" : "user (if the server asks)"} bind:value={link.authUser} autocomplete="off" spellcheck="false" />
    <span class="who">@{link.info?.host ?? link.open.host ?? title}</span>
    <input type="password" placeholder="Password" bind:value={link.authPw} bind:this={link.pwEl} autocomplete="off" spellcheck="false" />
    {#if link.open.nodeId}
      <label class="save"><input type="checkbox" checked={link.saveAs !== ""} onchange={(e) => (link.saveAs = e.currentTarget.checked ? link.defaultSaveName : "")} /> save to vault as</label>
      <input class="name" placeholder="name" bind:value={link.saveAs} disabled={link.saveAs === ""} spellcheck="false" />
    {/if}
    <button type="submit" disabled={!link.authPw}>Connect</button>
    {#if link.authError}<span class="err">{link.authError}</span>{/if}
  </form>
{/if}

<style>
  .prompt { padding: 8px 10px; background: var(--bg-raised); border-top: 1px solid var(--line); display: flex; flex-direction: column; gap: 4px; font-size: 12px; }
  .p-title { color: var(--fg); font-weight: 600; }
  .p-title.danger { color: var(--danger); }
  .p-fp { color: var(--warn); font-size: 12px; word-break: break-all; }
  .p-note { color: var(--fg-dim); }
  .p-btns { display: flex; gap: 6px; justify-content: flex-end; align-items: center; }
  .auth { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 8px; background: var(--bg-raised); border-top: 1px solid var(--line); }
  .auth .who { font-family: var(--font-mono); color: var(--fg-dim); margin-left: -4px; }
  .auth input[type="password"] { width: 180px; font-family: var(--font-mono); }
  .auth .user { width: 170px; font-family: var(--font-mono); }
  .auth .save { display: flex; align-items: center; gap: 4px; color: var(--fg-dim); }
  .auth .name { width: 160px; font-family: var(--font-mono); }
  .auth .name:disabled { opacity: .4; }
  .err { color: var(--danger); }
  .dim { color: var(--fg-dim); }
  .mono { font-family: var(--font-mono); }
  .primary { border-color: var(--accent); }
</style>
