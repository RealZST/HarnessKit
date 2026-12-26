/// <reference types="node" />
import { readFileSync } from "node:fs";
import path from "node:path";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentInfo } from "@/lib/types";
import { AgentCard } from "../agent-card";
import { AgentMascot } from "../agent-mascot/agent-mascot";

// jsdom's import.meta.url is an http URL; resolve sources from the Vitest root (the app repo root).
const mascotCss = readFileSync(
  path.resolve(process.cwd(), "src/components/shared/agent-mascot/mascot.css"),
  "utf8",
);
const indexCss = readFileSync(
  path.resolve(process.cwd(), "src/index.css"),
  "utf8",
);

const zcodeAgent: AgentInfo = {
  name: "zcode",
  detected: true,
  extension_count: 2,
  path: "~/.zcode",
  enabled: true,
  capabilities: {
    project_install: { skill: true, mcp: false, hook: false, cli: true },
    hooks_supported: true,
    mcp_supported: true,
    global_hook_install: true,
  },
};

function element<T extends Element>(value: T | null, what: string): T {
  if (!value) throw new Error(`missing ${what}`);
  return value;
}

function parseOklch(value: string): [number, number, number] {
  const match = value.match(/oklch\(([\d.]+)\s+([\d.]+)\s+([\d.]+)\)/);
  if (!match) throw new Error(`unsupported color ${value}`);
  const [l, c, h] = [
    Number(match[1]),
    Number(match[2]),
    (Number(match[3]) * Math.PI) / 180,
  ];
  const a = c * Math.cos(h);
  const b = c * Math.sin(h);
  const l_ = l + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = l - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = l - 0.0894841775 * a - 1.291485548 * b;
  const [ll, mm, ss] = [l_ ** 3, m_ ** 3, s_ ** 3];
  const rgb = [
    4.0767416621 * ll - 3.3077115913 * mm + 0.2309699292 * ss,
    -1.2684380046 * ll + 2.6097574011 * mm - 0.3413193965 * ss,
    -0.0041960863 * ll - 0.7034186147 * mm + 1.707614701 * ss,
  ];
  return rgb.map((channel) => Math.min(1, Math.max(0, channel))) as [
    number,
    number,
    number,
  ];
}

function luminance(linearRgb: [number, number, number]) {
  return 0.2126 * linearRgb[0] + 0.7152 * linearRgb[1] + 0.0722 * linearRgb[2];
}

function contrast(a: [number, number, number], b: [number, number, number]) {
  const [la, lb] = [luminance(a), luminance(b)];
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

function themeBlock(selector: string) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = indexCss.match(new RegExp(`^${escaped}\\s*\\{([^}]*)\\}`, "m"));
  if (!match) throw new Error(`theme block not found: ${selector}`);
  return match[1];
}

function token(block: string, name: string) {
  const match = block.match(new RegExp(`--${name}:\\s*(oklch\\([^)]*\\))`));
  if (!match) throw new Error(`token --${name} not found`);
  return parseOklch(match[1]);
}

afterEach(() => vi.useRealTimers());

