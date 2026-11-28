// Coordinates the game tabs of one browser. All tabs share one login cookie,
// but the server lets only one connection play a character, so a second tab
// must not silently fight the first one for it.
const CHANNEL = 'bb-session';
const ANSWER_MS = 300;

export class TabSessions {
  constructor(client) {
    this.client = client;
    this.id = globalThis.crypto?.randomUUID?.() ?? String(Math.random());
    this.waiting = null;
    try { this.channel = new BroadcastChannel(CHANNEL); } catch { this.channel = null; }
    if (this.channel) this.channel.onmessage = event => this.receive(event.data);
  }

  post(type, values = {}) { this.channel?.postMessage({type, from: this.id, ...values}); }

  receive(message) {
    if (!message || message.from === this.id) return;
    const client = this.client;
    if (message.type === 'ask' && client.playingAs()) this.post('playing', {to: message.from, username: client.playingAs()});
    if (message.type === 'playing' && message.to === this.id) this.waiting?.(message.username);
    if (message.type === 'takeover') client.handOver(message.username);
    if (message.type === 'logout') client.signedOutElsewhere();
    if (message.type === 'login') client.signedInElsewhere(message.username);
  }

  /** The username another tab plays, or null when no tab answers. */
  playingElsewhere() {
    if (!this.channel) return Promise.resolve(null);
    return new Promise(resolve => {
      const timer = setTimeout(() => { this.waiting = null; resolve(null); }, ANSWER_MS);
      this.waiting = username => { clearTimeout(timer); this.waiting = null; resolve(username); };
      this.post('ask');
    });
  }
}
