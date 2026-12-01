// Where a terminal's `onData` came from. xterm.js fires `coreService.onUserInput`
// synchronously just before `onData` when the data is the user's (keys, IME
// composition, paste, mouse reports, alt-click cursor moves), and not for what it
// sends on its own in answer to the program (device attributes, cursor position,
// status, mode reports, colour and size replies, XTVERSION/DECRQSS, focus
// in/out). Broadcast fans out only the former (a whitelist: `fansOut`).
//
// `onUserInput` is not in xterm's public typings: it lives on the core service,
// pinned with xterm 5.5.0 (package.json). If a later xterm drops it,
// `userInputTracker` returns null and the caller falls back to the reply list in
// `broadcast.ts` (`isTerminalReport`), with a console line saying so.

interface Disposable { dispose(): void }
type Ev = (cb: () => void) => Disposable;

export interface UserInputTracker {
  /** Was the `onData` being handled now marked as user input? Call once per onData, first. */
  take(): boolean;
  dispose(): void;
}

export function userInputTracker(term: unknown): UserInputTracker | null {
  const core = (term as { _core?: { coreService?: { onUserInput?: Ev } } })._core;
  const ev = core?.coreService?.onUserInput;
  if (typeof ev !== "function") return null;
  let flag = false;
  const sub = ev(() => { flag = true; });
  return {
    take() { const f = flag; flag = false; return f; },
    dispose() { sub.dispose(); },
  };
}
