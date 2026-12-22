// Cross-language smoke: this Node client connects to a REAL Rust daemon over
// the Unix socket and drives one full turn. It needs a running daemon, so CI
// runs it with a socket path, apart from the tests beside it.
//
//   node scripts/daemon-client/smoke.mjs [--send-after-idle] /path/to/daemon.sock
//
// It succeeds only on the turn its own input started (see turn.mjs).
// --send-after-idle holds the input back until the daemon has gone idle once
// after attaching, so the registration-settles-first ordering is exercised on
// every run instead of only when the race happens to go that way.

import { Connection } from './connection.mjs';
import { XlangTurn } from './turn.mjs';

const args = process.argv.slice(2);
const sendAfterIdle = args[0] === '--send-after-idle';
if (sendAfterIdle) args.shift();
if (args.length !== 1 || !args[0] || args[0].startsWith('-')) {
  console.error('usage: node smoke.mjs [--send-after-idle] <socket>');
  process.exit(2);
}
const [socketPath] = args;
const stream = 'main';
const turn = new XlangTurn(stream, sendAfterIdle ? 'hi from node after idle' : 'hi from node', {
  sendAfterIdle,
});
const conn = new Connection(socketPath);
let settled = false;
const timeout = setTimeout(() => fail(`timed out waiting for the daemon (${turn.progress()})`), 8000);

function finish(code) {
  settled = true;
  clearTimeout(timeout);
  process.exitCode = code;
  conn.socket.destroy();
}
function fail(message) {
  if (settled) return;
  console.error(`SMOKE: ${message}`);
  finish(1);
}

conn.on('error', (err) => fail(`connection error ${err.code || err.message}`));
conn.on('close', () => fail(`connection closed (${turn.progress()})`));
// Replayed history is never evidence here; paging it lets repeated runs
// against one daemon attach after the stream outgrows a single page.
conn.on('connect', () => conn.attach(stream, { capabilities: ['history-pages'] }));
conn.on('message', (raw) => {
  if (settled) return;
  try {
    const action = turn.accept(raw);
    if (action?.send) conn.sendText(stream, action.send);
    if (action?.result) {
      console.log(`SMOKE OK: the Rust daemon replied "${action.result.reply}"`);
      finish(0);
    }
  } catch (err) {
    fail(err.message);
  }
});
