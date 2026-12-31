// Checks the content pages of the docs.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const docs = fileURLToPath(new URL('../src/content/docs', import.meta.url));
const pages = readdirSync(docs, { recursive: true }).filter((f) => /\.mdx?$/.test(f));

test('every page has a title and a short description', () => {
  for (const name of pages) {
    const [, front = ''] = readFileSync(join(docs, name), 'utf8').match(/^---\n([\s\S]*?)\n---/) ?? [];
    assert.match(front, /^title: .+/m, name);
    assert.match(front, /^description: .{1,160}$/m, name);
  }
});

test('pages say a release is missing before they show how to install', () => {
  for (const name of pages) {
    const body = readFileSync(join(docs, name), 'utf8');
    if (body.includes('install.sh')) assert.match(body, /No release is published yet/, name);
  }
});
