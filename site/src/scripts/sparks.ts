// A few sparks where somebody made an app go live. They move without the page being measured or drawn
// again, and are gone after half a second.
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const COUNT = 9;

/** Lets sparks fly up inside an element that is a place of its own, such as the well of a bay. */
export function sparks(where?: Element | null) {
  if (calm || !where || where.querySelector('.spark')) return;
  for (let i = 0; i < COUNT; i++) {
    const spark = Object.assign(document.createElement('i'), { className: 'spark' });
    const side = (i / (COUNT - 1) - 0.5) * 2;
    const [x, y] = [side * 62, -34 - (1 - side * side) * 34 - (i % 2) * 14];
    where.append(spark);
    const flight = spark.animate(
      [{ transform: 'scale(0.4)', opacity: 1 }, { transform: `translate(${x}px, ${y}px)`, opacity: 1, offset: 0.55 }, { transform: `translate(${x * 1.15}px, ${y + 16}px) scale(0.2)`, opacity: 0 }],
      { duration: 560, delay: (i % 3) * 25, easing: 'cubic-bezier(0.22, 1, 0.36, 1)', fill: 'both' },
    );
    flight.onfinish = flight.oncancel = () => spark.remove();
  }
}