describe("ZCode mascot and card motion / accessibility", () => {
  it("renders the official icon with an empty alt and hides the decorative mark", () => {
    const { container } = render(<AgentMascot name="zcode" size={36} />);
    const wrapper = element(
      container.querySelector(".mascot-zcode"),
      "mascot wrapper",
    );
    expect(wrapper).toBeInTheDocument();
    const icon = element(wrapper.querySelector(".zcode-icon"), "zcode icon");
    expect(icon).toHaveAttribute("aria-hidden", "true");
    const img = element(icon.querySelector("img.zcode-img"), "zcode image");
    expect(img).toHaveAttribute("alt", "");
    expect(img.getAttribute("src")).toContain("zcode-icon");
    expect(wrapper.querySelectorAll("img")).toHaveLength(1);
  });

  it("adds animated/clicked classes on the ZCode wrapper", () => {
    const { container, rerender } = render(
      <AgentMascot name="zcode" size={36} animated clicked />,
    );
    expect(container.querySelector(".mascot-zcode")).toHaveClass(
      "is-animated",
      "is-clicked",
    );
    rerender(<AgentMascot name="zcode" size={36} />);
    expect(container.querySelector(".mascot-zcode")).not.toHaveClass(
      "is-animated",
      "is-clicked",
    );
  });

  it("keeps the click state for 750ms on the card and returns to hover sweep", () => {
    vi.useFakeTimers();
    const { container } = render(<AgentCard agent={zcodeAgent} />);
    const button = screen.getByRole("button", { name: /ZCode/ });
    expect(button).not.toHaveAttribute("aria-label");
    expect(
      element(container.querySelector(".mascot-zcode img"), "zcode image"),
    ).toHaveAttribute("alt", "");

    fireEvent.mouseEnter(button);
    expect(container.querySelector(".mascot-zcode")).toHaveClass("is-animated");
    fireEvent.click(button);
    expect(container.querySelector(".mascot-zcode")).toHaveClass(
      "is-animated",
      "is-clicked",
    );

    act(() => {
      vi.advanceTimersByTime(749);
    });
    expect(container.querySelector(".mascot-zcode")).toHaveClass("is-clicked");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(container.querySelector(".mascot-zcode")).not.toHaveClass(
      "is-clicked",
    );
    expect(container.querySelector(".mascot-zcode")).toHaveClass("is-animated");

    fireEvent.mouseLeave(button);
    expect(container.querySelector(".mascot-zcode")).not.toHaveClass(
      "is-animated",
    );
  });

  it("defines the idle sweep, hover spin, click flip and combined animation in CSS", () => {
    expect(mascotCss).toMatch(/@keyframes zcode-sweep-loop/);
    expect(mascotCss).toMatch(/@keyframes zcode-spin/);
    expect(mascotCss).toMatch(/@keyframes zcode-flip/);
    expect(mascotCss).toMatch(
      /\.mascot-zcode \.zcode-icon::after\s*\{[^}]*animation:\s*zcode-sweep-loop 1\.6s ease-in-out infinite;/,
    );
    expect(mascotCss).toMatch(
      /\.mascot-zcode\.is-animated \.zcode-icon\s*\{[^}]*animation:\s*zcode-spin 0\.65s/,
    );
    expect(mascotCss).toMatch(
      /\.mascot-zcode\.is-clicked \.zcode-icon\s*\{[^}]*animation:\s*zcode-flip 0\.75s/,
    );
    expect(mascotCss).toMatch(
      /\.mascot-zcode\.is-animated\.is-clicked \.zcode-icon\s*\{[^}]*animation:\s*zcode-spin[^;]*,\s*zcode-flip/,
    );
  });

  it("disables ZCode sweep, spin and flip under prefers-reduced-motion", () => {
    const reduced = mascotCss.slice(
      mascotCss.indexOf("@media (prefers-reduced-motion: reduce)"),
    );
    expect(reduced).toContain(".mascot-zcode .zcode-icon::after");
    expect(reduced).toContain(".mascot-zcode.is-animated,");
    expect(reduced).toContain(".mascot-zcode.is-animated *");
    expect(reduced).toContain(".mascot-zcode.is-clicked *");
    expect(reduced).toMatch(/animation:\s*none\s*!important/);
    expect(reduced).toMatch(/transition:\s*none\s*!important/);
  });

  it("keeps default light/dark card text tokens above WCAG AA contrast (4.5:1)", () => {
    for (const selector of [":root", ".dark"]) {
      const block = themeBlock(selector);
      const pairs: [string, string][] = [
        ["foreground", "card"],
        ["foreground", "background"],
        ["muted-foreground", "card"],
        ["muted-foreground", "background"],
      ];
      for (const [foreground, background] of pairs) {
        const ratio = contrast(
          token(block, foreground),
          token(block, background),
        );
        expect(
          ratio,
          `${selector} --${foreground} on --${background}`,
        ).toBeGreaterThanOrEqual(4.5);
      }
    }
  });
});
