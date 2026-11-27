/* The battle frame-rate limit. A browser preference, like the renderer choice.
 * The battle draws from requestAnimationFrame, so the monitor refresh rate is
 * always the ceiling. A limit only makes the client skip some of those frames.
 */
export const FRAME_LIMIT_FREE = 0;
export const FRAME_LIMIT_CHOICES = Object.freeze([
  Object.freeze({value: FRAME_LIMIT_FREE, label: 'Không giới hạn · theo màn hình'}),
  Object.freeze({value: 60, label: '60 FPS'}),
  Object.freeze({value: 120, label: '120 FPS'}),
  Object.freeze({value: 144, label: '144 FPS'}),
]);
const STORAGE_KEY = 'bb-frame-limit';
const valid = value => FRAME_LIMIT_CHOICES.some(choice => choice.value === value);
// The battle asks on every frame, so the browser storage is read only once.
let remembered;

export function frameLimitPreference(storage) {
  if (storage == null && remembered !== undefined) return remembered;
  let value = FRAME_LIMIT_FREE;
  try { value = Number((storage ?? globalThis.localStorage)?.getItem(STORAGE_KEY)); } catch { /* Free is the default. */ }
  if (!valid(value)) value = FRAME_LIMIT_FREE;
  if (storage == null) remembered = value;
  return value;
}

export function saveFrameLimitPreference(value, storage) {
  value = Number(value);
  if (!valid(value)) throw new Error('Giới hạn FPS không hợp lệ.');
  try { (storage ?? globalThis.localStorage)?.setItem(STORAGE_KEY, String(value)); }
  catch { throw new Error('Trình duyệt chưa cho lưu giới hạn FPS.'); }
  if (storage == null) remembered = value;
}

// Until the monitor rate is known, a frame may be this early and still count.
const SLACK_MS = 0.5;
const SAMPLE_FRAMES = 31;

/** Chooses which animation frames to draw so that the average rate is the limit. */
export class FrameLimiter {
  constructor() {
    this.nextDue = 0; this.lastSeen = null; this.displayInterval = null;
    this.samples = new Float64Array(SAMPLE_FRAMES); this.sampleCount = 0;
  }

  /** Call once for every animation frame. True means draw this frame. */
  due(now, limit) {
    this.measureDisplay(now);
    if (!(limit > 0)) return true;
    const interval = 1000 / limit;
    // A limit at or above the monitor rate draws every frame. Two almost equal
    // rates on the schedule below would drop one frame every few seconds.
    if (this.displayInterval != null && interval <= this.displayInterval * 1.05) return true;
    // Draw on the monitor frame nearest to the schedule. Frame timestamps can
    // be a few milliseconds off (virtual machines, busy systems); a small fixed
    // slack then skips a frame that was on time and leaves a visible gap.
    const slack = this.displayInterval == null ? SLACK_MS : this.displayInterval * 0.45;
    if (now < this.nextDue - slack) return false;
    // Step the schedule, not the clock, so that 60 on a 144 Hz monitor
    // averages 60 and not 48 (every third frame).
    this.nextDue += interval;
    if (this.nextDue < now) this.nextDue = now + interval; // after a pause
    return true;
  }

  /** The median gap between animation frames is the monitor refresh interval. */
  measureDisplay(now) {
    const gap = this.lastSeen == null ? 0 : now - this.lastSeen;
    this.lastSeen = now;
    if (!(gap > 0 && gap < 100)) return;
    this.samples[this.sampleCount++] = gap;
    if (this.sampleCount < SAMPLE_FRAMES) return;
    this.displayInterval = Float64Array.from(this.samples).sort()[SAMPLE_FRAMES >> 1];
    this.sampleCount = 0;
  }
}
