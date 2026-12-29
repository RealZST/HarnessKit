import type { ExtensionKind } from "@/lib/types";

/** Friendly label for an `event:matcher:command` hook: the command with
 *  directory paths stripped ("/usr/bin/afplay /S/L/Sounds/Glass.aiff" →
 *  "afplay Glass.aiff"). View-layer only. Sort, filter, and identity use raw
 *  `ext.name`. */
export function extensionDisplayName(
  kind: ExtensionKind,
  name: string,
): string {
  if (kind === "hook") {
    const parts = name.split(":");
    if (parts.length >= 3) {
      const cmd = parts.slice(2).join(":");
      return cmd
        .split(" ")
        .map((t) => {
          // Windows drive/UNC paths also separate with a backslash
          const sep = /^([A-Za-z]:[\\/]|\\\\)/.test(t) ? /[\\/]/ : "/";
          return t.split(sep).pop() || t;
        })
        .join(" ");
    }
  }
  return name;
}
