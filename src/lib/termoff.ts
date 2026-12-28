/**
 * Disconnect on a terminal tab (SSH, serial, local): the screen and scrollback stay, the
 * program that drew them is gone. Pure, so node tests can drive it.
 */

/**
 * Puts the terminal back to how a shell expects it, without clearing anything: leaves the
 * alternate screen (`alt`: vim, less), so the scrollback can be reached, stops mouse,
 * focus and bracketed-paste modes and the application keys, and ends colours and a scroll
 * region (`CSI ! p`). Then the line that says what happened.
 */
export function offText(alt: boolean): string {
  return (alt ? "\x1b[?1049l" : "")
    + "\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b>\x1b[!p"
    + "\r\n\x1b[2m[Disconnected]\x1b[0m\r\n\x1b[?25l";
}
