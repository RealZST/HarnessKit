import i18n from "@/lib/i18n";
import type { InstallNotice } from "@/lib/types";

const NOTICE_KEY = {
  matcher_copied_as_written: {
    toast: "extensions:detail.installToMatcherCopied",
    row: "extensions:bulkInstall.matcherCopied",
  },
  mcp_fallback_unread: {
    toast: "extensions:detail.installToFallbackUnread",
    row: "extensions:bulkInstall.fallbackUnread",
  },
} as const satisfies Record<
  InstallNotice["code"],
  { toast: string; row: string }
>;

/** An install notice in the user's language: the whole sentence for the
 *  toast after one install, or the short form beside a row of a bulk run. */
export function installNoticeText(
  notice: InstallNotice,
  form: "toast" | "row",
  agent: string,
): string {
  return i18n.t(NOTICE_KEY[notice.code][form], { ...notice, agent });
}
