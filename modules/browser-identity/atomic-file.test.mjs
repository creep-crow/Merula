import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {atomic, atomicAsync, flushAtomicWrites} from './atomic-file.mjs';

test('sharing violation preserves the complete old lease and next publication recovers', () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'nsp-identity-'));
  const file = path.join(directory, 'identities.bin');
  try {
    assert.equal(atomic(file, Buffer.from('old-complete-record')), true);
    const locked = {...fs, renameSync() {throw Object.assign(new Error('sharing violation'), {code:'EPERM'});}};
    assert.equal(atomic(file, Buffer.from('new-record'), locked), false);
    assert.equal(fs.readFileSync(file, 'utf8'), 'old-complete-record');
    assert.equal(fs.existsSync(file + '.tmp-' + process.pid), false);
    assert.equal(atomic(file, Buffer.from('fresh-complete-record')), true);
    assert.equal(fs.readFileSync(file, 'utf8'), 'fresh-complete-record');
    const fatal = {...fs, renameSync() {throw Object.assign(new Error('disk failure'), {code:'EIO'});}};
    assert.throws(() => atomic(file, Buffer.from('bad'), fatal), {code:'EIO'});
  } finally {fs.rmSync(directory, {recursive:true, force:true});}
});

test('async sharing violations (EPERM, EACCES, EBUSY) preserve old file and EIO propagates', async () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'nsp-identity-async-'));
  const file = path.join(directory, 'identities.bin');
  try {
    assert.equal(await atomicAsync(file, Buffer.from('old-complete-record')), true);
    for (const code of ['EPERM', 'EACCES', 'EBUSY']) {
      const locked = {
        ...fs.promises,
        async rename() { throw Object.assign(new Error('sharing violation ' + code), {code}); },
      };
      assert.equal(await atomicAsync(file, Buffer.from('blocked-' + code), locked), false);
      assert.equal(fs.readFileSync(file, 'utf8'), 'old-complete-record');
      assert.equal(fs.existsSync(file + '.tmp-' + process.pid), false);
    }
    assert.equal(await atomicAsync(file, Buffer.from('recovered-record')), true);
    assert.equal(fs.readFileSync(file, 'utf8'), 'recovered-record');
    const fatal = {
      ...fs.promises,
      async rename() { throw Object.assign(new Error('disk failure'), {code:'EIO'}); },
    };
    await assert.rejects(() => atomicAsync(file, Buffer.from('bad'), fatal), {code:'EIO'});
    assert.equal(fs.readFileSync(file, 'utf8'), 'recovered-record');
    assert.equal(fs.existsSync(file + '.tmp-' + process.pid), false);
  } finally {
    await flushAtomicWrites(file);
    fs.rmSync(directory, {recursive:true, force:true});
  }
});

test('async writes serialize single-flight per file with latest-wins coalescing', async () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'nsp-identity-serial-'));
  const file = path.join(directory, 'identities.bin');
  try {
    let active = 0;
    let maxActive = 0;
    const written = [];
    const slowIo = {
      async writeFile(tmp, data) {
        active++;
        maxActive = Math.max(maxActive, active);
        written.push(data.toString());
        await new Promise(resolve => setTimeout(resolve, 15));
        await fs.promises.writeFile(tmp, data);
      },
      async rename(tmp, target) {
        await fs.promises.rename(tmp, target);
        active--;
      },
      async unlink(tmp) {
        active = Math.max(0, active - 1);
        await fs.promises.unlink(tmp);
      },
    };

    const p1 = atomicAsync(file, Buffer.from('v1'), slowIo);
    const p2 = atomicAsync(file, Buffer.from('v2'), slowIo);
    const p3 = atomicAsync(file, Buffer.from('v3'), slowIo);
    const p4 = atomicAsync(file, Buffer.from('v4'), slowIo);
    const results = await Promise.all([p1, p2, p3, p4]);

    assert.deepEqual(results, [true, true, true, true]);
    assert.equal(maxActive, 1, 'concurrent writes must never overlap for the same file');
    assert.deepEqual(written, ['v1', 'v4'], 'intermediate pending writes must coalesce to latest');
    assert.equal(fs.readFileSync(file, 'utf8'), 'v4');
    assert.equal(fs.existsSync(file + '.tmp-' + process.pid), false);
  } finally {
    await flushAtomicWrites(file);
    fs.rmSync(directory, {recursive:true, force:true});
  }
});
