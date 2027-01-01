// Motion and small controls of the website. Without JavaScript, or with less motion switched on,
// everything is simply there.
import { copy } from './copy';
import { dots } from './dots';
import { hop, start } from './pods';
import { sparks } from './sparks';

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

// Titles: each word rolls up from below when the title comes into view, and again the next time.
// Words and not letters, because a slow computer cannot move thirty small things at once.
for (const title of all('[data-fall], .part h2.title')) {
  if (calm) break;
  if (title.children.length) continue;
  let n = 0;
  title.setAttribute('aria-label', title.textContent!);
  const make = (name: string, inside: (string | Node)[]) => {
    const box = Object.assign(document.createElement('span'), { className: name });
    box.append(...inside);
    return box;
  };
  const words = title.textContent!.split(' ').map((word) => {
    const roll = Object.assign(document.createElement('i'), { textContent: word });
    roll.style.setProperty('--n', String(n++));
    return make('word', [roll]);
  });
  const line = make('', words.flatMap((word, i) => (i ? [' ', word] : [word])));
  line.setAttribute('aria-hidden', 'true');
  title.replaceChildren(line);
  title.classList.add('ready');
  new IntersectionObserver(([...list]) => {
    const { intersectionRatio: part, boundingClientRect: box } = list.at(-1)!;
    if (part >= 0.35 || box.bottom < 0) title.classList.add('in');
    else if (!part && box.top > 0) title.classList.remove('in');
  }, { threshold: [0, 0.35] }).observe(title);
}

/** Runs something once per picture while the page moves and the part is close. */
function onScroll(near: Element, run: () => void) {
  let asked = false;
  let close = false;
  new IntersectionObserver((list) => { close = list.at(-1)!.isIntersecting; run(); }, { rootMargin: '30% 0px' }).observe(near);
  const ask = () => !close || asked || ((asked = true), requestAnimationFrame(() => ((asked = false), run())));
  addEventListener('scroll', ask, { passive: true });
  addEventListener('resize', ask);
}

