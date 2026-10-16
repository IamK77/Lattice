import { test } from 'node:test';
import assert from 'node:assert/strict';
import { replyChunk, renderLine } from '../src/protocol.js';

const completion = (payload) => ({ type: 'core.model.call_completed', payload });

test('private phases do not stream or render candidates, but the final reply still renders', () => {
  for (const presentation of ['deferred', 'hidden']) {
    assert.equal(replyChunk({ presentation, chunk: 'private candidate' }), null);
    assert.equal(replyChunk({ presentation, phase: 'reasoning', chunk: 'private thought' }), null);
    assert.equal(renderLine(completion({ presentation, text: 'private candidate' })), null);
    assert.deepEqual(renderLine({ type: 'core.output.reply', payload: { text: 'verified answer' } }), {
      who: 'agent', text: 'verified answer',
    });
  }
  for (const presentation of [undefined, null, 'unknown']) {
    assert.equal(replyChunk({ presentation, chunk: 'ordinary reply' }), 'ordinary reply');
  }
});

test('deferred tool commentary lands once, without hiding tools or authorization', () => {
  const payload = { presentation: 'deferred', text: 'Inspecting the file', toolCalls: [{ id: 'c', tool: 'Read' }] };
  assert.deepEqual(renderLine(completion(payload)), { who: 'agent', text: 'Inspecting the file' });
  assert.equal(renderLine(completion({ ...payload, presentation: 'hidden' })), null);
  assert.equal(renderLine(completion({ ...payload, purpose: null })), null);
  assert.equal(renderLine(completion({ ...payload, toolCalls: [] })), null);
  assert.equal(renderLine({ type: 'core.tool.exec_started', payload: { call: 'c', tool: 'Read', arguments: {} } }).who, 'tool');
  assert.equal(renderLine({ type: 'operation.authorization_requested', payload: { summary: 'run command' } }).who, 'notice');
});
