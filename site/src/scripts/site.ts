// Motion and small controls of the website. Without JavaScript, or with less motion switched on,
// everything is simply there.
import { copy } from './copy';
import { dots } from './dots';
import { hop, start } from './pods';

const all = <T extends Element = HTMLElement>(what: string, from: ParentNode = document) => [...from.querySelectorAll<T>(what)];
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** Tells when something comes into view and when it leaves. */
const watch = (el: Element, change: (seen: boolean) => void, part = 0.25) =>
  new IntersectionObserver((list) => change(list[list.length - 1].isIntersecting), { threshold: part }).observe(el);

/** Repeats something only while it can be seen, so nothing runs in the background. */
function loop(el: Element, round: (seen: () => boolean) => Promise<void>) {
  let seen = false;
  let busy = false;
  watch(el, async (now) => {
    seen = now;
    if (!now || busy) return;
    busy = true;
    while (seen) await round(() => seen);
    busy = false;
  });
}

// Titles: light goes over the words, one after another.
for (const title of all('[data-fall]')) {
  if (calm) break;
  const words = title.textContent!.split(' ');
  title.replaceChildren(...words.flatMap((word, i) => {
    const box = Object.assign(document.createElement('span'), { textContent: word });
    box.style.setProperty('--n', String(i));
    return i ? [' ', box] : [box];
  }));
  title.classList.add('ready');
  watch(title, (seen) => seen && title.classList.add('in'), 0.4);
}
for (const el of all('[data-in]')) watch(el, (seen) => seen && el.classList.add('in'), 0.1);

// Scenes: their parts appear one after another, stay for a while, and begin again.
for (const scene of all('[data-play]')) {
  if (calm) continue;
  const parts = all('[data-at]', scene);
  const rest = (part: HTMLElement) => {
    part.classList.remove('here');
    if ('wakes' in part.dataset) part.querySelector<HTMLElement>('[data-pod]')!.dataset.asleep = '';
  };
  parts.forEach(rest);
  scene.classList.add('playing');
  loop(scene, async (seen) => {
    let now = 0;
    for (const part of parts) {
      const at = Number(part.dataset.at);
      await wait(at - now);
      now = at;
      part.classList.add('here');
      if ('wakes' in part.dataset) (delete part.querySelector<HTMLElement>('[data-pod]')!.dataset.asleep, hop(part.querySelector('[data-pod]')));
      if (!seen()) break;
    }
    await wait(Math.max(Number(scene.dataset.play) - now, 2500));
    parts.forEach(rest);
    await wait(350);
  });
}

// Tabs.
for (const box of all('[data-tabs]')) {
  const tabs = all<HTMLButtonElement>('[role=tab]', box);
  const open = (n: number, focus = false) => {
    tabs.forEach((tab, i) => {
      tab.setAttribute('aria-selected', String(i === n));
      tab.tabIndex = i === n ? 0 : -1;
      document.getElementById(tab.getAttribute('aria-controls')!)!.hidden = i !== n;
    });
    if (focus) tabs[n].focus();
  };
  tabs.forEach((tab, i) => {
    tab.addEventListener('click', () => open(i));
    tab.addEventListener('keydown', (event) => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
      if (!step) return;
      event.preventDefault();
      open((i + step + tabs.length) % tabs.length, true);
    });
  });
}

start();

