import "./mascot.css";
import { AntigravityMascot } from "./antigravity-mascot";
import { ClaudeMascot } from "./claude-mascot";
import { CodexMascot } from "./codex-mascot";
import { CopilotMascot } from "./copilot-mascot";
import { CursorMascot } from "./cursor-mascot";
import { DevinMascot } from "./devin-mascot";
import { DshMascot } from "./dsh-mascot";
import { FallbackMascot } from "./fallback-mascot";
import { GeminiMascot } from "./gemini-mascot";
import { GrokMascot } from "./grok-mascot";
import { HermesMascot } from "./hermes-mascot";
import { KiroMascot } from "./kiro-mascot";
import { OmpMascot } from "./omp-mascot";
import { OpenClawMascot } from "./openclaw-mascot";
import { OpencodeMascot } from "./opencode-mascot";
import { PenguinMascot } from "./penguin-mascot";
import { PiMascot } from "./pi-mascot";
import { QoderCnMascot, QoderMascot } from "./qoder-mascot";
import { RovoMascot } from "./rovo-mascot";
import { ZcodeMascot } from "./zcode-mascot";

interface AgentMascotProps {
  name: string;
  size?: number;
  animated?: boolean;
  clicked?: boolean;
}

const MASCOT_MAP: Record<
  string,
  {
    component: React.ComponentType<{ size: number; clicked?: boolean }>;
    className: string;
    scale: number;
    offsetY?: number;
    passClicked?: boolean;
  }
> = {
  claude: { component: ClaudeMascot, className: "mascot-claude", scale: 1 },
  cursor: { component: CursorMascot, className: "mascot-cursor", scale: 1.15 },
  codex: {
    component: CodexMascot,
    className: "mascot-codex",
    scale: 0.8,
    offsetY: -1,
  },
  gemini: { component: GeminiMascot, className: "mascot-gemini", scale: 1.2 },
  antigravity: {
    component: AntigravityMascot,
    className: "mascot-antigravity",
    scale: 0.85,
    passClicked: true,
  },
  copilot: {
    component: CopilotMascot,
    className: "mascot-copilot",
    scale: 0.95,
    passClicked: true,
  },
  windsurf: {
    component: DevinMascot,
    className: "mascot-devin",
    scale: 1,
  },
  opencode: {
    component: OpencodeMascot,
    className: "mascot-opencode",
    scale: 0.92,
  },
  hermes: {
    component: HermesMascot,
    className: "mascot-hermes",
    scale: 1,
  },
  kiro: {
    component: KiroMascot,
    className: "mascot-kiro",
    scale: 1.12,
    offsetY: 1,
  },
  omp: {
    component: OmpMascot,
    className: "mascot-omp",
    scale: 0.95,
  },
  dsh: {
    component: DshMascot,
    className: "mascot-dsh",
    scale: 0.95,
  },
  grok: {
    component: GrokMascot,
    className: "mascot-grok",
    scale: 0.95,
  },
  qoder: {
    component: QoderMascot,
    className: "mascot-qoder",
    scale: 0.9,
  },
  "qoder-cn": {
    component: QoderCnMascot,
    className: "mascot-qoder",
    scale: 0.9,
  },
  openclaw: {
    component: OpenClawMascot,
    className: "mascot-openclaw",
    scale: 1.05,
  },
  penguin: {
    component: PenguinMascot,
    className: "mascot-penguin",
    scale: 1.1,
  },
  pi: { component: PiMascot, className: "mascot-pi", scale: 0.9 },
  rovo: { component: RovoMascot, className: "mascot-rovo", scale: 0.88 },
  zcode: { component: ZcodeMascot, className: "mascot-zcode", scale: 1 },
};

export function AgentMascot({
  name,
  size = 48,
  animated = false,
  clicked = false,
}: AgentMascotProps) {
  const entry = MASCOT_MAP[name];
  const Comp = entry?.component ?? FallbackMascot;
  const baseClass = entry?.className ?? "mascot-fallback";
  const renderSize = size * (entry?.scale ?? 1);

  const classes = [
    baseClass,
    animated && "is-animated",
    clicked && "is-clicked",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      className={classes}
      style={{
        width: size,
        height: size,
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        overflow: "visible",
      }}
    >
      <div
        style={{
          flexShrink: 0,
          transform: entry?.offsetY
            ? `translateY(${entry.offsetY}px)`
            : undefined,
        }}
      >
        <Comp
          size={renderSize}
          clicked={entry?.passClicked ? clicked : undefined}
        />
      </div>
    </div>
  );
}
