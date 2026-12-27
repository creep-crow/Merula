// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {readFileSync, readdirSync} from 'node:fs';
import {request as httpRequest} from 'node:http';
import {createServer} from 'node:net';
import {fileURLToPath} from 'node:url';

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

const noticeFiles = [
  'COPYING',
  'LICENSE',
  'NOTICE',
  'LICENSING.md',
  'THIRD_PARTY_NOTICES.md',
  'MODIFICATIONS.md',
];
assert.doesNotMatch(licenses, /<title>[^<]*\/[^<]*<\/title>/, 'licenses.html title is locale-specific');
assert.match(licenses, /data-lang="en"/, 'licenses.html marks English copy');
assert.match(licenses, /data-lang="zh"/, 'licenses.html marks Chinese copy');
for (const name of noticeFiles) {
  assert.ok(
    licenses.includes(`href="/notices/${name}"`),
    'licenses.html must link to /notices/' + name,
  );
}

async function freePort() {
  return await new Promise((resolve, reject) => {
    const srv = createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const {port} = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

const python = process.env.PYTHON || (process.platform === 'win32' ? 'python' : 'python3');
const port = await freePort();
const serverProc = spawn(python, [fileURLToPath(at('serve.py')), '--port', String(port)], {
  stdio: ['ignore', 'pipe', 'pipe'],
});
try {
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('serve.py did not start in time')), 5000);
    serverProc.stdout.on('data', chunk => {
      if (String(chunk).includes(`http://127.0.0.1:${port}/`)) {
        clearTimeout(timer);
        resolve();
      }
    });
    serverProc.on('exit', code => {
      clearTimeout(timer);
      reject(new Error(`serve.py exited early with code ${code}`));
    });
  });
  const rawRequest = (method, path) => new Promise((resolve, reject) => {
    const req = httpRequest({host: '127.0.0.1', port, method, path}, res => {
      const chunks = [];
      res.on('data', chunk => chunks.push(chunk));
      res.on('end', () => resolve({
        status: res.statusCode,
        headers: res.headers,
        body: Buffer.concat(chunks),
      }));
    });
    req.on('error', reject);
    req.end();
  });
  for (const name of noticeFiles) {
    const expected = readFileSync(at('../../' + name));
    for (const method of ['HEAD', 'GET']) {
      const res = await rawRequest(method, `/notices/${name}`);
      assert.equal(res.status, 200, `${method} /notices/${name}`);
      assert.equal(res.headers['content-type'], 'text/plain; charset=utf-8', name);
      if (method === 'GET') {
        assert.deepEqual(res.body, expected, name);
      }
    }
  }
  for (const bad of [
    '/notices/README.md',
    '/notices/PATENTS',
    '/notices/../README.md',
    '/notices/%2e%2e/README.md',
    '/notices/sub/LICENSE',
  ]) {
    const res = await rawRequest('GET', bad);
    assert.equal(res.status, 404, `Expected 404 for ${bad}`);
  }
} finally {
  serverProc.kill();
}
console.log('PASS offline typefaces, WOFF2 headers, license links, notice allowlist, page assets and control icons');