// The cabinet at the top: a click deploys a pod again behind its door, or brings one into a free place.
// Now and then one goes by itself.
for (const rack of all('[data-rack]')) {
  const show = dots(rack.querySelector<HTMLCanvasElement>('[data-dots]')!);
  const bays = all('[data-place]', rack);
  let turn = 0;
  const say = async (words: string, tone?: string, stay = 0) => {
    const mine = ++turn;
    show(words, tone);
    if (stay && (await wait(stay), mine === turn)) show('Hello');
  };
  const deploy = async (bay: HTMLElement) => {
    if (bay.classList.contains('busy')) return;
    const { place } = bay.dataset;
    const tag = bay.querySelector('[data-tag]')!;
    const pod = bay.querySelector<HTMLElement>('[data-pod]')!;
    bay.classList.add('busy');
    if ('free' in bay.dataset) {
      delete bay.dataset.free;
      bay.classList.remove('free');
      pod.classList.add('arrives');
      tag.textContent = place!;
      bay.setAttribute('aria-label', `${place}, live. Deploy it again`);
      await wait(700);
    } else {
      bay.classList.add('shut');
      tag.textContent = 'building';
      say('Building');
      await wait(1700);
      bay.classList.remove('shut');
      tag.textContent = place!;
      await wait(330);
    }
    bay.classList.remove('busy');
    hop(pod);
    say(`${place} is up`, '#4ade80', 2600);
  };
  bays.forEach((bay) => bay.addEventListener('click', () => deploy(bay)));
  let n = 0;
  if (!calm) loop(rack, async (seen) => {
    await wait(n ? 5200 : 3200);
    if (!seen()) return;
    const ready = bays.filter((bay) => !('free' in bay.dataset) && bay.offsetParent && !bay.matches(':hover'));
    await deploy(ready[(n++ * 3) % ready.length]);
  });
}
for (const canvas of all<HTMLCanvasElement>('[data-dots]')) if (!canvas.closest('[data-rack]')) dots(canvas);

// Whoever comes near the last button is welcome.
for (const part of all('[data-cheer]')) {
  const button = part.querySelector('.btn')!;
  for (const [event, mood] of [['pointerenter', 'glad'], ['focus', 'glad'], ['pointerleave', 'look'], ['blur', 'look']]) button.addEventListener(event, () => (part.dataset.mood = mood));
}

// One push on its way down: the pod follows the page, and says where it is.
for (const way of all('[data-way]')) {
  const lift = way.querySelector<HTMLElement>('[data-lift]')!;
  const stops = all('.stop', way);
  if (calm) {
    lift.textContent = 'live';
    continue;
  }
  way.classList.add('moves');
  let asked = false;
  const place = () => {
    asked = false;
    const { top, height } = way.getBoundingClientRect();
    const line = innerHeight * 0.55;
    way.style.setProperty('--p', String(Math.min(Math.max((line - top) / height, 0), 1)));
    let says = stops[0];
    for (const stop of stops) {
      const here = stop.getBoundingClientRect().top < line + 40;
      stop.classList.toggle('on', here);
      if (here) says = stop;
    }
    lift.textContent = says.dataset.liftSays!;
  };
  addEventListener('scroll', () => asked || ((asked = true), requestAnimationFrame(place)), { passive: true });
  addEventListener('resize', place);
  place();
}
for (const box of all('[data-pull]')) {
  const buttons = all<HTMLButtonElement>('button', box);
  buttons.forEach((button) => button.addEventListener('click', () => buttons.forEach((other) => {
    other.setAttribute('aria-pressed', String(other === button));
    other.classList.toggle('shut', other !== button);
  })));
}

// The question of an AI.
for (const box of all('[data-ask]')) {
  const text = box.querySelector('[data-ask-text]')!;
  const [yes, no, undo] = ['yes', 'no', 'undo'].map((name) => box.querySelector<HTMLButtonElement>(`[data-${name}]`)!);
  const question = text.innerHTML;
  const say = (state: string, words: string) => {
    box.dataset.ask = state;
    box.dataset.mood = state === 'no' ? 'glad' : 'look';
    all('.held .bay', box).forEach((bay) => bay.classList.toggle('shut', state === 'yes'));
    text.innerHTML = words;
    yes.hidden = no.hidden = state !== 'wait';
    undo.hidden = state === 'wait';
    undo.textContent = state === 'yes' ? 'Take it back' : 'Ask me again';
    (state === 'wait' ? yes : undo).focus({ preventScroll: true });
  };
  yes.addEventListener('click', () => say('yes', 'Done. It stays in the bin for 7 days, in case you change your mind.'));
  no.addEventListener('click', () => say('no', 'Then it stays. Nothing was touched, and the history says who refused.'));
  undo.addEventListener('click', () => say('wait', question));
  // They know what a yes would mean.
  for (const [event, mood] of [['pointerenter', 'afraid'], ['pointerleave', 'look']]) yes.addEventListener(event, () => box.dataset.ask === 'wait' && (box.dataset.mood = mood));
}

