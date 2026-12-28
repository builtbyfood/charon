// Connection kinds. Pure, so the node-tested modules can use it.
export type Kind = "folder" | "ssh" | "serial" | "local" | "rdp" | "vnc" | "ilo";
/** Tabs that show a desktop instead of a terminal. */
export type DesktopKind = "rdp" | "vnc" | "ilo";
export const isDesktopKind = (k: string | undefined | null): k is DesktopKind => k === "rdp" || k === "vnc" || k === "ilo";
export const defaultPort = (k: Kind): number => (k === "rdp" ? 3389 : k === "vnc" ? 5900 : k === "ilo" ? 443 : 22);
