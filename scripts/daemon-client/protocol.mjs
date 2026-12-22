// The part of the daemon protocol these checks speak. The whole protocol is
// described in docs/contracts/07-daemon-protocol.zh-CN.md, with one sample of
// every message in tests/fixtures/daemon-wire.jsonl.

/// A message is an object with exactly one key, its kind.
export function decode(message) {
  const tag = Object.keys(message)[0];
  return { tag, body: message[tag] };
}

export const encode = {
  attach: (stream, { capabilities } = {}) => ({
    attach: {
      stream,
      template: null,
      derive_from: null,
      ...(capabilities?.length ? { capabilities } : {}),
    },
  }),
  sendText: (stream, text) => ({ send_text: { stream, text } }),
};
