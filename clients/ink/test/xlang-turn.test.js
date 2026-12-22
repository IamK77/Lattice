import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { XlangTurn } from '../scripts/xlang-turn.js';

const stream = 'main';
const text = 'hi from node';
const attached = { attached: { stream, replay: [] } };
const quiet = { quiescent: { stream } };
let seq = 0;
const event = (id, type, causes, payload = {}) => ({ appended: {
  stream, event: { id, seq: ++seq, stream, type, causes, payload },
} });
// What attaching an interface records (shape taken from a scripted daemon).
const registration = () => [
  event('open', 'core.input.external', [], { channel: 'interface.permission', action: 'open' }),
  event('opened', 'interface.permission.state', ['open'], { accepted: true }),
];
// One scripted turn, as the real daemon records it.
const ownTurn = (reply = { text: 'scripted reply 1', error: null, cancelled: false }) => [
  event('input', 'core.input.user_message', [], { text }),
  event('expanded', 'core.input.user_message', ['input'], { text }),
  event('request', 'core.model.call_started', ['expanded']),
  event('completed', 'core.model.call_completed', ['request'], { status: 'ok' }),
  event('reply', 'core.output.reply', ['completed'], reply),
  event('turn', 'core.control.turn_completed', ['completed']),
];

function run(messages, options) {
  const turn = new XlangTurn(stream, text, options);
  const actions = messages.map(m => turn.accept(m));
  return { turn, actions, result: actions.find(a => a?.result)?.result };
}

test('xlang turn: ordinary one-turn success, registration and input under one quiescent', () => {
  // Do not assume an early idle notice always exists to be skipped
  const { actions, result } = run([attached, ...registration(), ...ownTurn(), quiet]);
  assert.deepEqual(actions[0], { send: text });
  assert.deepEqual(result, { input: 'input', turn: 'turn', reply: 'scripted reply 1' });
});

test('xlang turn (#149): an idle notice before our input is processed does not end the wait', () => {
  const { actions, result } = run([attached, ...registration(), quiet, ...ownTurn(), quiet]);
  assert.equal(actions[3], null, 'registration quiescent must not decide the smoke');
  assert.equal(result.reply, 'scripted reply 1');
});

test('xlang turn (#149): idle notices mid-turn keep waiting until our turn completes', () => {
  const t = ownTurn();
  const { actions, result } = run([attached, t[0], quiet, ...t.slice(1, 4), quiet, ...t.slice(4), quiet]);
  assert.equal(actions[2], null);
  assert.equal(actions[6], null);
  assert.equal(result.turn, 'turn');
});

test('xlang turn: send-after-idle withholds input until registration has settled', () => {
  const turn = new XlangTurn(stream, text, { sendAfterIdle: true });
  assert.equal(turn.accept(attached), null);
  for (const m of registration()) assert.equal(turn.accept(m), null);
  assert.deepEqual(turn.accept(quiet), { send: text });
  let action = null;
  for (const m of [...ownTurn(), quiet]) action = turn.accept(m);
  assert.equal(action.result.reply, 'scripted reply 1');
});

test('xlang turn: no completion is never success, only a bounded wait', () => {
  const t = ownTurn();
  const { turn, result } = run([attached, ...registration(), quiet, ...t.slice(0, 4), quiet, quiet]);
  assert.equal(result, undefined);
  assert.match(turn.progress(), /never completed/);
  assert.match(new XlangTurn(stream, text).progress(), /never attached/);
});

test('xlang turn: no reply, interruption and failure end our turn as failures', () => {
  for (const [reply, message] of [
    [{ text: null, error: null, cancelled: true }, /interrupted/],
    [{ text: null, error: { message: 'boom' }, cancelled: false }, /failed: boom/],
    [{ text: '', error: null, cancelled: false }, /no agent reply/],
  ]) {
    assert.throws(() => run([attached, ...ownTurn(reply), quiet]), message);
  }
  const noReply = ownTurn().filter(m => m.appended.event.id !== 'reply');
  assert.throws(() => run([attached, ...noReply, quiet]), /no agent reply/);
});

test('xlang turn: a reply or completion from an unrelated turn is not ours', () => {
  const other = [
    event('other', 'core.input.user_message', [], { text: 'someone else' }),
    event('other-call', 'core.model.call_completed', ['other'], { status: 'ok' }),
    event('other-reply', 'core.output.reply', ['other-call'], { text: 'not for us' }),
    event('other-turn', 'core.control.turn_completed', ['other-call']),
  ];
  const { result } = run([attached, ...other, quiet]);
  assert.equal(result, undefined);
  // Our own turn still completes on its own evidence afterwards
  const later = run([attached, ...other, quiet, ...ownTurn(), quiet]);
  assert.equal(later.result.reply, 'scripted reply 1');
});

