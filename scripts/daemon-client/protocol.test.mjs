// These checks against the messages pinned by tests/wire_contract.rs, and the
// framing that the daemon's own suite cannot see.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { Connection } from './connection.mjs';
import { decode, encode } from './protocol.mjs';

const golden = Object.fromEntries(
  fs
    .readFileSync(new URL('../../tests/fixtures/daemon-wire.jsonl', import.meta.url), 'utf8')
    .split('\n')
    .filter((line) => line.trim())
    .map((line) => {
      const { label, message } = JSON.parse(line);
      return [label, message];
    }),
);

test('what this client sends matches the pinned messages', () => {
  assert.deepEqual(encode.attach('main'), golden['attach-basic']);
  assert.deepEqual(
    encode.attach('main', { capabilities: ['authorize'] }),
    golden['attach-with-capabilities'],
  );
  assert.deepEqual(encode.sendText('main', 'add 4 and 7'), golden['send-text']);
});

test('the pinned daemon messages this client waits for decode to their kind', () => {
  for (const [label, tag] of Object.entries({
    'attached-paged': 'attached',
    'attached-with-replay': 'attached',
    appended: 'appended',
    quiescent: 'quiescent',
    'error-with-stream': 'error',
    'error-connection-level': 'error',
  })) {
    const { tag: got, body } = decode(golden[label]);
    assert.equal(got, tag, label);
    assert.ok(body && typeof body === 'object', label);
  }
  // An error is routed by its stream; null means the whole connection.
  assert.equal(decode(golden['error-with-stream']).body.stream, 'main');
  assert.equal(decode(golden['error-connection-level']).body.stream, null);
});

/// Send `chunks` as separate reads: the next one leaves only after the client
/// has received the one before. The daemon side then closes, so a client that
/// misses something fails instead of waiting.
async function receive(chunks, done) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'lx-'));
  const socketPath = path.join(dir, 's.sock');
  let peer;
  const server = net.createServer((socket) => {
    peer = socket;
    peer.on('error', () => {});
    peer.write(chunks[0]);
  });
  await new Promise((resolve) => server.listen(socketPath, resolve));
  const connection = new Connection(socketPath);
  let sent = 1;
  connection.socket.on('data', () => {
    if (sent < chunks.length) peer.write(chunks[sent++]);
    else peer.end();
  });
  try {
    return await new Promise((resolve, reject) => {
      connection.on('close', () => reject(new Error('closed before the expected output')));
      done(connection, resolve);
    });
  } finally {
    connection.socket.destroy();
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

test('messages survive being split inside a character and joined in one read', async () => {
  const first = { notice: { stream: 'main', source: 'model', payload: { chunk: '先记录，再投递' } } };
  const second = { quiescent: { stream: 'main' } };
  const bytes = Buffer.from(`${JSON.stringify(first)}\n\n${JSON.stringify(second)}\n`);
  const middle = bytes.indexOf(Buffer.from('录')) + 1;
  const seen = [];
  const messages = await receive([bytes.subarray(0, middle), bytes.subarray(middle)], (connection, resolve) => {
    connection.on('message', (message) => {
      seen.push(message);
      if (seen.length === 2) resolve(seen);
    });
  });
  assert.deepEqual(messages, [first, second]);
});

test('a line that is not JSON is an error, not silence', async () => {
  const error = await receive(['{"quiescent":\n'], (connection, resolve) => {
    connection.on('error', resolve);
  });
  assert.match(error.message, /not JSON/);
});
