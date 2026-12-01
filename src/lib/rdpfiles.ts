// RDP clipboard file transfer helpers (pure + node-tested): what the web
// client's file list looks like for local files we send, how a downloaded blob
// is split into write chunks, and the words the transfer bar uses.

export interface LocalEntry { local: string; name: string; path: string | null; size: number; last_modified: number; is_dir: boolean }

/** The web client's FileInfo / DroppedFile metadata for a local entry. */
export function fileMeta(e: LocalEntry): { name: string; path?: string; size: number; lastModified: number; isDirectory?: boolean } {
  return { name: e.name, ...(e.path ? { path: e.path } : {}), size: e.is_dir ? 0 : e.size, lastModified: e.last_modified, ...(e.is_dir ? { isDirectory: true } : {}) };
}

/** Byte ranges to write a file of `size` bytes in, `chunk` at a time. */
export function chunks(size: number, chunk = 4 * 1024 * 1024): { start: number; end: number }[] {
  const out: { start: number; end: number }[] = [];
  for (let s = 0; s < size; s += chunk) out.push({ start: s, end: Math.min(size, s + chunk) });
  return out;
}

export function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const u = ["KB", "MB", "GB", "TB"];
  let v = n / 1024, i = 0;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${u[i]}`;
}

/** "3 files, 1 folder · 12 MB" */
export function describeSet(items: { size: number; isDirectory?: boolean }[]): string {
  const files = items.filter((f) => !f.isDirectory), dirs = items.length - files.length;
  const parts = [`${files.length} file${files.length === 1 ? "" : "s"}`];
  if (dirs) parts.push(`${dirs} folder${dirs === 1 ? "" : "s"}`);
  return `${parts.join(", ")} · ${fmtBytes(files.reduce((a, f) => a + (f.size || 0), 0))}`;
}

/** base64 of a string's UTF-8 bytes (an IPC header value must be ASCII). */
export function b64utf8(s: string): string {
  let bin = "";
  for (const b of new TextEncoder().encode(s)) bin += String.fromCharCode(b);
  return btoa(bin);
}
