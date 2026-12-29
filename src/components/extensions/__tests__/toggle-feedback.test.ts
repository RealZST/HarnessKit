import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "@/lib/invoke";
import type { Extension } from "@/lib/types";
import { useExtensionStore } from "@/stores/extension-store";
import { toast } from "@/stores/toast-store";
import { toggleSelected } from "../toggle-feedback";

vi.mock("@/lib/invoke");

const plugin = (name: string): Extension => ({
  id: name,
  kind: "plugin",
  name,
  description: "",
  source: { origin: "agent", url: null, version: null, commit_hash: null },
  agents: ["zcode"],
  tags: [],
  pack: null,
  permissions: [],
  enabled: false,
  trust_score: null,
  installed_at: "2026-08-01T00:00:00Z",
  updated_at: "2026-08-01T00:00:00Z",
  source_path: null,
  cli_parent_id: null,
  cli_meta: null,
  install_meta: null,
  scope: { type: "global" },
});

describe("toggleSelected", () => {
  afterEach(() => vi.restoreAllMocks());

  it("says how many rows were flipped, then names the rest with one sentence per reason", async () => {
    const rows = [
      ...["notes", "github", "pdf", "files"].map(plugin),
      { ...plugin("files"), id: "files-on-claude", agents: ["claude"] },
    ];
    useExtensionStore.setState({ extensions: rows });
    const groups = useExtensionStore.getState().grouped();
    useExtensionStore.setState({
      selectedIds: new Set(groups.map((g) => g.groupKey)),
    });
    const pluginsOff = {
      kind: "Refused",
      message: "Plugins are turned off in ZCode's config",
      refusal: { code: "zcode_plugins_off" },
    };
    vi.mocked(api.toggleExtension).mockImplementation(async (id) => {
      if (id === "github" || id === "pdf") throw pluginsOff;
      if (id === "files") throw { kind: "Internal", message: "os error 5" };
      return { redacted_secret_keys: [] };
    });
    vi.mocked(api.listExtensions).mockResolvedValue(rows);
    const shown = vi.spyOn(toast, "error").mockImplementation(() => {});
    const logged = vi.spyOn(console, "error").mockImplementation(() => {});

    await toggleSelected(true);

    expect(shown).toHaveBeenCalledWith(
      "1 extension enabled. " +
        "Could not enable github, pdf: turn on ZCode's plugin switch first. " +
        "Could not enable files on ZCode",
    );
    // Only the failure the toast gives no reason for is logged.
    expect(logged).toHaveBeenCalledWith(expect.stringContaining("os error 5"));
    expect(logged).not.toHaveBeenCalledWith(
      expect.stringContaining("Plugins are turned off"),
    );
  });
});
