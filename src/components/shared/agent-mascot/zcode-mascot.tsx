// ZCode mascot — uses the official ZCode app icon (`icon.png`, a black
// rounded tile with a white geometric "Z") instead of a redrawn SVG, so the
// mark is pixel-identical to the brand asset. Motion lives on the
// .mascot-zcode wrapper in mascot.css: hover floats the tile; click pulses
// it and sweeps a highlight across the icon.

import zcodeIcon from "./zcode-icon.png";

interface MascotSvgProps {
  size: number;
}

export function ZcodeMascot({ size }: MascotSvgProps) {
  return (
    <span
      className="zcode-icon"
      style={{ width: size, height: size }}
      aria-hidden="true"
    >
      <img className="zcode-img" src={zcodeIcon} alt="" draggable={false} />
    </span>
  );
}
