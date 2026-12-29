import type { RefusalCode } from "@/lib/error-types";
import i18n from "@/lib/i18n";
import { groupBy } from "@/lib/install-plan";
import { agentDisplayName, type GroupedExtension } from "@/lib/types";
import {
  type ToggleFailure,
  useExtensionStore,
} from "@/stores/extension-store";
import { toast } from "@/stores/toast-store";
import { extensionDisplayName } from "./extension-name";

const REFUSAL_KEY = {
  zcode_plugins_off: "extensions:refusal.zcodePluginsOff",
  dsh_row_without_id: "extensions:refusal.dshRowWithoutId",
} as const satisfies Record<RefusalCode, string>;

/** How many names a sentence spells out before it counts the rest. */
const NAMES_SHOWN = 3;

/** The backend's reason in the user's language, for a refusal it names by
 *  code. Any other failure has only the backend's English: none here. */
function reasonOf(failure: ToggleFailure): string {
  const code = failure.error.refusal?.code;
  return code ? i18n.t(REFUSAL_KEY[code]) : "";
}

/** One sentence per reason, naming the copies of `groups` that could not be
 *  enabled or disabled. A copy whose row went through on another agent is
 *  named with its own. A failure without a reason is logged with the
 *  backend's wording. */
function failureSentences(
  failures: ToggleFailure[],
  enabled: boolean,
  groups: GroupedExtension[],
): string[] {
  const failedIds = new Set(failures.map((f) => f.row.id));
  const inPartlyFlippedRow = new Set(
    groups
      .filter((g) => g.instances.some((e) => !failedIds.has(e.id)))
      .flatMap((g) => g.instances.map((e) => e.id)),
  );
  const separator = i18n.t("extensions:bulkInstall.nameSeparator");
  const nameOf = ({ row }: ToggleFailure) => {
    const name = extensionDisplayName(row.kind, row.name);
    return inPartlyFlippedRow.has(row.id)
      ? i18n.t("extensions:table.copyOnAgent", {
          name,
          agent: row.agents.map(agentDisplayName).join(separator),
        })
      : name;
  };
  return [...groupBy(failures, reasonOf)].map(([reason, ofReason]) => {
    const names = [...new Set(ofReason.map(nameOf))];
    const shown = names.slice(0, NAMES_SHOWN).join(separator);
    const name =
      names.length > NAMES_SHOWN
        ? i18n.t("extensions:table.andMore", {
            names: shown,
            count: names.length - NAMES_SHOWN,
          })
        : shown;
    if (reason) {
      return i18n.t(
        enabled
          ? "extensions:table.enableRefused"
          : "extensions:table.disableRefused",
        { name, reason },
      );
    }
    for (const { row, error } of ofReason) {
      console.error(`Could not toggle ${row.id}: ${error.message}`);
    }
    return i18n.t(
      enabled
        ? "extensions:table.enableFailed"
        : "extensions:table.disableFailed",
      { name },
    );
  });
}

const joinSentences = (sentences: string[]) =>
  sentences.join(i18n.t("extensions:table.sentenceSeparator"));

/** Flip a row and say how it went. The table's status pill and the detail
 *  panel's both go through here, so neither reports a success the backend
 *  refused. */
export async function toggleGroup(group: GroupedExtension) {
  const enabled = !group.enabled;
  const failures = await useExtensionStore.getState().toggle(group, enabled);
  if (failures.length > 0) {
    toast.error(joinSentences(failureSentences(failures, enabled, [group])));
    return;
  }
  toast.success(
    i18n.t("extensions:table.toggleSuccess", {
      name: extensionDisplayName(group.kind, group.name),
      action: i18n.t(
        enabled ? "extensions:table.enabled" : "extensions:table.disabled",
      ),
    }),
  );
}

/** Flip every selected row and say how it went: how many rows were flipped,
 *  then the ones that were not. */
export async function toggleSelected(enabled: boolean) {
  const store = useExtensionStore.getState();
  const selected = store
    .grouped()
    .filter((g) => store.selectedIds.has(g.groupKey));
  const failures = await store.batchToggle(enabled);
  const failedIds = new Set(failures.map((f) => f.row.id));
  const flipped = selected.filter(
    (g) => !g.instances.some((e) => failedIds.has(e.id)),
  ).length;
  const flippedCount = i18n.t(
    enabled ? "extensions:page.enabledCount" : "extensions:page.disabledCount",
    { count: flipped },
  );
  if (failures.length === 0) {
    toast.success(flippedCount);
    return;
  }
  toast.error(
    joinSentences([
      ...(flipped > 0 ? [flippedCount] : []),
      ...failureSentences(failures, enabled, selected),
    ]),
  );
}
