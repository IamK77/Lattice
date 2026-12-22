// A thin Unix-socket connection to the Lattice daemon, one JSON object per
// line. Emits 'connect', 'message' (a parsed object), 'error' and 'close'.
// setEncoding('utf8') reassembles a character split across chunks, so
// splitting the text into lines is safe.

import net from 'node:net';
import { EventEmitter } from 'node:events';
import { encode } from './protocol.mjs';

export class Connection extends EventEmitter {
  constructor(socketPath) {
    super();
    this.buffer = '';
    this.socket = net.createConnection(socketPath);
    this.socket.setEncoding('utf8');
    for (const event of ['connect', 'error', 'close']) {
      this.socket.on(event, (...args) => this.emit(event, ...args));
    }
    this.socket.on('data', (chunk) => this.receive(chunk));
  }

  receive(chunk) {
    this.buffer += chunk;
    let newline;
    while ((newline = this.buffer.indexOf('\n')) >= 0) {
      const line = this.buffer.slice(0, newline).trim();
      this.buffer = this.buffer.slice(newline + 1);
      if (!line) continue;
      let message;
      try {
        message = JSON.parse(line);
      } catch {
        // A check must not pass over output it could not read.
        this.emit('error', new Error('the daemon sent a line that is not JSON'));
        return;
      }
      this.emit('message', message);
    }
  }

  send(message) {
    this.socket.write(JSON.stringify(message) + '\n');
  }

  attach(stream, options) {
    this.send(encode.attach(stream, options));
  }

  sendText(stream, text) {
    this.send(encode.sendText(stream, text));
  }
}
