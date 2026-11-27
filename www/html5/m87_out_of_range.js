/* What a point skill does when the player aims beyond its range.
 * A browser preference, like the renderer and menu audio choices: it changes
 * only the client request, never the server's range or hit rules.
 */
export const OUT_OF_RANGE_MAX = 'max';
export const OUT_OF_RANGE_APPROACH = 'approach';
export const OUT_OF_RANGE_CHOICES = Object.freeze([
  Object.freeze({value: OUT_OF_RANGE_MAX, label: 'Dùng ở tầm xa nhất'}),
  Object.freeze({value: OUT_OF_RANGE_APPROACH, label: 'Tự đi tới rồi dùng'}),
]);
const STORAGE_KEY = 'bb-skill-out-of-range';

export function outOfRangePreference(storage) {
  try {
    return (storage ?? globalThis.localStorage)?.getItem(STORAGE_KEY) === OUT_OF_RANGE_APPROACH
      ? OUT_OF_RANGE_APPROACH : OUT_OF_RANGE_MAX;
  } catch { return OUT_OF_RANGE_MAX; }
}

export function saveOutOfRangePreference(value, storage) {
  if (!OUT_OF_RANGE_CHOICES.some(choice => choice.value === value)) throw new Error('Lựa chọn tầm chiêu không hợp lệ.');
  try { (storage ?? globalThis.localStorage)?.setItem(STORAGE_KEY, value); }
  catch { throw new Error('Trình duyệt chưa cho lưu lựa chọn tầm chiêu.'); }
}

// The wire truncates x and y to integers, which can add up to √2 px. Stop a
// little inside the edge so the sent point is never outside the range.
export const RANGE_EDGE_MARGIN = 2;

/** The point near the edge of `range` from `from`, in the direction of `aim`. */
export function clampToRange(from, aim, range) {
  const dx = aim.x - from.x, dy = aim.y - from.y, distance = Math.hypot(dx, dy);
  if (!(range > 0) || distance <= range) return {x: aim.x, y: aim.y};
  const reach = Math.max(0, range - RANGE_EDGE_MARGIN);
  return {x: from.x + dx / distance * reach, y: from.y + dy / distance * reach};
}
