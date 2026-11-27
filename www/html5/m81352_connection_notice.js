import {setText} from './m8_ui_helpers.js';

// Most server round trips finish in a few milliseconds. A banner that appears
// at once for each of them blinks on every click and every automatic refresh,
// so waits show only when the player would otherwise wait without feedback.
export const SLOW_NOTICE_DELAY_MS = 600;
export const RECONNECTED_NOTICE_MS = 2500;

const connectingPhases = new Set(['web', 'auth', 'gate', 'sync']);

/** The banner for one snapshot, or null. `recovering` is true after a lost connection. */
export function connectionNotice(state, recovering) {
  if (state.phase === 'reconnecting' || (recovering && connectingPhases.has(state.phase)))
    return {kind: 'warning', text: state.message || 'Mất kết nối. Đang kết nối lại…'};
  if (state.phase === 'error' || state.phase === 'disconnected') return {kind: 'error', text: state.message};
  if (connectingPhases.has(state.phase)) return {kind: 'loading', text: state.message, delayed: true};
  if (state.phase === 'ready' && state.play?.busy) return {kind: 'loading', text: 'Đang chờ server…', delayed: true};
  return null;
}

/** Owns the status banner of the outside UI. */
export class ConnectionNotice {
  constructor(node) {
    this.node = node;
    this.recovering = false;
    this.delayed = null;
    this.delayTimer = null;
    this.expireTimer = null;
    this.hide();
  }

  update(state) {
    const next = connectionNotice(state, this.recovering);
    if (next?.kind === 'warning') this.recovering = true;
    else if (state.phase !== 'ready' && !connectingPhases.has(state.phase)) this.recovering = false;
    if (state.phase === 'ready' && this.recovering) {
      this.recovering = false;
      this.show({kind: 'success', text: 'Đã kết nối lại với server.'});
      // The lobby refresh right after a reconnect must not cut this banner short.
      this.expireTimer = setTimeout(() => {
        this.expireTimer = null;
        if (this.current?.kind === 'success') { this.current = null; this.node.hidden = true; }
      }, RECONNECTED_NOTICE_MS);
      return;
    }
    if (!next) {
      this.cancelDelayed();
      // Let the "connected again" banner expire on its own.
      if (!this.expireTimer) this.hide();
      return;
    }
    if (!next.delayed) { this.show(next); return; }
    // A wait that is already visible only updates its text.
    if (this.current?.delayed) { this.show(next); return; }
    this.delayed = next;
    this.delayTimer ??= setTimeout(() => { this.delayTimer = null; if (this.delayed) this.show(this.delayed); }, SLOW_NOTICE_DELAY_MS);
  }

  show(notice) {
    this.clearTimers();
    this.current = notice;
    setText(this.node, notice.text || '');
    this.node.dataset.kind = notice.kind;
    this.node.setAttribute('role', notice.kind === 'error' ? 'alert' : 'status');
    this.node.hidden = !this.node.textContent;
  }

  hide() {
    this.clearTimers();
    if (this.node.hidden && !this.current) return;
    this.current = null;
    this.node.hidden = true;
    delete this.node.dataset.kind;
  }

  cancelDelayed() { clearTimeout(this.delayTimer); this.delayTimer = null; this.delayed = null; }

  clearTimers() { this.cancelDelayed(); clearTimeout(this.expireTimer); this.expireTimer = null; }
}