test('xlang turn: malformed, foreign, duplicated or unexpected outcomes fail', () => {
  assert.throws(() => run([attached, attached]), /duplicate attachment/);
  assert.throws(() => run([attached, { error: { stream: null, message: 'broken' } }]), /daemon error: broken/);
  assert.throws(() => run([attached, { error: { stream, message: 'refused' } }]), /refused/);
  const foreign = ownTurn()[0];
  foreign.appended.event.stream = 'elsewhere';
  assert.throws(() => run([attached, foreign]), /foreign/);
  const t = ownTurn();
  assert.throws(() => run([attached, t[0], t[0]]), /repeated/);
  const twice = event('again', 'core.input.user_message', [], { text });
  assert.throws(() => run([attached, ...ownTurn(), twice]), /recorded twice/);
  const early = new XlangTurn(stream, text, { sendAfterIdle: true });
  early.accept(attached);
  assert.throws(() => early.accept(ownTurn()[0]), /before we sent it/);
  const extra = event('reply-2', 'core.output.reply', ['completed'], { text: 'again' });
  assert.throws(() => run([attached, ...ownTurn(), extra, quiet]), /more than one reply/);
  // Other streams are ignored, not mistaken for ours
  assert.equal(new XlangTurn(stream, text).accept({ quiescent: { stream: 'other' } }), null);
});

// The whole script against a socket that plays the #149 interleaving: the
// registration's idle notice is written in the same chunk as `attached`, so
// it always reaches the client before the input could have been processed.
// XLANG_SMOKE_SCRIPT points this at another copy (e.g. the pre-fix script)
// to show the old behaviour fails here.
const script = process.env.XLANG_SMOKE_SCRIPT ??
  fileURLToPath(new URL('../scripts/xlang-smoke.js', import.meta.url));

async function smokeAgainst(onSendText, { args = [] } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'lx-'));
  const socketPath = path.join(dir, 's.sock');
  const server = net.createServer((socket) => {
    socket.setEncoding('utf8');
    const send = (...ms) => socket.write(ms.map(m => JSON.stringify(m) + '\n').join(''));
    let buffer = '';
    socket.on('data', (chunk) => {
      buffer += chunk;
      let i;
      while ((i = buffer.indexOf('\n')) >= 0) {
        const msg = JSON.parse(buffer.slice(0, i));
        buffer = buffer.slice(i + 1);
        if (msg.attach) send(attached, ...registration(), quiet);
        if (msg.send_text) onSendText(send, msg.send_text.text);
      }
    });
  });
  await new Promise(resolve => server.listen(socketPath, resolve));
  try {
    const child = spawn(process.execPath, [script, ...args, socketPath], { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', d => { out += d; });
    child.stderr.on('data', d => { out += d; });
    const code = await new Promise(resolve => child.on('close', resolve));
    return { code, out };
  } finally {
    server.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const replyTo = (send, sent) => {
  const t = ownTurn();
  t[0].appended.event.payload.text = sent;
  t[1].appended.event.payload.text = sent;
  send(...t, quiet);
};

test('xlang smoke script (#149): attached, early quiescent, reply, quiescent succeeds', async () => {
  const { code, out } = await smokeAgainst(replyTo);
  assert.equal(code, 0, out);
  assert.match(out, /SMOKE OK: the Rust daemon replied "scripted reply 1"/);
});

test('xlang smoke script: --send-after-idle sends only after the first idle notice', async () => {
  let sent = null;
  const { code, out } = await smokeAgainst((send, text) => {
    sent = text;
    replyTo(send, text);
  }, { args: ['--send-after-idle'] });
  assert.equal(code, 0, out);
  assert.equal(sent, 'hi from node after idle');
  assert.match(out, /SMOKE OK/);
});

test('xlang smoke script: a turn that ends without a reply fails', async () => {
  const { code, out } = await smokeAgainst((send, sent) => {
    const t = ownTurn({ text: null, error: null, cancelled: true });
    t[0].appended.event.payload.text = sent;
    send(...t, quiet);
  });
  assert.equal(code, 1, out);
  assert.match(out, /SMOKE: our turn was interrupted/);
});

test('xlang smoke script: a refused connection fails', async () => {
  const child = spawn(process.execPath, [script, path.join(os.tmpdir(), 'lx-missing.sock')], { stdio: 'pipe' });
  let out = '';
  child.stderr.on('data', d => { out += d; });
  const code = await new Promise(resolve => child.on('close', resolve));
  assert.equal(code, 1);
  assert.match(out, /SMOKE: connection error/);
});
