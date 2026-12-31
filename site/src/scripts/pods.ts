// The life of the pods: they look at the pointer, blink, breathe, and hop when somebody touches them.
// Only pods that can be seen are moved. With less motion switched on, they look ahead and stay still.
// How they feel comes from data-mood on something around them: look, glad or afraid.
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
type Life = { x: number; y: number; blink: number; hop: number; n: number; mood: string; since: number; awake: number };
const life = new Map<HTMLElement, Life>();
const seen = new Set<HTMLElement>();
const target = { x: innerWidth * 0.5, y: innerHeight * 0.4 };
let frame = 0;
let scrolled = -1000;

function draw(now: number) {
  // While the page moves they hold still, so that all the time goes into moving it smoothly.
  if (now - scrolled < 120) return void (frame = requestAnimationFrame(draw));
  const t = now / 1000;
  // Read everything first, then write, so that the browser measures the page once.
  const places = [...seen].map((pod) => [pod, pod.getBoundingClientRect()] as const);
  for (const [pod, r] of places) {
    const s = life.get(pod)!;
    const mood = pod.closest<HTMLElement>('[data-mood]')?.dataset.mood ?? 'look';
    if (mood !== s.mood) Object.assign(s, { mood, since: now });
    const age = (now - s.since) / 1000;
    const dx = target.x - r.left - r.width / 2;
    const dy = target.y - r.top - r.height * 0.3;
    const far = Math.hypot(dx, dy) || 1;
    const pull = Math.min(1, far / 160) / far;
    s.x += (dx * pull - s.x) * 0.1;
    s.y += (dy * pull - s.y) * 0.1;
    if (t > s.blink + 0.14) s.blink = t + 1.8 + ((s.n * 3.7 + t * 1.3) % 4);
    const asleep = 'asleep' in pod.dataset || now < s.awake;
    const one = Math.max(0, 1 - (now - s.hop) / 480);
    const hop = one > 0 && one < 1 ? Math.sin(one * Math.PI) * 13 : 0;
    const joy = mood === 'glad' ? Math.abs(Math.sin(age * 6.5 + s.n * 0.8)) * 20 * Math.max(0, 1 - age / 2.6) : 0;
    const shake = mood === 'afraid' ? Math.sin(t * 46 + s.n) * 1.1 : 0;
    const up = asleep ? 0 : hop + joy;
    const breath = Math.sin(t * (asleep ? 1 : 1.5) + s.n * 1.3) * (asleep ? 0.022 : 0.014);
    const small = mood === 'afraid' ? 0.9 : 1;
    const n = (value: number, digits = 2) => value.toFixed(digits); // The same words again cost the browser nothing.
    const [body, eyes] = [pod.firstElementChild as HTMLElement, pod.querySelector<HTMLElement>('.eyes')!];
    body.style.transform = `translate(${n(shake)}px, ${n(-up)}px) skewX(${n(asleep ? 0 : -s.x * 4)}deg) scale(${n(1 - breath - up * 0.0015, 4)}, ${n((1 + breath + up * 0.003) * small, 4)})`;
    if (!asleep) eyes.style.transform = `translate(${n(s.x * r.width * 0.13, 1)}px, ${n(s.y * Math.min(r.width, r.height) * 0.1, 1)}px)`;
    const open = asleep ? 0.12 : mood === 'glad' && age < 2.6 ? 0.45 : mood === 'afraid' ? 1.25 : t > s.blink ? 0.1 : 1;
    for (const eye of eyes.children) (eye as HTMLElement).style.transform = `scaleY(${open})`;
  }
  frame = seen.size ? requestAnimationFrame(draw) : 0;
}

/** Lets a pod hop once. */
export function hop(pod?: Element | null) {
  const s = pod && life.get(pod as HTMLElement);
  if (s && performance.now() - s.hop > 500) s.hop = performance.now();
}

const inView = new IntersectionObserver((list) => {
  for (const { target: el, isIntersecting } of list) {
    const pod = el as HTMLElement;
    pod.classList.toggle('seen', isIntersecting);
    if (!isIntersecting) { seen.delete(pod); continue; }
    if (!seen.size && !frame) frame = requestAnimationFrame(draw);
    seen.add(pod);
    // Those in a crowd wake up one after another when somebody comes by.
    const s = life.get(pod)!;
    if (pod.closest('.crowd') && 'asleep' in pod.dataset) {
      delete pod.dataset.asleep;
      s.awake = performance.now() + 500 + (s.n % 9) * 130;
    }
  }
}, { rootMargin: '40px' });

export function start() {
  const pods = [...document.querySelectorAll<HTMLElement>('[data-pod]')];
  if (calm) return pods.forEach((pod) => pod.closest('.crowd') && delete pod.dataset.asleep);
  pods.forEach((pod, n) => {
    life.set(pod, { x: 0, y: 0, blink: performance.now() / 1000 + 1 + ((n * 0.77) % 3), hop: 0, n, mood: 'look', since: 0, awake: 0 });
    inView.observe(pod);
  });
  addEventListener('scroll', () => (scrolled = performance.now()), { passive: true });
  const cabinets = document.querySelectorAll<HTMLElement>('.cabinet');
  addEventListener('pointermove', (event) => {
    target.x = event.clientX;
    target.y = event.clientY;
    const cabinet = (event.target as Element).closest?.<HTMLElement>('.cabinet');
    if (!cabinet) return;
    const r = cabinet.getBoundingClientRect();
    cabinet.style.setProperty('--x', `${event.clientX - r.left}px`);
    cabinet.style.setProperty('--y', `${event.clientY - r.top}px`);
  }, { passive: true });
  cabinets.forEach((cabinet) => cabinet.addEventListener('pointerleave', () => cabinet.style.setProperty('--x', '-400px')));
  document.addEventListener('pointerover', (event) => hop((event.target as Element).closest?.('.bay, .crowd > span')?.querySelector('[data-pod]')));
}
