// Checks what the site says. Run `npm run build` first: most tests read dist/.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const dist = join(root, 'dist');
const features = JSON.parse(readFileSync(join(root, 'src/data/features.json'), 'utf8'));
const all = features.flatMap((stage) => stage.features);

const walk = (dir) =>
  readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walk(path) : [path];
  });

const htmlFiles = () => {
  assert.ok(existsSync(dist), 'dist/ is missing: run `npm run build` first');
  return walk(dist).filter((f) => f.endsWith('.html'));
};

const page = (path) => readFileSync(join(dist, path, 'index.html'), 'utf8');
const text = (html) => html.replace(/<(script|style)[\s\S]*?<\/\1>/g, ' ').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');
const unescape = (s) => s.replace(/&#x26;|&#38;|&amp;/g, '&').replace(/&#x27;|&#39;/g, "'").replace(/&quot;|&#34;|&#x22;/g, '"');

test('the features are the five beta stages', () => {
  assert.deepEqual(features.map((s) => s.stage), [1, 2, 3, 4, 5]);
  assert.equal(new Set(all.map((f) => f.name)).size, all.length, 'a feature is listed twice');
});

test('a feature is called working only with proof', () => {
  for (const f of all) {
    assert.ok(['planned', 'experimental', 'stable'].includes(f.status), `${f.name}: ${f.status}`);
    if (f.status !== 'planned') assert.ok(f.proof, `${f.name} is ${f.status} but has no proof`);
  }
});

test('the pages exist', () => {
  for (const path of ['', 'docs', ...['status', 'features', 'requirements', 'how-it-works', 'security', 'contributing'].map((name) => `docs/${name}`)]) {
    assert.ok(existsSync(join(dist, path, 'index.html')), `missing page /${path}`);
  }
});

const installer = join(root, 'public/install.sh');

test('the pages say the truth about installing', () => {
  const home = text(page(''));
  if (existsSync(installer)) {
    assert.ok(home.includes('curl -fsSL https://podnest.dev/install.sh | sh'));
    assert.match(home, /early preview/i);
    assert.doesNotMatch(home, /nothing to install/i);
    assert.equal(readFileSync(join(dist, 'install.sh'), 'utf8'), readFileSync(installer, 'utf8'));
    assert.match(readFileSync(installer, 'utf8'), /^#!/);
    return;
  }
  for (const path of ['', 'docs/status']) assert.match(text(page(path)), /nothing to install yet/i, `/${path}`);
  assert.doesNotMatch(home, /install\.sh|curl\s+-|\|\s*(sudo\s+)?(ba)?sh\b/i);
});

test('the features page shows every feature with its status', () => {
  const html = unescape(page('docs/features'));
  const rows = [...html.matchAll(/<tr data-status="(\w+)"><td>([\s\S]*?)<\/td>/g)].map((m) => [m[2].trim(), m[1]]);
  assert.deepEqual(rows, all.map((f) => [f.name, f.status]));
});

test('pages load nothing from other servers', () => {
  for (const file of htmlFiles()) {
    const html = readFileSync(file, 'utf8');
    const loads = html.match(/<(script|img|iframe|source)\b[^>]*\ssrc="(https?:)?\/\/[^"]*"|<link\b[^>]*rel="(stylesheet|preload|preconnect)"[^>]*href="(https?:)?\/\/[^"]*"/g);
    assert.equal(loads, null, `${relative(dist, file)}: ${loads}`);
  }
});

test('links inside the site go somewhere', () => {
  const broken = [];
  for (const file of htmlFiles()) {
    const html = readFileSync(file, 'utf8');
    const from = new URL(relative(dist, file).replace(/index\.html$/, ''), 'http://site/');
    for (const [, href] of html.matchAll(/<a\b[^>]*\shref="([^"]+)"/g)) {
      const url = new URL(unescape(href), from);
      if (url.host !== 'site') continue;
      let target = join(dist, decodeURIComponent(url.pathname));
      if (url.pathname.endsWith('/')) target = join(target, 'index.html');
      const anchor = decodeURIComponent(url.hash.slice(1));
      if (!existsSync(target) || (anchor && !readFileSync(target, 'utf8').includes(`id="${anchor}"`))) {
        broken.push(`${relative(dist, file)} -> ${href}`);
      }
    }
  }
  assert.deepEqual(broken, []);
});

const design = join(root, '../dashboard/design');

test('the site is dark only', () => {
  for (const file of htmlFiles()) {
    const html = readFileSync(file, 'utf8');
    assert.match(html, /<html[^>]*data-theme="dark"/, relative(dist, file));
    assert.doesNotMatch(html, /<starlight-theme-select|prefers-color-scheme: light\)/, relative(dist, file));
  }
});

