/* An optional readout of battle performance, for players to report what
 * their machine does. A browser preference; F3 or Cài đặt → Đồ họa turns it on.
 * It only reads numbers the battle view already keeps.
 */
import {frameLimitPreference} from './m81350_frame_limit.js';

const STORAGE_KEY = 'bb-perf-overlay';
const REFRESH_MS = 500, LONG_TASK_WINDOW_MS = 10000, RECENT_FRAMES = 120;
let remembered;

export function perfOverlayPreference(storage) {
  if (storage == null && remembered !== undefined) return remembered;
  let enabled = false;
  try { enabled = (storage ?? globalThis.localStorage)?.getItem(STORAGE_KEY) === '1'; } catch { /* Off is the default. */ }
  if (storage == null) remembered = enabled;
  return enabled;
}

export function savePerfOverlayPreference(enabled, storage) {
  enabled = Boolean(enabled);
  try { (storage ?? globalThis.localStorage)?.setItem(STORAGE_KEY, enabled ? '1' : '0'); }
  catch { throw new Error('Trình duyệt chưa cho lưu lựa chọn hiển thị thông số.'); }
  if (storage == null) remembered = enabled;
}

const megabytes = bytes => Math.round((bytes || 0) / 1e6);
function recent(values) {
  const sorted = values.slice(-RECENT_FRAMES).sort((a, b) => a - b);
  const at = share => sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * share))] : 0;
  return {median: at(0.5), p95: at(0.95), max: at(1)};
}

export class PerfOverlay {
  constructor(view, host) {
    this.view = view; this.drawn = 0; this.since = null; this.longTasks = [];
    this.node = document.createElement('pre');
    this.node.id = 'battle-perf'; this.node.hidden = true; this.node.setAttribute('aria-hidden', 'true');
    // To the right of the team portraits and below the score bar.
    Object.assign(this.node.style, {position: 'absolute', left: '112px', top: '40px', zIndex: '40', margin: '0',
      padding: '6px 8px', font: '11px/1.45 ui-monospace, Consolas, monospace', color: '#b7ffb0',
      background: 'rgba(4, 10, 14, .72)', borderRadius: '4px', pointerEvents: 'none', whiteSpace: 'pre'});
    host.append(this.node);
    window.addEventListener('keydown', event => {
      if (event.code !== 'F3' || event.repeat) return;
      event.preventDefault(); // F3 is "find next" in the browser.
      try { savePerfOverlayPreference(!perfOverlayPreference()); } catch { /* The readout stays as it is. */ }
      if (!perfOverlayPreference()) this.hide();
    });
  }

  hide() {
    this.node.hidden = true; this.since = null;
    this.observer?.disconnect(); this.observer = null; this.longTasks.length = 0;
  }

  watchLongTasks() {
    if (this.observer || !globalThis.PerformanceObserver) return;
    try {
      this.observer = new PerformanceObserver(list => {
        for (const entry of list.getEntries()) this.longTasks.push({at: entry.startTime, ms: entry.duration});
      });
      this.observer.observe({type: 'longtask'});
    } catch { this.observer = null; /* Firefox and Safari do not report long tasks. */ }
  }

  /** Call after each drawn battle frame. */
  frame(now) {
    if (!perfOverlayPreference()) { if (!this.node.hidden) this.hide(); return; }
    this.watchLongTasks();
    this.drawn += 1;
    if (this.since == null) { this.since = now; this.drawn = 0; return; }
    if (now - this.since < REFRESH_MS) return;
    const fps = this.drawn * 1000 / (now - this.since);
    this.since = now; this.drawn = 0;
    const view = this.view, surface = view.surface, limit = frameLimitPreference();
    const gaps = recent(view.frameTimes), draw = recent(view.drawTimes);
    this.longTasks = this.longTasks.filter(task => now - task.at < LONG_TASK_WINDOW_MS);
    const stalled = this.longTasks.reduce((total, task) => total + task.ms, 0);
    const heap = globalThis.performance?.memory?.usedJSHeapSize;
    const ping = view.client.state?.latencyMs;
    const driver = surface.driver || {};
    this.node.textContent = [
      `FPS ${fps.toFixed(0)} · giới hạn ${limit || 'tự do'} · khung ${gaps.median.toFixed(1)} / 95%: ${gaps.p95.toFixed(1)} / max ${gaps.max.toFixed(0)} ms`,
      `Vẽ ${draw.median.toFixed(1)} / 95%: ${draw.p95.toFixed(1)} ms · ${surface.drawCalls} lệnh vẽ`,
      `Khựng >50 ms trong 10 s: ${this.observer ? `${this.longTasks.length} lần, ${stalled.toFixed(0)} ms` : 'trình duyệt không báo'}`,
      `${surface.backend} · ${driver.acceleration === 'software-reported' ? 'PHẦN MỀM (không có GPU)' : driver.acceleration || '—'}`,
      String(driver.renderer || '').slice(0, 64),
      `Texture ${megabytes(surface.textureBytes)} MB · ảnh ${megabytes(view.store.decodedBytes - (view.store.releasedBytes || 0))} MB${heap ? ` · JS ${megabytes(heap)} MB` : ''}`,
      `Tải texture: ${surface.uploadStats.count} lần · lâu nhất ${surface.uploadStats.maxMs.toFixed(0)} ms`,
      `Ping ${ping == null ? '—' : `${ping} ms`}`,
    ].filter(Boolean).join('\n');
    this.node.hidden = false;
  }
}
