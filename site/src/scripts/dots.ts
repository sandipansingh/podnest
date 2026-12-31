// A small display of dots, as on the front of a machine. New words come with a wave of light.
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789$.!?';
// Five by seven dots for each letter, one number for each row.
const rows = `14 17 17 31 17 17 17,30 17 17 30 17 17 30,14 17 16 16 16 17 14,30 17 17 17 17 17 30,31 16 16 30 16 16 31,31 16 16 30 16 16 16,14 17 16 23 17 17 15,17 17 17 31 17 17 17,14 4 4 4 4 4 14,7 2 2 2 2 18 12,17 18 20 24 20 18 17,16 16 16 16 16 16 31,17 27 21 21 17 17 17,17 25 21 19 17 17 17,14 17 17 17 17 17 14,30 17 17 30 16 16 16,14 17 17 17 21 18 13,30 17 17 30 20 18 17,15 16 16 14 1 1 30,31 4 4 4 4 4 4,17 17 17 17 17 17 14,17 17 17 17 17 10 4,17 17 17 21 21 27 17,17 17 10 4 10 17 17,17 17 10 4 4 4 4,31 1 2 4 8 16 31,14 17 19 21 25 17 14,4 12 4 4 4 4 14,14 17 1 6 8 16 31,30 1 1 14 1 1 30,2 6 10 18 31 2 2,31 16 30 1 1 17 14,14 16 16 30 17 17 14,31 1 2 4 8 8 8,14 17 17 14 17 17 14,14 17 17 15 1 1 14,4 15 20 14 5 30 4,0 0 0 0 0 12 12,4 4 4 4 4 0 4,14 17 1 6 4 0 4`
  .split(',').map((one) => one.split(' ').map(Number));

export function dots(el: HTMLCanvasElement) {
  const cols = Number(el.dataset.cols ?? 80);
  let lines = 13;
  const pen = el.getContext('2d')!;
  let lit = new Float32Array(cols * lines);
  let text = el.dataset.dots!.toUpperCase();
  let color = '#f2f2f2';
  let since = 0;
  let frame = 0;
  let seen = false;
  const draw = (now: number) => {
    since ||= now;
    const scale = Math.min(devicePixelRatio, 2);
    const [w, h] = [el.clientWidth, el.clientHeight];
    if (el.width !== Math.round(w * scale)) [el.width, el.height] = [Math.round(w * scale), Math.round(h * scale)];
    pen.setTransform(scale, 0, 0, scale, 0, 0);
    pen.clearRect(0, 0, w, h);
    const cell = w / cols;
    // As many rows as the frame has room for, always an odd number, so that the words stand in the middle.
    const room = Math.max(9, Math.floor((h / cell - 1) / 2) * 2 + 1);
    if (room !== lines) [lines, lit] = [room, new Float32Array(cols * room)];
    const top = (h - lines * cell) / 2;
    const over = (lines - 7) / 2;
    const first = Math.floor((cols - (text.length * 6 - 1)) / 2);
    const age = (now - since) / 1000;
    let moving = age * 90 < cols + lines + 10;
    const dot = (x: number, y: number, r: number) => (pen.beginPath(), pen.arc((x + 0.5) * cell, top + (y + 0.5) * cell, cell * r, 0, 7), pen.fill());
    for (let y = 0; y < lines; y++) for (let x = 0; x < cols; x++) {
      const i = y * cols + x;
      const col = x - first;
      const row = rows[letters.indexOf(text[Math.floor(col / 6)] ?? ' ')]?.[y - over] ?? 0;
      const on = col >= 0 && col % 6 < 5 && (row >> (4 - (col % 6))) & 1;
      const wave = calm ? 0 : Math.max(0, 1 - Math.abs(age * 90 - x - y) / 5) * 0.8;
      const goal = Math.max(on && (calm || age * 90 > x + y) ? 1 : 0, wave);
      if (Math.abs(goal - lit[i]) > 0.02) moving = true;
      lit[i] += (goal - lit[i]) * (calm ? 1 : 0.24);
      pen.globalAlpha = 0.075;
      pen.fillStyle = '#fff';
      dot(x, y, 0.34);
      if (lit[i] < 0.03) continue;
      pen.globalAlpha = lit[i];
      pen.fillStyle = color;
      dot(x, y, 0.38);
    }
    // It rests until there is something new to show.
    frame = moving && seen ? requestAnimationFrame(draw) : 0;
  };
  const wake = () => (frame ||= requestAnimationFrame(draw));
  new IntersectionObserver((list) => { seen = list.at(-1)!.isIntersecting; if (seen) wake(); }).observe(el);
  new ResizeObserver(wake).observe(el);
  return (words: string, tone = '#f2f2f2') => {
    [text, color, since] = [words.toUpperCase(), tone, 0];
    wake();
  };
}
