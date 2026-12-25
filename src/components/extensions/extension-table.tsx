import {
  createColumnHelper,
  flexRender,
  getCoreRowModel,
  getSortedRowModel,
  type SortingState,
  useReactTable,
} from "@tanstack/react-table";
import { ChevronDown, ChevronUp, Pin } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { AgentMascot } from "@/components/shared/agent-mascot/agent-mascot";
import { KindBadge } from "@/components/shared/kind-badge";
import { PermissionTags } from "@/components/shared/permission-tags";
import { ProjectTag } from "@/components/shared/project-tag";
import { TrustBadge } from "@/components/shared/trust-badge";
import { useScope } from "@/hooks/use-scope";
import type { GroupedExtension } from "@/lib/types";
import { agentDisplayName, sortAgentNames } from "@/lib/types";
import { useAgentStore } from "@/stores/agent-store";
import {
  compareScopes,
  enabledAgentSet,
  hasUpdate,
  isPinned,
  scopedName,
  visibleAgents,
} from "@/stores/extension-helpers";
import { useExtensionStore } from "@/stores/extension-store";
import { toast } from "@/stores/toast-store";
import { extensionDisplayName } from "./extension-name";

const col = createColumnHelper<GroupedExtension>();

export function ExtensionTable({
  data,
  scrollToId,
}: {
  data: GroupedExtension[];
  scrollToId?: string | null;
}) {
  const { t } = useTranslation("extensions");
  const { t: tc } = useTranslation("common");
  const agentOrder = useAgentStore((s) => s.agentOrder);
  const agents = useAgentStore((s) => s.agents);
  const enabledAgents = useMemo(() => enabledAgentSet(agents), [agents]);
  const { scope } = useScope();
  const navigate = useNavigate();
  // Subscribe to trigger re-render; accessed via getState() in cell renderers
  useExtensionStore((s) => s.selectedIds);
  const selectAll = useExtensionStore((s) => s.selectAll);
  const clearSelection = useExtensionStore((s) => s.clearSelection);
  const toggleSelected = useExtensionStore((s) => s.toggleSelected);
  const selectRange = useExtensionStore((s) => s.selectRange);
  // Shift+click anchor: the checkbox clicked last, with or without shift.
  const lastClickedRef = useRef<string | null>(null);

  const handleCheckboxChange = useCallback(
    (groupKey: string, shiftKey: boolean, visibleKeys: () => string[]) => {
      const anchor = lastClickedRef.current;
      lastClickedRef.current = groupKey;
      if (!shiftKey || anchor === null) {
        toggleSelected(groupKey);
        return;
      }
      const keys = visibleKeys();
      const anchorIdx = keys.indexOf(anchor);
      const curIdx = keys.indexOf(groupKey);
      if (anchorIdx === -1 || curIdx === -1) {
        toggleSelected(groupKey);
        return;
      }
      const lo = Math.min(anchorIdx, curIdx);
      const hi = Math.max(anchorIdx, curIdx);
      selectRange(keys.slice(lo, hi + 1));
    },
    [toggleSelected, selectRange],
  );

  // Subscribe to trigger re-render; accessed via getState() in cell renderers
  useExtensionStore((s) => s.updateStatuses);
  const toggle = useExtensionStore((s) => s.toggle);
  // `scope` and `enabledAgents` are in the dep list because the name and
  // badge cells render through them; the rest read via getState().
  // Under All, two rows can share a name, so their labels name the project.
  const rowLabel = useCallback(
    (ext: GroupedExtension) =>
      scope.type === "all" ? scopedName(ext.name, ext.scope) : ext.name,
    [scope.type],
  );
  const columns = useMemo(
    () => [
      col.display({
        id: "select",
        header: () => {
          const ids = useExtensionStore.getState().selectedIds;
          const all = useExtensionStore.getState().filtered();
          const allSelected = all.length > 0 && ids.size === all.length;
          return (
            <input
              type="checkbox"
              checked={allSelected}
              onChange={() => (allSelected ? clearSelection() : selectAll())}
              aria-label={t("table.selectAll")}
              className="rounded border-border accent-primary"
            />
          );
        },
        cell: (info) => {
          const ext = info.row.original;
          const ids = useExtensionStore.getState().selectedIds;
          return (
            <input
              type="checkbox"
              checked={ids.has(ext.groupKey)}
              onChange={(e) => {
                e.stopPropagation();
                // React raises onChange for checkboxes from the click event,
                // so the native event still carries the modifier keys.
                const shiftKey =
                  e.nativeEvent instanceof MouseEvent && e.nativeEvent.shiftKey;
                // The row model is the sorted order on screen, so a range
                // follows what the user sees rather than the data order.
                handleCheckboxChange(ext.groupKey, shiftKey, () =>
                  info.table.getRowModel().rows.map((r) => r.original.groupKey),
                );
              }}
              onClick={(e) => e.stopPropagation()}
              aria-label={t("table.selectItem", { name: rowLabel(ext) })}
              className="rounded border-border accent-primary"
            />
          );
        },
        size: 40,
      }),
      col.accessor("name", {
        header: () => t("table.headers.name"),
        sortingFn: (a, b) =>
          a.original.name.localeCompare(b.original.name, undefined, {
            sensitivity: "base",
          }) || compareScopes(a.original.scope, b.original.scope),
        cell: (info) => {
          const ext = info.row.original;
          const statuses = useExtensionStore.getState().updateStatuses;
          const displayName = extensionDisplayName(ext.kind, ext.name);
          // Column sizing: the minmax(0, max-content) grid wants the full name
          // but can shrink to nothing, and the hidden sizer below keeps the
          // column at least min(name, 160px). Short names stay content-sized,
          // long ones truncate to the leftover width, and once that would drop
          // under 160px the table scrolls instead of crushing the name.
          return (
            <div className="font-medium">
              <span className="grid grid-cols-[minmax(0,max-content)]">
                <span className="flex items-center gap-2">
                  {hasUpdate(ext, statuses) && (
                    <span
                      className="inline-block h-2 w-2 shrink-0 rounded-full bg-primary"
                      title={t("table.updateAvailable")}
                    />
                  )}
                  <span className="min-w-0 truncate" title={ext.name}>
                    {displayName}
                  </span>
                  {/* 1px lower than centre: the pin's weight is in its head,
                      so centred it looks high next to lowercase text. */}
                  {isPinned(ext) && (
                    <span
                      className="shrink-0 translate-y-px"
                      title={t("table.pinned")}
                    >
                      <Pin
                        size={12}
                        className="text-primary"
                        fill="currentColor"
                      />
                    </span>
                  )}
                  {scope.type === "all" && <ProjectTag scope={ext.scope} />}
                </span>
              </span>
              <span
                aria-hidden="true"
                className="invisible block h-0 max-w-40 overflow-hidden whitespace-nowrap"
              >
                {displayName}
              </span>
            </div>
          );
        },
      }),
      col.accessor("kind", {
        header: () => t("table.headers.kind"),
        cell: (info) => <KindBadge kind={info.getValue()} />,
      }),
      col.accessor("agents", {
        header: () => t("table.headers.agent"),
        // Badges show the agents still switched on, matching the rule that
        // decides which rows exist at all.
        cell: (info) => (
          <div className="flex items-end gap-1">
            {sortAgentNames(
              visibleAgents(info.row.original, enabledAgents),
              agentOrder,
            ).map((name) => (
              <div
                key={name}
                title={agentDisplayName(name)}
                className="flex items-end justify-center"
                style={{ width: 20, height: 20 }}
              >
                <AgentMascot name={name} size={18} />
              </div>
            ))}
          </div>
        ),
      }),
      col.accessor("permissions", {
        header: () => t("table.headers.permissions"),
        cell: (info) => <PermissionTags permissions={info.getValue()} />,
        enableSorting: false,
      }),
      col.accessor("trust_score", {
        header: () => t("table.headers.audit"),
        cell: (info) => {
          const val = info.getValue();
          return val != null ? (
            <TrustBadge score={val} size="sm" />
          ) : (
            <span className="text-muted-foreground">--</span>
          );
        },
      }),
      col.accessor("enabled", {
        header: () => t("table.headers.status"),
        cell: (info) => {
          const ext = info.row.original;
          return (
            <button
              onClick={async (e) => {
                e.stopPropagation();
                const toastName = extensionDisplayName(ext.kind, ext.name);
                const action = ext.enabled
                  ? t("table.disabled")
                  : t("table.enabled");
                const ok = await toggle(ext.groupKey, !ext.enabled);
                if (ok) {
                  toast.success(
                    t("table.toggleSuccess", { name: toastName, action }),
                  );
                } else {
                  toast.error(
                    t("table.toggleFailed", { name: toastName, action }),
                  );
                }
              }}
              aria-label={t("table.toggle", { name: rowLabel(ext) })}
              className={
                ext.enabled
                  ? "cursor-pointer rounded-full px-2.5 py-0.5 text-xs font-medium bg-primary/15 text-primary hover:bg-primary/20 transition-colors"
                  : "cursor-pointer rounded-full px-2.5 py-0.5 text-xs font-medium bg-muted text-muted-foreground hover:bg-muted/80 transition-colors"
              }
            >
              {ext.enabled ? t("table.enabled") : t("table.disabled")}
            </button>
          );
        },
      }),
    ],
    // selectedIds, updateStatuses accessed via getState() inside cell renderers
    // to avoid recomputing columns on every selection/status change.
    [
      agentOrder,
      enabledAgents,
      selectAll,
      clearSelection,
      handleCheckboxChange,
      toggle,
      scope,
      rowLabel,
      t,
    ],
  );
  const sorting = useExtensionStore((s) => s.tableSorting) as SortingState;
  const setStoreSorting = useExtensionStore((s) => s.setTableSorting);
  const setSorting = useCallback(
    (updater: SortingState | ((prev: SortingState) => SortingState)) => {
      const next =
        typeof updater === "function"
          ? updater(useExtensionStore.getState().tableSorting as SortingState)
          : updater;
      setStoreSorting(next);
    },
    [setStoreSorting],
  );
  const selectedId = useExtensionStore((s) => s.selectedId);
  const setSelectedId = useExtensionStore((s) => s.setSelectedId);
  const searchQuery = useExtensionStore((s) => s.searchQuery);
  const kindFilter = useExtensionStore((s) => s.kindFilter);
  const agentFilter = useExtensionStore((s) => s.agentFilter);
  const tagFilter = useExtensionStore((s) => s.tagFilter);
  const packFilter = useExtensionStore((s) => s.packFilter);
  const hideVendorBaseline = useExtensionStore((s) => s.hideVendorBaseline);
  const hasFilters = !!(
    searchQuery ||
    kindFilter ||
    agentFilter ||
    tagFilter ||
    packFilter ||
    hideVendorBaseline
  );
  const tableContainerRef = useRef<HTMLDivElement>(null);
  const table = useReactTable({
    data,
    columns,
    state: { sorting },
    onSortingChange: setSorting,
    // Columns without an explicit `size` get no pinned header width, so spare
    // width follows content (TanStack's default would pin every column at
    // 150px and split it evenly).
    defaultColumn: { size: 0, minSize: 0 },
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
  });

  const rows = table.getRowModel().rows;

  // Scroll to a specific row only when navigating from outside (e.g., overview page).
  // Does NOT scroll when user clicks rows in the list.
  const lastScrolledRef = useRef<string | null>(null);

  useEffect(() => {
    if (!scrollToId || scrollToId === lastScrolledRef.current) return;
    const row = rows.find((r) => r.original.groupKey === scrollToId);
    if (!row) return;
    lastScrolledRef.current = scrollToId;
    requestAnimationFrame(() => {
      const el = document.getElementById(`ext-row-${row.id}`);
      if (el) el.scrollIntoView({ block: "center", behavior: "instant" });
    });
  }, [scrollToId, rows]);

  return (
    <div
      ref={tableContainerRef}
      className="rounded-xl border border-border overflow-hidden shadow-sm"
    >
      <div className="overflow-x-auto">
        {/* Nothing wraps: columns size to content, so a CJK label like 已启用
            would otherwise break per character. Name truncates instead. */}
        <table
          className="w-full whitespace-nowrap"
          aria-label={t("table.ariaLabel")}
        >
          <thead className="bg-muted/30">
            {table.getHeaderGroups().map((hg) => (
              <tr key={hg.id}>
                {hg.headers.map((header) => (
                  <th
                    key={header.id}
                    scope="col"
                    className="px-4 py-3 text-left text-xs font-medium uppercase tracking-wider text-muted-foreground cursor-pointer select-none"
                    onClick={header.column.getToggleSortingHandler()}
                    style={
                      header.column.getSize()
                        ? { width: header.column.getSize() }
                        : undefined
                    }
                  >
                    {flexRender(
                      header.column.columnDef.header,
                      header.getContext(),
                    )}
                    {header.column.getIsSorted() === "asc" && (
                      <ChevronUp
                        size={12}
                        className="ml-1 inline text-foreground"
                        aria-hidden="true"
                      />
                    )}
                    {header.column.getIsSorted() === "desc" && (
                      <ChevronDown
                        size={12}
                        className="ml-1 inline text-foreground"
                        aria-hidden="true"
                      />
                    )}
                    {!header.column.getIsSorted() &&
                      header.column.getCanSort() && (
                        <ChevronUp
                          size={12}
                          className="ml-1 inline text-muted-foreground/50"
                          aria-hidden="true"
                        />
                      )}
                  </th>
                ))}
              </tr>
            ))}
          </thead>
          <tbody className="divide-y divide-border">
            {rows.map((row) => {
              const isSelected = row.original.groupKey === selectedId;
              return (
                <tr
                  key={row.id}
                  id={`ext-row-${row.id}`}
                  onClick={() =>
                    setSelectedId(isSelected ? null : row.original.groupKey)
                  }
                  className={`cursor-pointer transition-colors duration-150 ${
                    isSelected ? "bg-accent" : "hover:bg-muted/40"
                  }`}
                >
                  {row.getVisibleCells().map((cell) => {
                    // The pill anchors to the "select" column by id, not by
                    // position, so reordering or inserting columns can't
                    // detach it from the row's left edge.
                    const anchorsPill = cell.column.id === "select";
                    const isName = cell.column.id === "name";
                    return (
                      <td
                        key={cell.id}
                        aria-label={isName ? rowLabel(row.original) : undefined}
                        className={`px-4 py-3 text-sm${anchorsPill ? " relative" : ""}`}
                      >
                        {anchorsPill && isSelected && (
                          <span
                            aria-hidden="true"
                            className="animate-grow-y absolute left-1 top-2.5 bottom-2.5 w-[3px] rounded-full bg-primary"
                          />
                        )}
                        {flexRender(
                          cell.column.columnDef.cell,
                          cell.getContext(),
                        )}
                      </td>
                    );
                  })}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {data.length === 0 && (
        <div className="py-12 px-6 text-left">
          {scope.type === "project" ? (
            <>
              <h4 className="text-sm font-medium text-foreground">
                {t("table.emptyScope", { scope: scope.name })}
              </h4>
              <p className="mt-1 text-xs text-muted-foreground">
                {t("table.emptyScopeHint")}
              </p>
              <button
                onClick={() => navigate("/marketplace")}
                className="mt-3 rounded bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:bg-primary/90"
              >
                {t("table.browseMarketplace")}
              </button>
            </>
          ) : hasFilters ? (
            <p className="text-sm text-muted-foreground">
              {kindFilter
                ? t("table.noKindMatch", {
                    kind: tc(`kinds.${kindFilter}` as const),
                  })
                : t("table.noFilterMatch")}
              <button
                onClick={() => {
                  useExtensionStore.getState().setSearchQuery("");
                  useExtensionStore.getState().setKindFilter(null);
                  useExtensionStore.getState().setAgentFilter(null);
                  useExtensionStore.getState().setTagFilter(null);
                  useExtensionStore.getState().setPackFilter(null);
                  useExtensionStore.getState().setHideVendorBaseline(false);
                }}
                className="ml-1 font-medium text-foreground/70 hover:text-foreground transition-colors"
              >
                {t("table.clearFilters")}
              </button>
            </p>
          ) : (
            <>
              <h4 className="text-sm font-medium text-foreground">
                {t("table.noExtensions")}
              </h4>
              <p className="mt-1 text-xs text-muted-foreground">
                {t("table.discoverHint")}
              </p>
            </>
          )}
        </div>
      )}
    </div>
  );
}
