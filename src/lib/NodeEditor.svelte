<script lang="ts">
  // Create/edit panel for hosts and folders. Inherited values from the folder
  // chain show as grey placeholders so it is obvious what leaving a field blank means.
  import { onMount } from "svelte";
  import { defaultPort, isDesktopKind } from "./kinds";
  import { getProfile, serialListPorts, type Node, type Settings, type SecretMeta, type PortInfo } from "./api";
  import { formFromSettings, settingsFromForm } from "./nodeform";
  import { TYPES, dropped, jumpBlock, switchNotes, switchType, type Memory, type SwitchContext } from "./changetype";
  import { PALETTE } from "./tree";
  import { emptyRow, flag, isLoopback, label as fwdLabel, newId } from "./forwards";
  import FontPicker from "./FontPicker.svelte";
  import { open as pickOpen } from "@tauri-apps/plugin-dialog";

  let { node, nodes, inherited, creds, isNew, onsave, oncancel }: {
    node: Node;
    /** The whole tree: who uses this connection as a jump host. */
    nodes: Node[];
    inherited: Settings;
    creds: SecretMeta[];
    isNew: boolean;
    onsave: (n: Node) => void;
    oncancel: () => void;
  } = $props();

  // The parent remounts this component per node ({#key}), so snapshotting the
  // initial props into local form state is intentional.
  // svelte-ignore state_referenced_locally
  const isFolder = node.kind === "folder";
  // svelte-ignore state_referenced_locally
  const s = node.settings;
  // svelte-ignore state_referenced_locally
  let kind = $state<Node["kind"]>(node.kind);
  const isLocal = $derived(kind === "local");
  const isSerial = $derived(kind === "serial");
  const isDesktop = $derived(isDesktopKind(kind));
  /** Fields the panel hides for the current type. */
  const isSsh = $derived(!isFolder && !isLocal && !isSerial && !isDesktop);
  /** Has a host to reach (SSH, RDP, VNC, iLO). */
  const isRemote = $derived(isSsh || isDesktop);
  const inhResize = $derived(`inherit: ${inherited.desktop?.resize ?? "dynamic"}`);

  // Form state: strings for text inputs, "" = inherit. Mapping lives in nodeform.ts.
  // svelte-ignore state_referenced_locally
  let name = $state(node.name);
  const f = $state(formFromSettings(s));
  let ports = $state<PortInfo[]>([]);
  const BAUDS = [1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
  async function refreshPorts() { try { ports = await serialListPorts(); } catch { ports = []; } }
  onMount(() => { if (kind === "serial") refreshPorts(); });
  let error = $state("");

  const credMissing = $derived(f.credential !== "" && !creds.some((c) => c.name === f.credential));
  const inhCred = $derived(inherited.credential ? `inherit: ${inherited.credential}` : "none");
  const inhShell = $derived(`inherit: ${inherited.shell_integration === false ? "off" : "on"}`);
  // The tier a connection has when it sets none: the folder's, else the settings'.
  // Until those are read, "trusted": then a narrower tier is kept rather than widened.
  let tiers = $state<{ all: string; local: string } | null>(null);
  onMount(() => { getProfile().then((p) => (tiers = { all: p.mcp.default_tier || "read", local: p.local?.mcp_tier || "read" })).catch(() => {}); });
  const defaultTier = (k: Node["kind"]) => inherited.mcp_tier ?? (tiers ? (k === "local" ? tiers.local : tiers.all) : "trusted");
  const inhMcp = $derived(`inherit: ${tiers || inherited.mcp_tier ? defaultTier(kind) : "read"}`);

  // Changing the type. Every field stays in the form, so switching back brings it back.
  let memory = $state.raw<Memory>({});
  const cx: SwitchContext = {
    get folderPort() { return inherited.port; },
    secretKind: (name) => creds.find((c) => c.name === name)?.kind,
    defaultTier,
  };
  function setKind(to: Node["kind"]) {
    memory = switchType(f, kind, to, memory, cx);
    kind = to;
    error = "";
    if (to === "serial" && !ports.length) refreshPorts();
  }
  const notes = $derived(switchNotes(node, isNew, f, kind, memory, cx));
  const gone = $derived(isNew ? [] : dropped(node, f, kind));
  const blocked = $derived(isNew ? null : jumpBlock(nodes, node, kind));
  const inhDrives = $derived(inherited.desktop?.drives?.length ? inherited.desktop.drives.map((d) => d.name).join(", ") : "none");

  // Forwards from the folders (minus those a folder switched off); this node can switch them off too.
  const inhFwds = $derived((inherited.forwards ?? []).filter((x) => !(inherited.forwards_off ?? []).includes(x.id)));
  function setOff(id: string, off: boolean) {
    f.forwardsOff = off ? [...new Set([...f.forwardsOff, id])] : f.forwardsOff.filter((x) => x !== id);
  }

  /** RDP shared folders: pick a folder for row `i` (its name defaults to the folder's). */
  async function browseDrive(i: number) {
    const r = await pickOpen({ directory: true, title: "Folder to share with the remote desktop" }).catch(() => null);
    if (typeof r !== "string" || !f.drives) return;
    f.drives[i].path = r;
    if (!f.drives[i].name.trim()) f.drives[i].name = r.split(/[\\/]/).filter(Boolean).pop()?.replace(/:$/, "") || "Share";
  }

  function submit(e: SubmitEvent) {
    e.preventDefault();
    error = "";
    if (blocked) return; // the form says why
    const n = name.trim() || (isRemote ? f.host.trim() : isSerial ? f.serialPort.trim() : ""); // hosts default to their address
    if (!n) { error = "name is required"; return; }
    if (isRemote && !f.host.trim() && !inherited.host) { error = "host is required (nothing inherited)"; return; }
    const r = settingsFromForm(f, kind);
    if (!r.ok) { error = r.error; return; }
    onsave({ ...node, kind, name: n, settings: r.settings });
  }
  function onkeydown(e: KeyboardEvent) { if (e.key === "Escape") oncancel(); }
</script>

<svelte:window {onkeydown} />

<div class="backdrop" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) oncancel(); }}>
  <form class="dialog" onsubmit={submit}>
    <h2>{isNew ? "New" : "Edit"} {isFolder ? "folder" : isLocal ? "local terminal" : isSerial ? "serial console" : kind === "rdp" ? "RDP desktop" : kind === "vnc" ? "VNC desktop" : kind === "ilo" ? "iLO console" : "host"}</h2>

    {#if !isFolder}
      <label>Type
        <select value={kind} onchange={(e) => setKind(e.currentTarget.value as Node["kind"])}>
          {#each TYPES as t (t.kind)}<option value={t.kind}>{t.label}</option>{/each}
        </select>
      </label>
      {#each notes as n (n)}<p class="note">{n}</p>{/each}
      {#if blocked}<p class="err">{blocked}</p>{/if}
    {/if}

    <label>Name
      <!-- svelte-ignore a11y_autofocus -->
      <input bind:value={name} autofocus spellcheck="false" placeholder={isRemote ? "defaults to host" : isSerial ? "defaults to port" : ""} />
    </label>

    {#if isSerial}
      <label>Port
        <div class="portrow">
          <input bind:value={f.serialPort} list="charon-serial-ports" placeholder={ports.length ? "pick or type" : "COM3, /dev/ttyUSB0"} spellcheck="false" class="mono" />
          <datalist id="charon-serial-ports">
            {#each ports as p (p.name)}<option value={p.name}>{p.description}</option>{/each}
          </datalist>
          <button type="button" onclick={refreshPorts} title="Rescan ports">↻</button>
        </div>
        {#if ports.length}
          <span class="dim">{ports.map((p) => p.description ? `${p.name} (${p.description})` : p.name).join(", ")}</span>
        {/if}
      </label>
      <div class="four">
        <label>Baud
          <input bind:value={f.baud} list="charon-bauds" inputmode="numeric" class="mono" />
          <datalist id="charon-bauds">{#each BAUDS as b (b)}<option value={b}></option>{/each}</datalist>
        </label>
        <label>Data bits
          <select bind:value={f.dataBits}>{#each ["8", "7", "6", "5"] as d (d)}<option value={d}>{d}</option>{/each}</select>
        </label>
        <label>Parity
          <select bind:value={f.parity}><option value="none">none</option><option value="even">even</option><option value="odd">odd</option></select>
        </label>
        <label>Stop bits
          <select bind:value={f.stopBits}><option value="1">1</option><option value="2">2</option></select>
        </label>
      </div>
    {/if}

    {#if isLocal}
      <label>Program <span class="dim">blank = pwsh → powershell → cmd (Windows), $SHELL → bash (Linux)</span>
        <input bind:value={f.shell} placeholder="e.g. wsl.exe, pwsh.exe, /bin/zsh" spellcheck="false" class="mono" />
      </label>
      <label>Start directory
        <input bind:value={f.cwd} placeholder="home" spellcheck="false" class="mono" />
      </label>
    {:else if isRemote}
      <label>Host
        <input bind:value={f.host} placeholder={inherited.host ?? ""} spellcheck="false" class="mono" />
      </label>
    {/if}

    <div class="two" hidden={!isRemote && !isFolder}>
      <label>User
        <input bind:value={f.user} placeholder={inherited.user ?? (kind === "vnc" ? "(if the server asks)" : kind === "ilo" ? "iLO user" : isDesktop ? "e.g. alice (domain below)" : "(current user)")} spellcheck="false" class="mono" />
      </label>
      <label>Port
        <input bind:value={f.port} placeholder={String(inherited.port ?? defaultPort(kind))} inputmode="numeric" class="mono" />
      </label>
    </div>

    {#if kind === "ilo"}
      <div class="two">
        <label>Steady keys <span class="dim">stops one key press typing many characters</span>
          <select bind:value={f.steady} class:inh={f.steady === ""}>
            <option value="">(inherit: {inherited.desktop?.steady_keys === false ? "off" : "on"})</option>
            <option value="true">on</option>
            <option value="false">off (as the iLO's page sends them)</option>
          </select>
        </label>
        <label>Key hold <span class="dim">ms; 0 = down and up together</span>
          <input bind:value={f.keyHold} placeholder={String(inherited.desktop?.key_hold_ms ?? 10)} inputmode="numeric" class="mono" />
        </label>
      </div>
      <div class="two">
        <label>Send text: layout <span class="dim">as set on the server</span>
          <select bind:value={f.keyLayout} class:inh={f.keyLayout === ""}>
            <option value="">(inherit: {(inherited.desktop?.key_layout ?? "us").toUpperCase()})</option>
            <option value="us">US</option>
            <option value="uk">UK</option>
          </select>
        </label>
        <label>Send text: delay <span class="dim">ms after each key</span>
          <input bind:value={f.keyDelay} placeholder={String(inherited.desktop?.key_delay_ms ?? 15)} inputmode="numeric" class="mono" />
        </label>
      </div>
    {/if}
    {#if (isDesktop && kind !== "ilo") || isFolder}
      <div class="two">
        {#if kind !== "vnc"}
          <label>Domain <span class="dim">RDP (NLA)</span>
            <input bind:value={f.domain} placeholder={inherited.desktop?.domain ?? "none"} spellcheck="false" class="mono" />
          </label>
        {/if}
        <label>Desktop size
          <select bind:value={f.resize} class:inh={f.resize === ""}>
            <option value="">({inhResize})</option>
            <option value="dynamic">follow the pane</option>
            <option value="fit">scale to fit</option>
            <option value="fixed">fixed size</option>
          </select>
        </label>
      </div>
      {#if (f.resize || inherited.desktop?.resize) === "fixed"}
        <div class="two">
          <label>Width <input bind:value={f.width} placeholder={String(inherited.desktop?.width ?? 1920)} inputmode="numeric" class="mono" /></label>
          <label>Height <input bind:value={f.height} placeholder={String(inherited.desktop?.height ?? 1080)} inputmode="numeric" class="mono" /></label>
        </div>
      {/if}
      {#if kind !== "vnc"}
        <div class="field">
          <span>Shared folders <span class="dim">RDP: local folders the remote sees as drives</span></span>
          {#if f.drives === null}
            <div class="drow"><span class="inhv">inherit: {inhDrives}</span>
              <button type="button" onclick={() => (f.drives = (inherited.desktop?.drives ?? []).map((d) => ({ ...d })))}>Set here</button></div>
          {:else}
            {#each f.drives as d, i (i)}
              <div class="drow">
                <input class="dname" bind:value={d.name} placeholder="name" spellcheck="false" aria-label="Drive name" />
                <input class="mono dpath" bind:value={d.path} placeholder="folder" spellcheck="false" aria-label="Folder" />
                <button type="button" onclick={() => browseDrive(i)} title="Pick the folder">…</button>
                <label class="ro" title="The remote can read but not change, add or delete files"><input type="checkbox" bind:checked={d.read_only} /> read-only</label>
                <button type="button" onclick={() => f.drives!.splice(i, 1)} aria-label="Remove {d.name || 'folder'}">✕</button>
              </div>
            {/each}
            <div class="drow">
              <button type="button" onclick={() => { f.drives!.push({ name: "", path: "", read_only: false }); browseDrive(f.drives!.length - 1); }}>Add folder…</button>
              <button type="button" onclick={() => (f.drives = null)}>Inherit</button>
              {#if f.drives.length && f.drives.some((x) => !x.read_only)}<span class="warn">the remote can change and delete files in read-write folders</span>{/if}
            </div>
          {/if}
        </div>
      {/if}
      {#if kind !== "rdp"}
        <label>View only <span class="dim">VNC: show the desktop, send no input</span>
          <select bind:value={f.viewOnly} class:inh={f.viewOnly === ""}>
            <option value="">(inherit: {inherited.desktop?.view_only ? "on" : "off"})</option>
            <option value="true">on</option>
            <option value="false">off</option>
          </select>
        </label>
      {/if}
    {/if}

    <label hidden={!isRemote && !isFolder && !isLocal}>{isLocal ? "Credential (sudo password, Unix)" : "Credential"}
      <select bind:value={f.credential} class:inh={f.credential === ""}>
        <option value="">({inhCred})</option>
        {#each creds as c (c.name)}<option value={c.name}>{c.name}</option>{/each}
        {#if credMissing}<option value={f.credential}>{f.credential} (missing from vault)</option>{/if}
      </select>
    </label>

    <label hidden={!isSsh && !isFolder}>Shell <span class="dim">blank = the account's login shell; the tab's shell menu lists what the host has</span>
      <input bind:value={f.remoteShell} list="charon-shells" placeholder={inherited.remote_shell ?? "login shell"} spellcheck="false" class="mono" />
      <datalist id="charon-shells">{#each ["bash", "zsh", "fish", "sh", "ksh", "pwsh", "powershell", "cmd"] as s (s)}<option value={s}></option>{/each}</datalist>
    </label>

    <label hidden={!isRemote && !isFolder}>Jump host
      <input bind:value={f.jump} placeholder={inherited.jump_host ?? "saved host name, or user@bastion:port"} spellcheck="false" class="mono" />
    </label>

    {#if isSsh || isFolder}
      <div class="field">
        <span>Port forwards <span class="dim">-L: this machine listens, the server connects · -R: the server listens · -D: SOCKS5 proxy · auto: start with the session</span></span>
        {#each inhFwds as fw (fw.id)}
          {@const off = f.forwardsOff.includes(fw.id)}
          <div class="frow inhrow" class:off title="From a folder: edit it there">
            <span class="kflag">{flag(fw.kind)}</span><span class="mono flabel">{fwdLabel(fw)}</span>
            {#if fw.auto}<span class="dim">auto</span>{/if}
            <label class="ro" title="Switch this inherited forward off for {isFolder ? 'everything in this folder' : 'this host'}"><input type="checkbox" checked={!off} onchange={(e) => setOff(fw.id, !e.currentTarget.checked)} /> on</label>
          </div>
        {/each}
        {#each f.forwards as r, i (r.id)}
          <div class="frow">
            <select bind:value={r.kind} aria-label="Forward type" class="fkind">
              <option value="local">-L local</option>
              <option value="remote">-R remote</option>
              <option value="dynamic">-D SOCKS</option>
            </select>
            <input class="mono fbind" bind:value={r.bind} placeholder="127.0.0.1" spellcheck="false" aria-label="Listen address"
              title={r.kind === "remote" ? "Address the server listens on" : "Address this machine listens on"} />
            <input class="mono fport" bind:value={r.port} placeholder="port" inputmode="numeric" aria-label="Listen port" />
            {#if r.kind !== "dynamic"}
              <span class="dim">→</span>
              <input class="mono fhost" bind:value={r.host} placeholder={r.kind === "remote" ? "host (from here)" : "host (from the server)"} spellcheck="false" aria-label="Target host" />
              <input class="mono fport" bind:value={r.hostPort} placeholder="port" inputmode="numeric" aria-label="Target port" />
            {/if}
            <label class="ro"><input type="checkbox" bind:checked={r.auto} /> auto</label>
            <button type="button" title="Duplicate" aria-label="Duplicate forward" onclick={() => f.forwards.splice(i + 1, 0, { ...r, id: newId(), port: "" })}>⧉</button>
            <button type="button" aria-label="Remove forward" onclick={() => f.forwards.splice(i, 1)}>✕</button>
          </div>
          {#if r.bind.trim() && !isLoopback(r.bind)}
            <span class="warn">exposes this forward to your network{r.kind === "remote" ? " (the server's; sshd needs GatewayPorts clientspecified or yes, or it binds 127.0.0.1)" : ""}</span>
          {/if}
        {/each}
        <div class="frow"><button type="button" onclick={() => f.forwards.push(emptyRow())}>Add forward</button></div>
      </div>
    {/if}

    <div class="field">
      <span>Colour</span>
      <div class="swatches">
        <button type="button" class="sw none" class:sel={f.color === ""} title={inherited.color ? `inherit ${inherited.color}` : "none"}
          style:--sw={inherited.color ?? "transparent"} onclick={() => (f.color = "")}>×</button>
        {#each PALETTE as c (c)}
          <button type="button" class="sw" class:sel={f.color === c} style:--sw={c} title={c} onclick={() => (f.color = c)} aria-label={c}></button>
        {/each}
        <input type="color" value={f.color || inherited.color || "#6aa2ff"} oninput={(e) => (f.color = e.currentTarget.value)} title="Custom" />
      </div>
    </div>

    <div class="field" hidden={isDesktop}>
      <span>Terminal font <span class="dim">blank = {inherited.font || inherited.font_size ? "inherit from the folder" : "the profile's (Settings → Appearance)"}</span></span>
      <FontPicker bind:family={f.font} bind:size={f.fontSize} inheritFamily={inherited.font} inheritSize={inherited.font_size}
        placeholder={inherited.font ? undefined : "profile default"} />
    </div>

    <label>Tags
      <input bind:value={f.tags} placeholder={inherited.tags?.join(", ") ?? "prod, web"} spellcheck="false" />
    </label>

    <label hidden={isDesktop}>Startup commands <span class="dim">one per line, run after the shell is up</span>
      <textarea bind:value={f.startup} rows="2" placeholder={inherited.startup?.join("\n") ?? ""} spellcheck="false" class="mono"></textarea>
    </label>

    <div class="two">
      <label hidden={isDesktop}>Shell integration
        <select bind:value={f.shellInt} class:inh={f.shellInt === ""}>
          <option value="">({inhShell})</option>
          <option value="true">on</option>
          <option value="false">off</option>
        </select>
      </label>
      <label>MCP tier
        <select bind:value={f.mcp} class:inh={f.mcp === ""}>
          <option value="">({inhMcp})</option>
          <option value="read">read</option>
          <option value="exec-approve">exec-approve</option>
          <option value="trusted">trusted</option>
        </select>
      </label>
      {#if (f.mcp || inherited.mcp_tier) === "trusted"}
        <label class="check" title="Let a trusted MCP run_command auto-answer this host's '[sudo] password for <login user>:' prompt with the saved password. Never a bare 'Password:'. The password is never shown or logged.">
          <input type="checkbox" bind:checked={f.mcpSudo} /> allow MCP sudo password
        </label>
      {/if}
    </div>

    {#if gone.length}<p class="note">Save drops: {gone.join(", ")}.</p>{/if}
    {#if blocked}<p class="err" role="alert">{blocked}</p>{/if}
    {#if error}<p class="err" role="alert">{error}</p>{/if}
    <div class="row">
      <button type="button" onclick={oncancel}>Cancel</button>
      <button type="submit" class="primary" disabled={!!blocked}>{isNew ? "Create" : "Save"}</button>
    </div>
  </form>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: var(--overlay); display: grid; place-content: center; z-index: 10; }
  .dialog { background: var(--bg-raised); border: 1px solid var(--line); border-radius: 6px; padding: 14px 16px; width: min(540px, 94vw); max-height: 90vh; overflow: auto; display: flex; flex-direction: column; gap: 8px; }
  h2 { margin: 0 0 4px; font-size: 15px; font-weight: 600; }
  .dialog [hidden] { display: none; }
  label, .field { display: flex; flex-direction: column; gap: 3px; font-size: 12px; color: var(--fg-dim); }
  label input, label select, label textarea { color: var(--fg); }
  label.check { flex-direction: row; align-items: center; gap: 6px; color: var(--warn); }
  label.check input { width: auto; }
  textarea { font: inherit; background: var(--bg-sunken); border: 1px solid var(--line); border-radius: 3px; padding: 4px 8px; resize: vertical; }
  .mono { font-family: var(--font-mono); }
  .two { display: grid; grid-template-columns: 1fr 1fr; gap: 8px; }
  .four { display: grid; grid-template-columns: 2fr 1fr 1fr 1fr; gap: 8px; }
  .portrow { display: flex; gap: 4px; } .portrow input { flex: 1; }
  .dim { font-weight: normal; opacity: .7; }
  select.inh { color: var(--fg-dim); }
  .swatches { display: flex; gap: 6px; align-items: center; }
  .sw { width: 22px; height: 22px; border-radius: 50%; border: 2px solid transparent; background: var(--sw); padding: 0; }
  .sw.sel { border-color: var(--fg); }
  .sw.none { background: var(--bg-sunken); color: var(--fg-dim); box-shadow: inset 0 0 0 3px var(--sw); font-size: 12px; line-height: 1; }
  input[type="color"] { width: 26px; height: 22px; padding: 0; border: 1px solid var(--line); background: none; }
  .note { color: var(--warn); font-size: 12px; margin: 0; }
  .err { color: var(--danger); margin: 0; }
  .row { display: flex; justify-content: flex-end; gap: 6px; margin-top: 4px; }
  .primary { border-color: var(--accent); }
  .drow { display: flex; gap: 4px; align-items: center; color: var(--fg); }
  .drow .dname { width: 90px; } .drow .dpath { flex: 1; min-width: 0; }
  .drow .ro { flex-direction: row; align-items: center; gap: 3px; white-space: nowrap; }
  .drow .ro input { width: auto; }
  .inhv { color: var(--fg-dim); margin-right: auto; }
  .warn { color: var(--warn); font-size: 11px; }
  .frow { display: flex; gap: 4px; align-items: center; color: var(--fg); flex-wrap: wrap; }
  .frow .fkind { width: 92px; } .frow .fbind { width: 92px; } .frow .fport { width: 56px; } .frow .fhost { flex: 1; min-width: 90px; }
  .frow .ro { flex-direction: row; align-items: center; gap: 3px; white-space: nowrap; }
  .frow .ro input { width: auto; }
  .inhrow { color: var(--fg-dim); }
  .inhrow .flabel { margin-right: auto; }
  .inhrow.off .flabel { text-decoration: line-through; }
  .kflag { font-family: var(--font-mono); font-size: 11px; padding: 0 4px; border: 1px solid var(--line); border-radius: 3px; }
</style>
