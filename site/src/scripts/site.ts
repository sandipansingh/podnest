// Motion and small controls of the website. Without JavaScript, or with less motion switched on,
// everything is simply there.
import { dock } from './dock';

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

// Titles: each letter rolls up from below.
for (const title of all('[data-roll]')) {
  let n = 0;
  if (!calm) {
    for (const line of all('.line', title)) {
      const words = (line.textContent ?? '').split(' ');
      line.textContent = '';
      words.forEach((word, i) => {
        const box = document.createElement('span');
        box.style.whiteSpace = 'nowrap';
        for (const letter of word) {
          const char = document.createElement('span');
          char.className = 'char';
          const inner = document.createElement('i');
          inner.textContent = letter;
          inner.style.setProperty('--n', String(n++));
          char.append(inner);
          box.append(char);
        }
        line.append(...(i ? [' ', box] : [box]));
      });
    }
  }
  title.classList.add('ready');
  watch(title, (seen) => seen && title.classList.add('in'), 0.4);
}
for (const el of all('[data-in]')) watch(el, (seen) => seen && el.classList.add('in'), 0.1);

// The word in the first title that changes.
for (const el of all('[data-swap]')) {
  if (calm) break;
  const words = el.dataset.swap!.split(',');
  let i = 0;
  loop(el, async () => {
    await wait(2600);
    const next = words[(i = (i + 1) % words.length)];
    const old = el.offsetWidth;
    await Promise.all([...letters(el)].map((letter, n) => move(letter, n, '0', '-0.5em', 1, 0)));
    el.textContent = '';
    for (const char of next) {
      const letter = document.createElement('i');
      letter.textContent = char;
      el.append(letter);
    }
    const width = el.offsetWidth;
    el.animate([{ width: `${old}px` }, { width: `${width}px` }], { duration: 450, easing: 'cubic-bezier(0.22,1,0.36,1)' });
    await Promise.all([...letters(el)].map((letter, n) => move(letter, n, '0.5em', '0', 0, 1)));
  });
}
function letters(el: HTMLElement) {
  if (!el.children.length) {
    const word = el.textContent ?? '';
    el.textContent = '';
    for (const char of word) el.append(Object.assign(document.createElement('i'), { textContent: char }));
  }
  return el.children as HTMLCollectionOf<HTMLElement>;
}
function move(el: HTMLElement, n: number, from: string, to: string, a: number, b: number) {
  return el.animate(
    [{ transform: `translateY(${from})`, opacity: a, filter: a ? 'none' : 'blur(3px)' }, { transform: `translateY(${to})`, opacity: b, filter: b ? 'none' : 'blur(3px)' }],
    { duration: 320, delay: n * 28, easing: 'cubic-bezier(0.22,1,0.36,1)', fill: 'both' },
  ).finished;
}

// Scenes: their parts appear one after another, stay for a while, and begin again.
for (const scene of all('[data-play]')) {
  if (calm) continue;
  const parts = all('[data-at]', scene);
  scene.classList.add('playing');
  loop(scene, async (seen) => {
    let now = 0;
    for (const part of parts) {
      const at = Number(part.dataset.at);
      await wait(at - now);
      now = at;
      part.classList.add('here');
      if (!seen()) break;
    }
    await wait(Math.max(Number(scene.dataset.play) - now, 2500));
    parts.forEach((part) => part.classList.remove('here'));
    await wait(350);
  });
}

// The log of a deploy.
for (const box of all('[data-build]')) {
  const logs: Record<string, string[]> = JSON.parse(box.dataset.build!);
  const log = box.querySelector<HTMLElement>('[data-log]')!;
  const state = box.querySelector<HTMLElement>('[data-state]')!;
  const bar = box.querySelector<HTMLElement>('.progress i')!;
  const kinds = all<HTMLButtonElement>('.seg button', box);
  let run = 0;
  const say = (text: string, second: number, good = false) => {
    const line = document.createElement('li');
    const time = document.createElement('time');
    time.textContent = `12:04:${String(second).padStart(2, '0')}`;
    line.append(time, text);
    line.classList.toggle('ok', good);
    log.append(line);
  };
  const show = (building: boolean, part: number) => {
    state.classList.toggle('on', !building);
    state.lastElementChild!.textContent = building ? 'Building' : 'Live';
    bar.style.transform = `scaleX(${part})`;
  };
  const play = async (kind: string) => {
    const mine = ++run;
    const lines = logs[kind];
    log.textContent = '';
    show(true, 0);
    for (const [i, line] of lines.entries()) {
      if (!calm) await wait(i ? 620 : 300);
      if (mine !== run) return;
      say(line, i * 7 + 1);
      show(true, (i + 1) / (lines.length + 1));
    }
    if (!calm) await wait(600);
    if (mine !== run) return;
    say('Live at https://shop.example.com', 54, true);
    show(false, 1);
  };
  const pick = (button: HTMLButtonElement) => {
    kinds.forEach((other) => other.setAttribute('aria-pressed', String(other === button)));
    play(button.textContent!);
  };
  kinds.forEach((button) => button.addEventListener('click', () => pick(button)));
  box.querySelector('[data-again]')!.addEventListener('click', () => play(kinds.find((b) => b.ariaPressed === 'true')!.textContent!));
  if (calm) show(false, 1);
  else {
    let i = -1;
    let touched = false;
    box.addEventListener('pointerdown', () => (touched = true));
    loop(box, async () => {
      if (touched) return void (await wait(1000));
      i = (i + 1) % kinds.length;
      pick(kinds[i]);
      await wait(9500);
    });
  }
}