// The wall of services: type to find, and those that fit light up.
for (const wall of all('[data-wall]')) {
  const field = document.querySelector<HTMLInputElement>('[data-wall-find]')!;
  const says = document.querySelector('[data-wall-says]')!;
  const first = says.textContent!;
  const bricks = all('a', wall);
  let last = -1;
  field.addEventListener('input', () => {
    const word = field.value.trim().toLowerCase();
    let hits = 0;
    for (const brick of bricks) {
      const hit = word.length > 1 && `${brick.textContent} ${brick.dataset.k}`.toLowerCase().includes(word);
      brick.classList.toggle('lit', hit);
      brick.classList.toggle('dim', word.length > 1 && !hit);
      hits += Number(hit);
    }
    says.textContent = word.length < 2 ? first : hits === 1 ? 'One of them fits.' : `${hits || 'None'} of them fit.`;
  });
  // Until somebody types, one brick after another lights up.
  if (!calm) loop(wall, async () => {
    await wait(420);
    if (field.value) return;
    bricks[last]?.classList.remove('lit');
    last = Math.floor(Math.random() * bricks.length);
    bricks[last].classList.add('lit');
  });
}

for (const table of all('[data-role]')) {
  const buttons = all<HTMLButtonElement>('button', table);
  const says = document.querySelector('[data-role-says]')!;
  buttons.forEach((button) => button.addEventListener('click', () => {
    const open = button.ariaPressed !== 'true';
    button.setAttribute('aria-pressed', String(open));
    button.classList.toggle('shut', !open);
    const on = buttons.filter((other) => other.ariaPressed === 'true').length;
    says.textContent = on ? `This role has ${on} of ${buttons.length} rights.` : 'This role may do nothing.';
  }));
}

for (const button of all('[data-reel]')) {
  const reel = document.querySelector('.reel')!;
  button.addEventListener('click', () => reel.scrollBy({ left: Number(button.dataset.reel) * reel.firstElementChild!.clientWidth, behavior: calm ? 'auto' : 'smooth' }));
}

for (const button of all<HTMLButtonElement>('[data-copy]')) {
  button.addEventListener('click', () =>
    copy(button, () => button.dataset.copy!, (result) =>
      button.setAttribute('aria-label', result === 'yes' ? 'Copied' : result === 'no' ? 'Could not copy' : 'Copy the command')));
}

// Menus.
for (const button of all<HTMLButtonElement>('.drop > button')) {
  const set = (open: boolean) => button.setAttribute('aria-expanded', String(open));
  button.addEventListener('click', () => set(button.ariaExpanded !== 'true'));
  button.parentElement!.addEventListener('focusout', (event) => {
    if (!button.parentElement!.contains(event.relatedTarget as Node)) set(false);
  });
  button.parentElement!.addEventListener('keydown', (event) => {
    if (event.key === 'Escape') (set(false), button.focus());
  });
}
const burger = document.querySelector<HTMLButtonElement>('.burger');
const phone = document.getElementById('phone-menu');
burger?.addEventListener('click', () => {
  phone!.hidden = !phone!.hidden;
  burger.setAttribute('aria-expanded', String(!phone!.hidden));
});
phone?.addEventListener('click', (event) => {
  if ((event.target as Element).closest('a')) burger!.click();
});
