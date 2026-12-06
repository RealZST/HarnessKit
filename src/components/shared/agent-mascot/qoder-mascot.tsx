import { useId } from "react";

// Qoder mark, shared by Qoder and Qoder CN: Iconify `logos:qoder-icon`
// https://api.iconify.design/logos/qoder-icon.svg
// The filled outline is upstream's; the three broad centre-line strokes below
// only reveal it through a mask. Motion lives on the .mascot-qoder wrapper in
// mascot.css: hover swings the mark from its top point like a hanging tag,
// click writes it again stroke by stroke.
const MARK =
  "m242.042 252.444-.264.156c-7.119 4.263-15.875 5.789-23.804 2.78l-17.16-7.611c-6.917 4.023-14.321 6.85-22.22 9.216-21.136 6.332-38.448 6.347-57.943-3.955l-26.863-14.195-61.923-32.662C12.17 195.785-.015 171.852 0 149.74l.032-45.614C.04 94.15 2.18 84.442 5.36 75.02c7.951-23.562 23.655-43.968 44.236-57.932 22.332-15.152 57.78-23.78 82.548-10.622l9.238 4.908 24.29 12.735 38.58 20.265 16.083 8.454c11.592 5.64 21.01 14.495 27.148 25.892 5.586 10.374 8.488 22.039 8.49 33.936l.028 115.34c0 10.155-5.292 19.253-13.958 24.448M204.566 225l20.769 9.34c1.906.857 3.758 1.297 5.616.112 1.476-.942 2.766-2.432 2.767-4.578l.043-117.088c.005-14.748-4.67-28.983-17.095-37.43-5.028-3.417-10.435-5.644-16.482-6.542-11.998-1.874-24.709 1.746-35.758 6.312l-.086 33.23c-.032 12.334-2.839 24.175-7.401 35.575-4.216 10.533-9.97 20.159-16.938 29.105-7.804 10.021-17.273 18.33-28.016 25.227-.08 8.948 2.233 17.63 7.3 25 6.47 9.411 16.676 15.296 28.03 16.416 12.132 1.196 28.236-3.554 39.19-8.95l7.285-4.326c3.153-1.872 7.207-3.008 10.776-1.403M81.41 207.786l11 5.014-.347-1.897c-1.08-6.017-1.962-12.152-1.948-18.309l.41-38.506c.026-10.857 1.18-22.343 4.853-32.579 11.62-32.38 39.727-60.947 73.629-70.476l-21.643-11.725-25.727-13.568c-11.055-5.529-22.803-5.053-34.556-1.802-5.59 1.546-10.87 3.235-16.11 5.779-10.553 5.123-19.594 12.45-27.234 21.316-9.05 10.502-15.724 22.609-19.322 35.99-1.695 6.303-2.672 12.418-2.666 18.99l.04 44.578c.014 14.292 7.985 30.082 20.793 36.807zM142.13 89.8c-10.566 10.386-18.388 21.88-23.953 35.42-3.773 9.545-6.164 19.297-6.177 29.569l-.02 15.9c17.456-16.57 29.296-39.25 30.223-63.094z";

const STROKES = [
  "M129 246 38 197C20 187 11 168 11 150V105C11 72 28 46 55 26 76 11 106 3 127 15L215 61",
  "M153 77V107C153 141 136 173 101 193",
  "M198 236C176 251 151 256 131 245 109 235 101 217 101 194V154C101 119 120 89 148 71 170 57 195 51 214 62 235 73 245 89 245 112V230C245 243 235 251 224 246L198 235",
];

// Qoder CN wears the letters "CN" on the mark's top-right corner, drawn as
// strokes of the mark's own weight.
const CN_LETTERS =
  "M200 -1.6C190 -15.1 160 -11 160 14C160 39 190 43.1 200 29.6M224 40V-12L264 40V-12";
const CN_STROKE = 15;
// The mark stops short of the letters.
const CN_GAP = 13;

function QoderMark({
  size,
  cnLetters = false,
}: {
  size: number;
  cnLetters?: boolean;
}) {
  const maskId = useId();

  return (
    <svg
      viewBox="0 0 256 262"
      xmlns="http://www.w3.org/2000/svg"
      width={size}
      height={size}
      style={{ overflow: "visible" }}
      aria-hidden="true"
    >
      <defs>
        <mask id={maskId}>
          {STROKES.map((d, index) => (
            <path
              key={d}
              className={`qoder-pen qoder-pen-${index + 1}`}
              d={d}
              pathLength="100"
              fill="none"
              stroke="white"
              strokeWidth="30"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          ))}
          {cnLetters && (
            <path
              d={CN_LETTERS}
              fill="none"
              stroke="black"
              strokeWidth={CN_STROKE + 2 * CN_GAP}
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          )}
        </mask>
      </defs>
      <path d={MARK} fill="var(--mascot-icon-color)" mask={`url(#${maskId})`} />
      {cnLetters && (
        <path
          d={CN_LETTERS}
          fill="none"
          stroke="var(--mascot-icon-color)"
          strokeWidth={CN_STROKE}
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      )}
    </svg>
  );
}

type QoderMascotProps = { size: number };

export function QoderMascot(props: QoderMascotProps) {
  return <QoderMark {...props} />;
}

export function QoderCnMascot(props: QoderMascotProps) {
  return <QoderMark {...props} cnLetters />;
}