// Going back to an earlier version.
for (const box of all('[data-back]')) {
  if (calm) break;
  const rows = all('li', box);
  const toast = box.querySelector('[data-toast] span')!;
  const live = (n: number) => {
    rows.forEach((row, i) => {
      row.classList.toggle('live', i === n);
      row.querySelector('.badge')!.textContent = i === n ? 'Live' : 'Ready';
    });
    toast.textContent = n ? `Visitors see deploy ${47 - n} again` : 'Visitors see deploy 47';
  };
  let to = 0;
  loop(box, async () => {
    await wait(2200);
    to = to === 0 ? 1 : to === 1 ? 2 : 0;
    const button = rows[to].querySelector('.btn')!;
    button.classList.add('press');
    toast.textContent = `Going back to deploy ${47 - to}`;
    if (to === 0) toast.textContent = 'Going forward to deploy 47';
    await wait(900);
    button.classList.remove('press');
    live(to);
    await wait(1800);
  });
}

// Tabs. With a time they go on by themselves until somebody uses them.
for (const box of all('[data-tabs]')) {
  const tabs = all<HTMLButtonElement>('[role=tab]', box);
  const time = Number(box.dataset.tabs);
  const open = (n: number, focus = false) => {
    tabs.forEach((tab, i) => {
      tab.setAttribute('aria-selected', String(i === n));
      tab.tabIndex = i === n ? 0 : -1;
      document.getElementById(tab.getAttribute('aria-controls')!)!.hidden = i !== n;
    });
    if (focus) tabs[n].focus();
  };
  let used = false;
  const stop = () => {
    used = true;
    box.classList.remove('run');
  };
  tabs.forEach((tab, i) => {
    tab.addEventListener('click', () => (stop(), open(i)));
    tab.addEventListener('keydown', (event) => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
      if (!step) return;
      event.preventDefault();
      stop();
      open((i + step + tabs.length) % tabs.length, true);
    });
  });
  if (time && !calm) {
    let n = 0;
    box.style.setProperty('--time', `${time}ms`);
    loop(box, async () => {
      if (used) return void (await wait(1000));
      box.classList.add('run');
      open(n);
      await wait(time);
      n = (n + 1) % tabs.length;
    });
  }
}

// The search in the list of services.
for (const box of all('[data-shelf]')) {
  const field = box.querySelector('[data-find]')!;
  if (calm) break;
  const items = all('li', box);
  const words = ['cms', 'analytics', 'n8n'];
  let n = 0;
  const filter = () => {
    const text = field.textContent!;
    items.forEach((item) => {
      const hit = item.dataset.kind!.includes(text);
      item.classList.toggle('off', !hit);
      item.classList.toggle('hit', text.length > 1 && hit);
    });
  };
  loop(box, async () => {
    for (const letter of words[n]) {
      field.textContent += letter;
      filter();
      await wait(150);
    }
    await wait(2400);
    while (field.textContent) {
      field.textContent = field.textContent.slice(0, -1);
      filter();
      await wait(60);
    }
    await wait(700);
    n = (n + 1) % words.length;
  });
}

// One field after another lights up.
for (const box of all('[data-walk]')) {
  if (calm) break;
  const items = [...box.children];
  let n = 0;
  loop(box, async () => {
    items.forEach((item, i) => item.classList.toggle('on', i === n));
    await wait(3000);
    n = (n + 1) % items.length;
  });
}

for (const box of all('[data-filter]')) {
  const cards = all('[data-group]', box.closest('.wrap')!.querySelector('.grid')!);
  const buttons = all<HTMLButtonElement>('button', box);
  buttons.forEach((button) =>
    button.addEventListener('click', () => {
      buttons.forEach((other) => other.setAttribute('aria-pressed', String(other === button)));
      cards.forEach((card) => (card.hidden = button.dataset.group !== 'all' && card.dataset.group !== button.dataset.group));
    }),
  );
}

// A line that keeps going, such as the processor of an app.
for (const svg of all<SVGSVGElement>('[data-chart]')) {
  const number = svg.parentElement!.querySelector('[data-number]')!;
  const points = Array.from({ length: 41 }, (_, i) => next(i));
  function next(i: number) {
    return 22 + 9 * Math.sin(i / 2.3) + 6 * Math.sin(i / 0.9) + (i % 17 > 13 ? 26 : 0);
  }
  let at = points.length;
  const draw = () => {
    const line = points.map((p, i) => `${i ? 'L' : 'M'}${i * 14} ${(140 - p * 1.7).toFixed(1)}`).join('');
    svg.querySelector('.line')!.setAttribute('d', line);
    svg.querySelector('.area')!.setAttribute('d', `${line}V150H0Z`);
    number.textContent = `${points.at(-1)!.toFixed(1)}%`;
  };
  draw();
  if (!calm) loop(svg, async () => {
    await wait(700);
    points.shift();
    points.push(next(at++));
    draw();
  });
}

for (const el of all('[data-count]')) {
  if (calm) break;
  const end = Number(el.dataset.count);
  let done = false;
  watch(el, (seen) => {
    if (!seen || done) return;
    done = true;
    const start = performance.now();
    const step = (now: number) => {
      const part = Math.min((now - start) / 1200, 1);
      el.textContent = String(Math.round(end * (1 - (1 - part) ** 4)));
      if (part < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  });
}

for (const button of all<HTMLButtonElement>('[data-copy]')) {
  button.addEventListener('click', async () => {
    await navigator.clipboard.writeText(button.dataset.copy!);
    button.setAttribute('aria-label', 'Copied');
    button.classList.add('ok');
    await wait(1600);
    button.setAttribute('aria-label', 'Copy the command');
    button.classList.remove('ok');
  });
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

for (const box of all('[data-dock]')) dock(box, calm, watch);
