import { useId } from "react";

// Rovo CLI mascot — the Rovo mark from Atlassian's design system
// (`RovoIcon` in @atlaskit/logo), which is also what Rovo CLI draws on its
// start screen. The outline never moves: it is a clip, and under it lies a
// sheet of the four colours that turns about the centre. The sheet is cut
// along the middle of the gap between the two hooks and along the two fold
// lines, so at rest it shows the mark as Atlassian draws it, and after half
// a turn the same outline with blue and purple, saffron and lime exchanged.
// Motion lives on the .mascot-rovo wrapper in mascot.css.

interface MascotSvgProps {
  size: number;
}

// The four pieces of the mark; together they are its outline.
const OUTLINE = [
  "m13.227 16.789-7.154 4.169-3.403-1.96a2.72 2.72 0 0 1-1.362-2.355V7.366c0-.973.518-1.87 1.361-2.354l6.044-3.487-.038.114a3.6 3.6 0 0 0-.172 1.088v9.278c0 1.274.68 2.45 1.786 3.085z",
  "m11.296 15.671-7.193 4.153 6.607 3.812a2.73 2.73 0 0 0 2.676.026l.048-.033a2.73 2.73 0 0 0 1.232-1.525 2.7 2.7 0 0 0 .127-.822v-3.594z",
  "m21.477 5.003-4.404-2.539-5.904 4.89 2.69 1.556a3.56 3.56 0 0 1 1.785 3.086v9.277a3.6 3.6 0 0 1-.21 1.202l6.044-3.486a2.71 2.71 0 0 0 1.362-2.355V7.357c0-.97-.521-1.87-1.363-2.354",
  "M12.74 8.266 9.353 6.312V2.718c0-.283.044-.56.127-.821A2.73 2.73 0 0 1 10.71.372V.37a.4.4 0 0 0 .048-.033 2.73 2.73 0 0 1 2.676.026l6.499 3.75z",
];

export function RovoMascot({ size }: MascotSvgProps) {
  const clipId = useId();
  return (
    <svg
      viewBox="0 0 24 24"
      xmlns="http://www.w3.org/2000/svg"
      width={size}
      height={size}
      aria-hidden="true"
    >
      <defs>
        <clipPath id={clipId}>
          {OUTLINE.map((d) => (
            <path key={d} d={d} />
          ))}
        </clipPath>
      </defs>
      <g clipPath={`url(#${clipId})`}>
        {/* Two layers, so hover and click never fight: the outer one holds
            the half turn, the inner one runs the laps. */}
        <g className="rovo-turn">
          <g className="rovo-laps">
            {/* purple, then blue left of the gap, saffron and lime wedges */}
            <rect x="-30" y="-30" width="84" height="84" fill="#af59e1" />
            <path
              fill="#1868db"
              d="M8.93-30V6.6L12.07 12l3.14 5.4V54H-30V-30z"
            />
            <path fill="#fca700" d="M10.613 9.494 38.72-6.734V-30H8.93V6.6z" />
            <path
              fill="#6a9a23"
              d="M13.474 14.414-14.634 30.642V54H15.21V17.4z"
            />
          </g>
        </g>
      </g>
    </svg>
  );
}
