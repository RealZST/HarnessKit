import { clsx } from "clsx";
import { ArrowDownCircle, Loader2, Pin, Shield, X } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { KindBadge } from "@/components/shared/kind-badge";
import { TrustBadge } from "@/components/shared/trust-badge";
import { parseError } from "@/lib/error-types";
import type { GroupedExtension, UpdateStatus } from "@/lib/types";
import { hasUpdate, isPinned } from "@/stores/extension-helpers";
import { toast } from "@/stores/toast-store";
import { extensionDisplayName } from "./extension-name";

interface DetailHeaderProps {
  group: GroupedExtension;
  updateStatuses: Map<string, UpdateStatus>;
  updateExtension: (id: string) => Promise<boolean>;
  setPinned: (groupKey: string, pinned: boolean) => Promise<void>;
  onClose: () => void;
}

export function DetailHeader({
  group,
  updateStatuses,
  updateExtension,
  setPinned,
  onClose,
}: DetailHeaderProps) {
  const { t } = useTranslation("extensions");
  const navigate = useNavigate();
  const [updating, setUpdating] = useState(false);
  const pinned = isPinned(group);
  // The toast says what the pin does: the icon alone could be read as
  // "pin to top".
  const togglePin = () =>
    setPinned(group.groupKey, !pinned)
      .then(() =>
        toast.info(
          t(pinned ? "header.unpinnedToast" : "header.pinnedToast", {
            name: group.name,
          }),
        ),
      )
      .catch((e: unknown) => toast.error(parseError(e).message));
  const pinLabel = t(pinned ? "header.unpinTooltip" : "header.pinTooltip");

  return (
    <div className="shrink-0 flex items-start justify-between gap-3 border-b border-border px-5 py-4">
      {/* min-w-0 lets a long name wrap instead of pushing Close off-panel */}
      <div className="min-w-0 flex-1">
        <div className="flex items-start gap-1.5">
          <h3
            className="min-w-0 line-clamp-3 wrap-anywhere text-lg font-semibold"
            title={group.name}
          >
            {extensionDisplayName(group.kind, group.name)}
          </h3>
          {group.kind === "skill" && (
            <button
              type="button"
              onClick={togglePin}
              aria-pressed={pinned}
              aria-label={pinLabel}
              title={pinLabel}
              className={clsx(
                "mt-1 shrink-0 rounded-md p-1 transition-colors",
                pinned
                  ? "bg-primary/10 text-primary hover:bg-primary/20"
                  : "text-muted-foreground hover:bg-muted/50 hover:text-foreground",
              )}
            >
              <Pin size={14} fill={pinned ? "currentColor" : "none"} />
            </button>
          )}
        </div>
        <div className="mt-1 flex items-center gap-2">
          <KindBadge kind={group.kind} />
          {group.trust_score != null && (
            <TrustBadge score={group.trust_score} size="sm" />
          )}
          {group.trust_score != null && (
            <button
              onClick={() => navigate(`/audit?ext=${group.instances[0].id}`)}
              className="flex items-center gap-1 rounded-md px-2 py-0.5 text-xs text-muted-foreground hover:text-foreground hover:bg-muted/50 transition-colors"
              title={t("header.viewAuditTooltip")}
            >
              <Shield size={12} />
              {t("header.viewAudit")}
            </button>
          )}
          {(() => {
            if (!hasUpdate(group, updateStatuses)) return null;
            const handleUpdate = async () => {
              setUpdating(true);
              try {
                const inst = group.instances.find(
                  (i) =>
                    updateStatuses.get(i.id)?.status === "update_available",
                );
                if (inst) {
                  const skipped = await updateExtension(inst.id);
                  if (!skipped)
                    toast.success(t("header.updated", { name: group.name }));
                }
              } catch (e: unknown) {
                const msg = e instanceof Error ? e.message : String(e);
                toast.error(t("header.updateFailed", { msg }));
              } finally {
                setUpdating(false);
              }
            };
            return (
              <button
                onClick={handleUpdate}
                disabled={updating || pinned}
                title={pinned ? t("header.updateHeld") : undefined}
                className="flex items-center gap-1 rounded-md bg-primary/10 px-2 py-0.5 text-xs font-medium text-primary hover:bg-primary/20 transition-colors disabled:opacity-50 disabled:hover:bg-primary/10"
              >
                {updating ? (
                  <Loader2 size={12} className="animate-spin" />
                ) : (
                  <ArrowDownCircle size={12} />
                )}
                {updating ? t("page.updating") : t("header.update")}
              </button>
            );
          })()}
        </div>
      </div>
      <button
        onClick={onClose}
        aria-label={t("header.close")}
        className="shrink-0 rounded-lg p-2.5 text-muted-foreground hover:text-foreground"
      >
        <X size={18} />
      </button>
    </div>
  );
}