test('colors come from the design tokens', () => {
  const css = readFileSync(join(root, 'src/styles/theme.css'), 'utf8');
  assert.match(css, /dashboard\/design\/tokens\.css/);
  assert.doesNotMatch(css, /#[0-9a-f]{3,8}\b|\b(rgb|hsl)a?\(/i);
});

test('pages show the logo and browser icons', () => {
  const html = page('');
  assert.match(html, /<img[^>]*src="[^"]*logo-white[^"]*\.svg"/);
  assert.match(html, /<link rel="icon" href="\/tab-icon\.svg"/);
  assert.match(html, /<link rel="apple-touch-icon" href="\/app-icon-180\.png"/);
  for (const name of ['favicon.svg', 'app-icon-180.png']) {
    assert.ok(readFileSync(join(dist, name)).equals(readFileSync(join(design, 'logo', name))), `${name} differs from dashboard/design`);
  }
});

test('the fonts and their licenses are served by the site', () => {
  const files = walk(dist);
  for (const font of ['inter-tight', 'jetbrains-mono']) {
    assert.ok(files.some((f) => f.includes(font) && f.endsWith('.woff2')), `${font} is missing`);
    assert.match(readFileSync(join(dist, `licenses/${font}-OFL.txt`), 'utf8'), /SIL OPEN FONT LICENSE/i);
  }
});

test('every file a page loads is there', () => {
  for (const file of htmlFiles()) {
    const html = readFileSync(file, 'utf8');
    for (const [, path] of html.matchAll(/<(?:link|script|img)\b[^>]*\s(?:href|src)="(\/[^"/][^"?#]*\.\w+)"/g)) {
      assert.ok(existsSync(join(dist, path)), `${relative(dist, file)}: ${path}`);
    }
  }
});

test('the home page has one title, its pictures have words, and its menu leads to parts that exist', () => {
  const html = page('');
  assert.equal((html.match(/<h1\b/g) ?? []).length, 1);
  assert.equal(html.match(/<img\b(?![^>]*\salt="[^"]+")[^>]*>/g), null);
  const links = [...html.matchAll(/<nav\b[\s\S]*?<\/nav>/g)].flatMap(([nav]) => [...nav.matchAll(/href="(\/[^"]*)"/g)].map((m) => m[1]));
  assert.ok(links.length > 10);
  for (const link of links) {
    const [path, part] = link.split('#');
    const target = readFileSync(join(dist, path, 'index.html'), 'utf8');
    if (part) assert.ok(target.includes(`id="${part}"`), link);
  }
});

test('the number of one-click services is the number that passed the test', () => {
  const checks = join(root, '../templates/checks');
  const passed = readdirSync(checks).filter((f) => f.endsWith('.json') && JSON.parse(readFileSync(join(checks, f), 'utf8')).ok === true);
  assert.match(text(page('')), new RegExp(`\\b${passed.length} services, each started in a test`));
});

test('every docs page is there as Markdown, and llms.txt lists it', () => {
  const list = readFileSync(join(dist, 'llms.txt'), 'utf8');
  for (const file of htmlFiles()) {
    const id = relative(dist, file).replace(/\/index\.html$/, '');
    if (id !== 'docs' && !id.startsWith('docs/')) continue;
    assert.match(readFileSync(join(dist, `${id}.md`), 'utf8'), /^# /, id);
    assert.ok(list.includes(`(/${id}.md)`), id);
  }
});

test('only services that passed the start test have a page, with their credit', () => {
  const checks = join(root, '../templates/checks');
  const pages = readdirSync(join(dist, 'templates'), { withFileTypes: true }).filter((entry) => entry.isDirectory()).map((entry) => entry.name);
  assert.ok(pages.length > 100);
  for (const slug of pages) {
    assert.equal(JSON.parse(readFileSync(join(checks, `${slug}.json`), 'utf8')).ok, true, slug);
    assert.match(text(page(`templates/${slug}`)), /in the collection of (Dokploy|Coolify), under the (MIT|Apache 2\.0) license/, slug);
  }
});

test('every page has one main title and a description', () => {
  for (const file of htmlFiles()) {
    const html = readFileSync(file, 'utf8');
    assert.equal((html.match(/<h1\b/g) ?? []).length, 1, relative(dist, file));
    if (!file.endsWith('404.html')) assert.match(html, /<meta name="description" content="[^"]+"/, relative(dist, file));
  }
});

test('every page has the icons, a picture for links and one address', () => {
  for (const name of ['favicon.ico', 'favicon.svg', 'tab-icon.svg', 'tab-icon-96.png', 'app-icon-180.png', 'app-icon-192.png', 'app-icon-512.png', 'app-icon-maskable.png', 'link.png', 'robots.txt', 'site.webmanifest', 'sitemap-index.xml']) {
    assert.ok(existsSync(join(dist, name)), `${name} is missing`);
  }
  for (const icon of JSON.parse(readFileSync(join(dist, 'site.webmanifest'), 'utf8')).icons) assert.ok(existsSync(join(dist, icon.src)), icon.src);
  for (const file of htmlFiles()) {
    const html = readFileSync(file, 'utf8');
    const name = relative(dist, file);
    for (const what of [/href="\/tab-icon\.svg"/, /href="\/tab-icon-96\.png"/, /href="\/site\.webmanifest"/, /property="og:image" content="https:\/\/podnest\.dev\/link\.png"/, /property="og:url"/, /name="twitter:card" content="summary_large_image"/]) {
      assert.equal((html.match(new RegExp(what, 'g')) ?? []).length, 1, `${name}: ${what}`);
    }
    assert.match(html, name === '404.html' ? /name="robots" content="noindex"/ : /rel="canonical" href="https:\/\/podnest\.dev\//, name);
  }
});

test('titles are not used twice', () => {
  const titles = htmlFiles().map((file) => readFileSync(file, 'utf8').match(/<title>([^<]*)/)[1]);
  assert.deepEqual(titles.filter((title, i) => titles.indexOf(title) !== i), []);
});

test('no bar at the side of notes, cards and menu entries', () => {
  const css = readFileSync(join(root, 'src/styles/theme.css'), 'utf8');
  assert.doesNotMatch(css, /border-(left|inline-start)/);
});

test('every script to install something is served as text', () => {
  const headers = readFileSync(join(root, 'public/_headers'), 'utf8');
  for (const name of ['install.sh', 'cli.sh', 'cli.ps1']) {
    assert.ok(headers.includes(`/${name}\n  Content-Type: text/plain; charset=utf-8\n`), name);
    assert.ok(readFileSync(join(dist, name)).equals(readFileSync(join(root, 'public', name))), name);
  }
});

test('whoever asked for less motion gets none of the small movements', () => {
  const css = readFileSync(join(root, 'src/styles/motion.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  const outside = css.slice(0, css.indexOf('@media')) + css.slice(css.indexOf('\n}') + 2).replace(/@keyframes [^\n]*/g, '');
  assert.equal(outside.trim(), '');
});

test('the build keeps the movement of the pictures readable for browsers', () => {
  const css = walk(join(dist, '_astro')).filter((file) => file.endsWith('.css')).map((file) => readFileSync(file, 'utf8')).join('');
  assert.match(css, /animation-timeline:\s*view\(inline\)[;}]/);
  assert.doesNotMatch(css, /animation:[^;}]*view\(/);
});

test('words that light up while scrolling do not make Safari draw the page again', () => {
  const script = readFileSync(join(root, 'src/scripts/site.ts'), 'utf8');
  const read = script.slice(script.indexOf("all('[data-read]')"), script.indexOf('// On the other pages'));
  assert.doesNotMatch(read, /style\.opacity/);
  assert.match(read, /toggle\('reads'/);
  assert.match(readFileSync(join(root, 'src/styles/site.css'), 'utf8'), /\.reads \{[^}]*will-change: transform/);
});

test('no page offers the old tab icons, which are dark and get a white box in Safari', () => {
  for (const file of htmlFiles()) assert.doesNotMatch(readFileSync(file, 'utf8'), /<link[^>]*href="\/favicon\./, relative(dist, file));
});
