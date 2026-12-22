// The cross-language smoke's verdict, kept apart from the socket so the
// orderings that once fooled it stay regression tests (#149).
//
// A `quiescent` frame says the daemon went idle after SOME work, not after
// OUR turn: attaching an interface injects a registration event, and that
// wake can settle (and broadcast quiescent) before the text we sent in
// response to `attached` is processed. So the verdict is tied to the
// submitted input itself: find our input among the live events, follow the
// causes chain to the turn_completed it led to, and only then read the
// reply. Idle notices before that are not evidence either way; the caller's
// deadline bounds the wait. An input that lands while another turn is still
// open is answered by a re-ask that does not descend from it; that is
// reported as a timeout, never as success. One input per run on an idle
// stream, as the smoke does, avoids it. This does not verify real provider
// behavior.
import { decode } from '../src/protocol.js';

const INPUT = 'core.input.user_message';
const REPLY = 'core.output.reply';
const TURN_COMPLETED = 'core.control.turn_completed';
const MAX_EVENTS = 1000;

export class XlangTurn {
  /// `sendAfterIdle` withholds the input until the first quiescent after
  /// attaching, which forces the registration-settles-first ordering that
  /// the race produces only sometimes.
  constructor(stream, text, { sendAfterIdle = false } = {}) {
    this.stream = stream;
    this.text = text;
    this.sendAfterIdle = sendAfterIdle;
    this.attached = false;
    this.sent = false;
    this.events = new Map();
    this.input = null;
    this.completed = null;
  }

  descends(event, ancestor) {
    const pending = [...event.causes];
    const visited = new Set();
    while (pending.length) {
      const id = pending.pop();
      if (id === ancestor) return true;
      if (visited.has(id)) continue;
      visited.add(id);
      pending.push(...(this.events.get(id)?.causes ?? []));
    }
    return false;
  }

  /// Where the wait stands, for a timeout message.
  progress() {
    if (!this.attached) return 'never attached';
    if (!this.sent) return 'attached, input not sent yet (no idle notice arrived)';
    if (!this.input) return 'input sent but never recorded';
    if (!this.completed) return 'input recorded, its turn never completed';
    return 'turn completed, no quiescent after it';
  }

  /// One server message in; null to keep waiting, { send } to submit the
  /// input, { result } once our own turn has settled. Throws on anything
  /// that cannot become a successful turn.
  accept(message) {
    const { tag, body } = decode(message);
    if (tag === 'error' && (body?.stream == null || body.stream === this.stream)) {
      throw new Error(`daemon error: ${body?.message}`);
    }
    if (body?.stream !== this.stream) return null;
    if (tag === 'attached') {
      if (this.attached) throw new Error('duplicate attachment');
      this.attached = true;
      if (this.sendAfterIdle) return null;
      this.sent = true;
      return { send: this.text };
    }
    if (!this.attached) return null;
    if (tag === 'appended') {
      this.record(body.event);
      return null;
    }
    if (tag !== 'quiescent') return null;
    if (!this.sent) {
      this.sent = true;
      return { send: this.text };
    }
    // Registration (or anything else) settling is not our turn ending. Keep
    // waiting until the turn our input started has completed.
    if (!this.completed) return null;
    return { result: this.verdict() };
  }

  record(e) {
    if (!e || e.stream !== this.stream || typeof e.id !== 'string' || !e.id ||
        !Array.isArray(e.causes) || !e.causes.every(id => typeof id === 'string') ||
        this.events.has(e.id)) {
      throw new Error('malformed, foreign or repeated live event');
    }
    if (this.events.size >= MAX_EVENTS) throw new Error('unbounded live event sequence');
    this.events.set(e.id, e);
    if (e.type === INPUT && e.causes.length === 0 && e.payload?.text === this.text) {
      if (!this.sent) throw new Error('our input was recorded before we sent it');
      if (this.input) throw new Error('our input was recorded twice');
      this.input = e;
    }
    if (e.type === TURN_COMPLETED && this.input && !this.completed &&
        this.descends(e, this.input.id)) {
      this.completed = e;
    }
  }

  verdict() {
    // The reply and turn_completed are siblings: both caused by the event
    // that closed the turn (a finished model call, or the fault ending it).
    const replies = [...this.events.values()].filter(e => e.type === REPLY &&
      e.causes.some(id => this.completed.causes.includes(id)));
    if (replies.length !== 1) {
      throw new Error(replies.length ? 'our turn produced more than one reply'
        : 'our turn finished with no agent reply');
    }
    const p = replies[0].payload ?? {};
    if (p.cancelled === true) throw new Error('our turn was interrupted');
    if (p.error != null) throw new Error(`our turn failed: ${p.error.message ?? JSON.stringify(p.error)}`);
    if (typeof p.text !== 'string' || !p.text) throw new Error('our turn finished with no agent reply');
    return { input: this.input.id, turn: this.completed.id, reply: p.text };
  }
}
