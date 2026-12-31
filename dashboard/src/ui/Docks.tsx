const PER_ROW = 6
const ROWS = 8
const STEP = 88
const SECONDS = 18

/** When each dock gets its block. Steps of 11 out of 48 mix them, so that no row fills in order. */
const docks = Array.from({ length: PER_ROW * ROWS }, (_, at) => ({
  at,
  x: (at % PER_ROW) * STEP + (STEP - 64) / 2,
  y: Math.floor(at / PER_ROW) * STEP + 16,
  start: (((at * 11) % 48) / 48) * SECONDS,
}))

/**
 * Blocks that come down into their docks, as apps do on a server. It is only decoration: beside the
 * form on wide screens, plain CSS, and with all blocks in place for people who want less motion.
 */
export function Docks() {
  return (
    <div
      aria-hidden="true"
      className="relative overflow-hidden border-l border-line bg-panel max-lg:hidden"
    >
      <svg
        viewBox={`0 0 ${PER_ROW * STEP} ${ROWS * STEP}`}
        preserveAspectRatio="xMidYMid slice"
        className="absolute inset-0 size-full"
      >
        {docks.map(({ at, x, y, start }) => {
          // Before now, so that the first picture is not empty.
          const style = { animationDelay: `${start - SECONDS}s` }
          return (
            <g key={at} transform={`translate(${x} ${y})`}>
              <path
                d="M.5 10.5h13v34h37v-34h13v53H.5Z"
                className="fill-page stroke-line"
                strokeLinejoin="round"
              />
              <rect
                x="18"
                y="2"
                width="28"
                height="38"
                style={style}
                className="fill-selected motion-safe:animate-land"
              />
              <circle
                cx="32"
                cy="54"
                r="2"
                style={style}
                className="fill-live motion-safe:animate-lit"
              />
            </g>
          )
        })}
      </svg>
    </div>
  )
}