// Long sentences: the words light up as fast as you scroll. Each word changes its color and not its opacity,
// and only in small steps: Safari draws every word with an opacity on its own, and the page behind it again.
// "reads" gives the sentence a layer of its own, so only the sentence is drawn again and not the page.
for (const text of all('[data-read]')) {
  if (calm) break;
  const walk = document.createTreeWalker(text, NodeFilter.SHOW_TEXT);
  const parts: Text[] = [];
  while (walk.nextNode()) parts.push(walk.currentNode as Text);
  const words = parts.flatMap((part) => {
    const made = part.data.split(/(\s+)/).filter(Boolean).map((word) => (word.trim() ? Object.assign(document.createElement('span'), { textContent: word }) : word));
    part.replaceWith(...made);
    return made.filter((word) => typeof word !== 'string') as HTMLElement[];
  });
  const lit: number[] = [];
  onScroll(text, () => {
    const { top, bottom } = text.getBoundingClientRect();
    if (top > innerHeight * 1.2 || bottom < -200) return;
    const p = (innerHeight * 0.88 - top) / (innerHeight * 0.38 + bottom - top);
    words.forEach((word, i) => {
      const part = Math.round(Math.min(1, Math.max(0.16, p * (words.length + 5) - i)) * 20) * 5;
      if (part === lit[i]) return;
      lit[i] = part;
      word.style.color = part === 100 ? '' : `color-mix(in srgb, currentcolor ${part}%, transparent)`;
    });
  });
  new IntersectionObserver((list) => text.classList.toggle('reads', list.at(-1)!.isIntersecting), { rootMargin: '30% 0px' }).observe(text);
}
// On the other pages, what lies below the first screen comes in as you scroll.
for (const el of all('.part :is(.bricks, .facts, .stairs, .also, .states, .services) > li, .part .price li, .invite')) if (el.getBoundingClientRect().top > innerHeight) el.dataset.in = '';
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
  const title = box.querySelector<HTMLElement>('.said');
  // The ground moves from the tool before to the new one. A quick second click goes on from where it is.
  let ground: HTMLElement | undefined;
  // The ground is a little wider than the words, as in site.css.
  const wide = (tab: Element) => {
    const { left, top, width, height } = tab.getBoundingClientRect();
    const more = parseFloat(getComputedStyle(tab).fontSize) * 0.11;
    return new DOMRect(left - more, top, width + more * 2, height);
  };
  const slide = (from: DOMRect, to: DOMRect) => {
    ground?.remove();
    const base = title!.getBoundingClientRect();
    const mine = (ground = Object.assign(document.createElement('i'), { className: 'said-ground' }));
    const at = (r: DOMRect) => `translate(${r.left - base.left}px, ${r.top - base.top}px) scale(${r.width / to.width}, ${r.height / to.height})`;
    Object.assign(mine.style, { width: `${to.width}px`, height: `${to.height}px` });
    title!.append(mine);
    title!.classList.add('slides');
    mine.animate([{ transform: at(from) }, { transform: at(to) }], { duration: 320, easing: 'cubic-bezier(0.22, 1, 0.36, 1)', fill: 'both' }).onfinish = () => {
      mine.remove();
      if (ground !== mine) return;
      ground = undefined;
      title!.classList.remove('slides');
    };
  };
  const open = (n: number, focus = false) => {
    const before = tabs.find((tab) => tab.ariaSelected === 'true')!;
    if (title && !calm && before !== tabs[n]) slide(ground?.getBoundingClientRect() ?? wide(before), wide(tabs[n]));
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
  const deploy = async (bay: HTMLElement, byHand = false) => {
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
    if (byHand) sparks(bay.querySelector('.well'));
    say(`${place} is up`, '#4ade80', 2600);
  };
  bays.forEach((bay) => bay.addEventListener('click', () => deploy(bay, true)));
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

// The free place in the last row: your app comes down into it, and the others are glad.
for (const spot of all('[data-spot]')) {
  const others = all('.crowd > *', spot.closest('section')!);
  const pod = spot.querySelector<HTMLElement>('[data-pod]')!;
  const says = spot.querySelector('.spot-says')!;
  let turn = 0;
  const come = async () => {
    if (spot.classList.contains('taken')) return hop(pod);
    const mine = ++turn;
    spot.classList.add('taken');
    says.textContent = 'live';
    await wait(calm ? 0 : 520);
    const here = others.indexOf(spot);
    for (let far = 1; far < others.length && mine === turn; far++) {
      for (const other of [others[here - far], others[here + far]]) hop(other?.querySelector('[data-pod]'));
      await wait(70);
    }
  };
  spot.addEventListener('click', () => (come(), setTimeout(sparks, 420, spot)));
  spot.closest('section')!.querySelector('.btn')!.addEventListener('pointerenter', come);
  if (calm) continue;
  watch(spot, async (seen) => {
    const mine = ++turn;
    if (seen) return void (await wait(2400), mine === turn && come());
    spot.classList.remove('taken');
    says.textContent = 'your app';
  }, 0);
}

// One push on its way down: the styles hold the pod beside the text, and here it only says where it is.
for (const way of all('[data-way]')) {
  const lift = way.querySelector<HTMLElement>('[data-lift]')!;
  const stops = all('.stop', way);
  const words = lift.querySelector('b')!;
  if (calm) {
    words.textContent = 'live';
    continue;
  }
  way.classList.add('moves');
  onScroll(way, () => {
    // Read everything first, then write, so that the browser measures the page once.
    const line = lift.getBoundingClientRect().top + 50;
    const passed = stops.map((stop) => stop.getBoundingClientRect().top < line);
    stops.forEach((stop, i) => stop.classList.toggle('on', passed[i]));
    const says = stops[Math.max(passed.lastIndexOf(true), 0)].dataset.liftSays!;
    if (words.textContent !== says) words.textContent = says;
  });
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

// The services: the kind in the middle of the screen opens in the cabinet. Typing finds one by name.
for (const shelf of all('[data-shelf]')) {
  const kinds = all<HTMLButtonElement>('[data-shelf-kind]', shelf);
  const bays = all('[data-shelf-bays]', shelf);
  const field = document.querySelector<HTMLInputElement>('[data-shelf-find]')!;
  const [says, more, none] = ['says', 'more', 'none'].map((name) => shelf.querySelector<HTMLElement>(`[data-shelf-${name}]`)!);
  const cabinet = shelf.querySelector('.cabinet')!;
  const [first, all_] = [says.textContent!, more.firstChild!.textContent!];
  let open = kinds[0].dataset.shelfKind!;
  // The list follows the page at once. The cabinet waits until the page rests on a kind: then those inside
  // go down, and the next ones come up. So a quick scroll ends in one calm change instead of eight.
  let shown = open;
  let timer = 0;
  let busy = false;
  const show = (name: string) => {
    shown = name;
    bays.forEach((box) => (box.classList.remove('leaves'), (box.hidden = box.dataset.shelfBays !== name)));
  };
  const later = () => (clearTimeout(timer), (timer = window.setTimeout(change, 170)));
  async function change() {
    const words = () => field.value.trim();
    if (busy || words() || shown === open) return;
    if (calm) return show(open);
    busy = true;
    bays.find((box) => box.dataset.shelfBays === shown)?.classList.add('leaves');
    await wait(300);
    if (!words()) show(open);
    await wait(650);
    busy = false;
    if (shown !== open) later();
  }
  const choose = (kind: HTMLButtonElement) => {
    if (kind.dataset.shelfKind === open) return;
    open = kind.dataset.shelfKind!;
    kinds.forEach((other) => (other.classList.toggle('on', other === kind), other.setAttribute('aria-pressed', String(other === kind))));
    later();
  };
  // Beside the list the middle of the screen counts, and on a phone the middle of what is left under the cabinet.
  const side = cabinet.parentElement!;
  const line = (after = false) => {
    const under = cabinet.getBoundingClientRect();
    if (under.left > kinds[0].getBoundingClientRect().left + 100) return innerHeight / 2;
    // After a tap the cabinet hangs under the menu, wherever it is now.
    const bottom = under.bottom - (after ? side.getBoundingClientRect().top - parseFloat(getComputedStyle(side).top) : 0);
    return bottom + (innerHeight - bottom) * 0.35;
  };
  const middle = (kind: Element) => { const { top, height } = kind.getBoundingClientRect(); return top + height / 2; };
  onScroll(shelf, () => {
    const { top, bottom } = shelf.getBoundingClientRect();
    if (top > innerHeight || bottom < 0) return;
    const at = line();
    choose(kinds.reduce((best, kind) => (Math.abs(middle(kind) - at) < Math.abs(middle(best) - at) ? kind : best)));
  });
  kinds.forEach((kind) => kind.addEventListener('click', () => {
    field.value = '';
    find();
    scrollBy({ top: middle(kind) - line(true), behavior: calm ? 'auto' : 'smooth' });
  }));

  type Found = { slug: string; name: string; words: string; tone: string; ink: string; path: string };
  let list: Promise<Found[]> | undefined;
  const load = () => (list ??= fetch('/services.json').then((answer) => answer.json()));
  const places = all<HTMLAnchorElement>('[data-shelf-bays=found] a', shelf);
  let turn = 0;
  async function find() {
    const word = field.value.trim().toLowerCase();
    const mine = ++turn;
    shelf.classList.toggle('finds', !!word);
    if (!word) {
      [says.textContent, more.firstChild!.textContent, none.hidden] = [first, all_, true];
      more.setAttribute('href', '/templates/');
      return show(open);
    }
    const everyone = await load();
    if (mine !== turn) return;
    const hits = everyone.filter((one) => word.split(/\s+/).every((part) => one.words.includes(part)));
    hits.sort((a, b) => Number(!a.name.toLowerCase().startsWith(word)) - Number(!b.name.toLowerCase().startsWith(word)));
    places.forEach((place, i) => {
      const hit = hits[i];
      place.classList.toggle('gone', !hit);
      if (!hit) return place.removeAttribute('href');
      place.href = `/templates/${hit.slug}/`;
      place.style.setProperty('--glow', hit.tone);
      place.querySelector<HTMLElement>('.pod')!.style.setProperty('--c', hit.tone);
      place.querySelector('svg')!.setAttribute('fill', hit.ink);
      place.querySelector('path')!.setAttribute('d', hit.path);
      place.querySelector('[data-tag]')!.textContent = hit.name;
    });
    none.hidden = hits.length > 0;
    says.textContent = hits.length === 1 ? 'One fits.' : hits.length ? `${hits.length} fit.` : 'Try a shorter word.';
    more.firstChild!.textContent = hits.length > 12 ? `See all ${hits.length}` : all_;
    more.setAttribute('href', hits.length > 12 ? `/templates/?q=${encodeURIComponent(word)}` : '/templates/');
    show('found');
  }
  field.addEventListener('focus', load);
  field.addEventListener('input', find);
}

for (const table of all('[data-role]')) {
  const buttons = all<HTMLButtonElement>('button', table);
  const says = document.querySelector('[data-role-says]')!;
  buttons.forEach((button) => button.addEventListener('click', () => {
    const open = button.ariaPressed !== 'true';
    button.setAttribute('aria-pressed', String(open));
    button.classList.toggle('shut', !open);
    if (open) hop(button.querySelector('[data-pod]'));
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
