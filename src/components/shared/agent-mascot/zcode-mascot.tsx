// ZCode mascot — the app icon: a rounded tile holding the three-stroke Z
// that zcode.z.ai draws in its header. The tile takes --mascot-icon-color
// and the Z --mascot-bg-color, so it is the black icon on light cards and
// its negative on dark ones. Motion lives on the .mascot-zcode wrapper in
// mascot.css.

interface MascotSvgProps {
  size: number;
}

export function ZcodeMascot({ size }: MascotSvgProps) {
  return (
    <svg
      viewBox="0 0 24 24"
      xmlns="http://www.w3.org/2000/svg"
      width={size}
      height={size}
      aria-hidden="true"
    >
      <rect
        className="zcode-tile"
        x="2"
        y="2"
        width="20"
        height="20"
        rx="4.6"
      />
      {/* The Z in its own 256 × 218 box, placed as it sits on the icon. The
          strokes move in that box's units. */}
      <g className="zcode-mark" transform="translate(5.83 6.75) scale(0.0482)">
        <path
          className="zcode-top"
          d="M134.4.13 116.48 25.6A15.2 15.2 0 0 1 104.06 32H6.4V0z"
        />
        <path className="zcode-slash" d="M256 .13 102.4 217.73H0L153.6.13z" />
        <path
          className="zcode-bottom"
          d="m121.6 217.73 18.05-25.6a15.2 15.2 0 0 1 12.42-6.4h97.53v32z"
        />
      </g>
    </svg>
  );
}
