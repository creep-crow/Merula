import fs from 'node:fs';
import path from 'node:path';

const TRANSIENT_CODES = new Set(['EPERM', 'EACCES', 'EBUSY']);
const inflightByFile = new Map();

// A transient Windows sharing violation must not kill the metadata bridge.
// Keep the previous complete file; its validation timestamp still expires.
export function atomic(file, data, io = fs) {
  const temporary = file + '.tmp-' + process.pid;
  try {
    io.writeFileSync(temporary, data);
    io.renameSync(temporary, file);
    return true;
  } catch (error) {
    try { io.unlinkSync(temporary); } catch {}
    if (TRANSIENT_CODES.has(error?.code)) return false;
    throw error;
  }
}

async function writeOnceAsync(file, data, io) {
  const temporary = file + '.tmp-' + process.pid;
  try {
    await io.writeFile(temporary, data);
    await io.rename(temporary, file);
    return true;
  } catch (error) {
    try { await io.unlink(temporary); } catch {}
    if (TRANSIENT_CODES.has(error?.code)) return false;
    throw error;
  }
}

// Per-file single-flight latest-wins async atomic write so concurrent callers
// cannot race on temporary files or reorder publications.
export function atomicAsync(file, data, io = fs.promises) {
  const key = path.resolve(file);
  let state = inflightByFile.get(key);
  if (!state) {
    state = { pending: null, done: null };
    inflightByFile.set(key, state);
    const firstPromise = new Promise((resolve, reject) => {
      state.pending = { file, data, io, waiters: [{ resolve, reject }] };
    });
    state.done = (async () => {
      try {
        while (state.pending) {
          const job = state.pending;
          state.pending = null;
          try {
            const result = await writeOnceAsync(job.file, job.data, job.io);
            for (const waiter of job.waiters) waiter.resolve(result);
          } catch (error) {
            for (const waiter of job.waiters) waiter.reject(error);
          }
        }
      } finally {
        if (inflightByFile.get(key) === state) inflightByFile.delete(key);
      }
    })();
    return firstPromise;
  }
  return new Promise((resolve, reject) => {
    if (state.pending) {
      state.pending.file = file;
      state.pending.data = data;
      state.pending.io = io;
      state.pending.waiters.push({ resolve, reject });
    } else {
      state.pending = { file, data, io, waiters: [{ resolve, reject }] };
    }
  });
}

export async function flushAtomicWrites(file) {
  if (file !== undefined) {
    const state = inflightByFile.get(path.resolve(file));
    if (state) await state.done;
    return;
  }
  while (inflightByFile.size > 0) {
    const active = [...inflightByFile.values()].map(s => s.done);
    await Promise.allSettled(active);
  }
}
