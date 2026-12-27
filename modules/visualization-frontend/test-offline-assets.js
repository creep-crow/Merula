// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {readFileSync, readdirSync} from 'node:fs';

const at = name => new URL(name, import.meta.url);
const read = name => readFileSync(at(name), 'utf8');
const fonts = read('fonts.css');
const licenses = read('licenses.html');
const directory = 'assets/fonts/';
const families = new Set();
const paths = new Set();
for (const [_, face] of fonts.matchAll(/@font-face\s*\{([^}]+)\}/g)) {
  if (face.includes('src: local(')) continue;
  const name = face.match(/font-family:\s*"([^"]+)"/)[1];
  const url = face.match(/url\("([^"]+)"\)/)[1];
  assert.match(url, /^assets\/fonts\/[a-z-]+\.woff2$/);
  assert.match(face, /font-display:\s*swap/);
  assert.ok(!paths.has(url), 'Duplicate font URL ' + url);
  const bytes = readFileSync(at(url));
  assert.equal(bytes.subarray(0, 4).toString(), 'wOF2', url);
  assert.equal(bytes.readUInt32BE(8), bytes.length, 'Truncated WOFF2 ' + url);
  const notice = url.replace(/(?:-(?:latin|extra))?\.woff2$/, '-OFL.txt');
  assert.match(read(notice), /SIL OPEN FONT LICENSE Version 1\.1/i);
  assert.ok(licenses.includes('href="' + notice + '"'), 'License page must link to ' + notice);
  families.add(name);
  paths.add(url);
}
assert.deepEqual(families, new Set(['Sora', 'DM Sans', 'Geist Mono', 'Merula Han UI', 'Merula Han Motion']));
for (const file of readdirSync(at(directory))) {
  if (file.endsWith('.woff2')) assert.ok(paths.has(directory + file), 'Unreferenced font ' + file);
}
const symbols = new Set(Array.from(read('assets/controls.svg').matchAll(/<symbol id="([^"]+)"/g), m => m[1]));
for (const file of ['index.html', 'configuration.html', 'licenses.html']) {
  const html = read(file);
  for (const [_, path] of html.matchAll(/<link[^>]+href="([^"]+)"/g)) {
    assert.ok(readFileSync(at(path)).length > 0, file + ' ' + path);
    if (path.endsWith('.woff2')) assert.ok(paths.has(path));
  }
  for (const [_, id] of html.matchAll(/<use href="assets\/controls\.svg#([^"]+)"/g)) {
    assert.ok(symbols.has(id), 'Missing control symbol ' + id);
  }
}
console.log('PASS offline typefaces, WOFF2 headers, license links, page assets and control icons');
