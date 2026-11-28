/* Crowd-control presentation: knock-up lift, knock-back hop, and clear
 * stun / slow / root / silence / charm / chaos markers over a tank.
 * Presentation only. Server buff add/remove packets and their durations own
 * every state here; this module never moves actors or changes gameplay.
 */

const TAU = Math.PI * 2;
const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
const EMPTY_ICON = /offline_empty_buff/i;
const ARC_STEPS = 32;

const negative = row => Number(row.fEffectValA) < 0;

/** Buff row -> one status kind, or null. Hard crowd control comes first; the
 * same row never maps to two kinds. Kinds marked self in STATUS_STYLE also
 * show when the tank cast the buff on itself. */
export function controlKind(row) {
  if (!row) return null;
  const effect = Number(row.nEffectType), show = Number(row.nBuffShowType) || 0;
  const aspect = Number(row.iAspect), param = Number(row.nTypeParam);
  const ids = [Number(row.nBuffId), ...(row.canonicalNativeBuffIds || [])];
  if (show === 1) return 'airborne';
  if (show === 2) return 'stone';
  if (show === 3) return 'frozen';
  if (show === 7 || effect === 21 && aspect !== -1) return 'invincible';
  if (show === 6 || effect === 54) return 'unstoppable';
  if (effect === 30) return 'stun';
  if (effect === 36) return 'root';
  if (effect === 62) return 'charm';
  if (effect === 88) return 'taunt';
  if (effect === 39) return 'chaos';
  if (effect === 66 || effect === 35) return 'silence';
  if (ids.includes(320311)) return 'disarm';
  if (effect === 80 && aspect === -1) return 'cannonLock';
  if (effect === 201 && param === 11 && negative(row)) return 'slow';
  if (effect === 27 && aspect === -1) return 'poison';
  if (effect === 60 && aspect === -1) return 'burn';
  if (effect === 78 || effect === 59) return 'antiHeal';
  if (effect === 201 && [4, 5, 10].includes(param) && negative(row)) return 'weaken';
  if (effect === 201 && [2, 6, 7].includes(param) && negative(row)) return 'armorBreak';
  if ((effect === 2 || effect === 29) && aspect === -1) return 'mark';
  if (effect === 74) return 'undying';
  return null;
}

/** group: cc (hard and soft control), debuff, buff. Lower priority shows first. */
export const STATUS_STYLE = Object.freeze({
  airborne: {label: 'Hất tung', color: '#ffd35a', group: 'cc', priority: 0, self: true},
  stone: {label: 'Hóa đá', color: '#c9c2b4', group: 'cc', priority: 1, self: true},
  frozen: {label: 'Đóng băng', color: '#8fe6ff', group: 'cc', priority: 2, self: true},
  stun: {label: 'Choáng', color: '#ffd35a', group: 'cc', priority: 3},
  charm: {label: 'Mê hoặc', color: '#ff7ad1', group: 'cc', priority: 4},
  taunt: {label: 'Bị khiêu khích', color: '#ff5a4a', group: 'cc', priority: 5},
  chaos: {label: 'Hỗn loạn', color: '#c68cff', group: 'cc', priority: 6},
  root: {label: 'Trói chân', color: '#ffae4a', group: 'cc', priority: 7},
  silence: {label: 'Câm lặng', color: '#b9c3d6', group: 'cc', priority: 8},
  disarm: {label: 'Tước vũ khí', color: '#b9c3d6', group: 'cc', priority: 9},
  cannonLock: {label: 'Khóa nòng', color: '#b9c3d6', group: 'cc', priority: 10},
  slow: {label: 'Chậm', color: '#5fd4ff', group: 'cc', priority: 11},
  poison: {label: 'Trúng độc', color: '#7ee35a', group: 'debuff', priority: 20},
  burn: {label: 'Thiêu đốt', color: '#ff8a3d', group: 'debuff', priority: 21},
  antiHeal: {label: 'Trọng thương', color: '#e0566b', group: 'debuff', priority: 22},
  weaken: {label: 'Suy yếu', color: '#d08cff', group: 'debuff', priority: 23},
  armorBreak: {label: 'Phá giáp', color: '#ffb36b', group: 'debuff', priority: 24},
  mark: {label: 'Bị đánh dấu', color: '#ff5a4a', group: 'debuff', priority: 25},
  invincible: {label: 'Vô địch', color: '#ffe680', group: 'buff', priority: 30, self: true},
  undying: {label: 'Bất tử', color: '#ffe680', group: 'buff', priority: 31, self: true},
  unstoppable: {label: 'Kháng khống chế', color: '#9fe8ff', group: 'buff', priority: 32, self: true},
});

/** Tints on body and cannon, as Flash 4x5 color matrices with 0..255
 * offsets. The native stone filter has no renderer yet, so stone uses a
 * grey tint here; freeze keeps its native filter. */
export const CONTROL_TINTS = Object.freeze({
  stone: Object.freeze([.3, .5, .15, 0, 30, .3, .5, .15, 0, 26, .3, .5, .15, 0, 18, 0, 0, 0, 1, 0]),
  stun: Object.freeze([.55, .35, .1, 0, 18, .25, .62, .1, 0, 14, .2, .3, .38, 0, -6, 0, 0, 0, 1, 0]),
  charm: Object.freeze([.95, .1, 0, 0, 40, 0, .72, 0, 0, 0, .1, .1, .85, 0, 48, 0, 0, 0, 1, 0]),
  slow: Object.freeze([.62, .1, 0, 0, -10, .05, .8, .12, 0, 18, .05, .15, .9, 0, 62, 0, 0, 0, 1, 0]),
  poison: Object.freeze([.7, .1, 0, 0, -8, .1, .9, .1, 0, 34, 0, .1, .7, 0, -8, 0, 0, 0, 1, 0]),
});
const TINT_ORDER = ['stone', 'stun', 'charm', 'slow', 'poison'];

/** Active statuses of one actor: the latest-ending buff of each kind.
 * Server buff add/remove packets and durations own every entry. Self-cast
 * crowd control (for example a channel that roots its own caster) and buffs
 * the native HUD hides are not shown. */
export function activeControls(actor, buffCatalog, now) {
  const result = new Map();
  for (const buff of Object.values(actor?.buffs || {})) {
    const row = buffCatalog?.[String(buff.templateId)];
    const kind = controlKind(row);
    if (!kind) continue;
    const style = STATUS_STYLE[kind];
    if (!style.self && buff.casterId === actor.objectId) continue;
    if (style.group !== 'cc' && row.hudVisible === false) continue;
    const startedAt = Number.isFinite(buff.receivedAt) ? buff.receivedAt : now;
    const expiresAt = Number.isFinite(buff.expiresAt) ? buff.expiresAt : null;
    if (expiresAt != null && expiresAt <= now) continue;
    const old = result.get(kind);
    if (old && (old.expiresAt == null || (expiresAt != null && expiresAt <= old.expiresAt))) continue;
    const icon = row.resources?.szBuffIcon;
    const percent = kind === 'slow' && Number(row.iValType) === 2
      ? Math.round(-Number(row.fEffectValA) * 100) : null;
    result.set(kind, {kind, startedAt, expiresAt, templateId: buff.templateId, instanceId: buff.instanceId,
      icon: icon && !EMPTY_ICON.test(icon.logical || icon.url || '') ? icon : null,
      percent: percent > 0 && percent <= 100 ? percent : null});
  }
  return result;
}

/** Knock-up height in world pixels. The tank rises quickly, hovers with a
 * small bob, and falls with gravity so it lands exactly when the server buff
 * ends. Longer knock-ups throw the tank higher. */
export function airborneHeight(startedAt, expiresAt, now) {
  const duration = expiresAt != null ? Math.max(1, expiresAt - startedAt) : 1000;
  const t = clamp(now - startedAt, 0, duration);
  const peak = 30 + 30 * Math.min(1, duration / 1200);
  const rise = Math.min(240, duration * .35), fall = Math.min(320, duration * .42);
  const hover = at => peak - 4 * (1 - Math.cos(TAU * Math.max(0, at - rise) / 640)) / 2;
  if (t < rise) return {height: peak * (1 - (1 - t / rise) ** 3), peak};
  const fallAt = duration - fall;
  if (t < fallAt) return {height: hover(t), peak};
  const u = (t - fallAt) / fall;
  return {height: hover(fallAt) * (1 - u * u), peak};
}

/** Height arc for forced ground movement: ObjThrowProxy throws arc high,
 * BEAT_BACK1 knock-backs make a short hop along the shove. */
export function forcedMoveHeight(motion, now) {
  const type = Number(motion?.moveType);
  if (![1, 4].includes(type) || !(motion.durationMs > 0) || now < motion.startedAt || now >= motion.endsAt) return 0;
  const from = motion.from, to = motion.to;
  if (![from?.x, from?.y, to?.x, to?.y].every(Number.isFinite)) return 0;
  const distance = Math.hypot(to.x - from.x, to.y - from.y);
  const fraction = (now - motion.startedAt) / motion.durationMs;
  const peak = type === 4 ? Math.min(80, 26 + distance * .14) : Math.min(20, 6 + distance * .05);
  return peak * Math.sin(fraction * Math.PI);
}

const LANDING_MS = 280, EARLY_FALL_MS = 170;

/** Per tank life: continues a fall when the server removes a knock-up early,
 * and plays a landing impact once the tank reaches the ground. */
class LiftTracker {
  constructor() { this.air = 0; this.peak = 0; this.top = 0; this.fall = null; this.landedAt = null; }

  sample(airborne, motion, now) {
    let air = 0, peak = this.peak || 40;
    if (airborne) {
      ({height: air, peak} = airborneHeight(airborne.startedAt, airborne.expiresAt, now));
      this.fall = null; this.endsAt = airborne.expiresAt;
    } else {
      // The server removed the knock-up early: fall from the current height.
      if (!this.fall && this.air > 6 && !(this.endsAt != null && now >= this.endsAt - 40)) this.fall = {from: this.air, at: now};
      const u = this.fall ? (now - this.fall.at) / EARLY_FALL_MS : 1;
      air = u < 1 ? this.fall.from * (1 - u * u) : 0;
      if (u >= 1) this.fall = null;
    }
    this.air = air; this.peak = peak;
    const height = Math.max(air, forcedMoveHeight(motion, now));
    this.top = Math.max(this.top, height);
    if (height <= .5 && this.top >= 10) { this.landedAt = now; this.top = 0; }
    const landing = this.landedAt != null && now - this.landedAt < LANDING_MS
      ? (now - this.landedAt) / LANDING_MS : null;
    // The tank grows a little as it rises (closer to the camera), and
    // squashes slightly at the landing impact.
    const scale = 1 + .2 * clamp(height / 60, 0, 1.3) - (landing != null ? .08 * Math.sin(landing * Math.PI) : 0);
    return {height, scale, landing, peak};
  }
}

function canvas(width, height) {
  const node = document.createElement('canvas'); node.width = width; node.height = height;
  return node;
}

/** Owns cached textures and per-life trackers. All draws go through the
 * view's sprite surface, so WebGL and Canvas2D both work. */
export class ControlEffects {
  constructor(view) { this.view = view; this.trackers = new Map(); this.textures = new Map(); }

  reset() { this.trackers.clear(); }

  texture(key, make) {
    let image = this.textures.get(key);
    if (!image) { image = make(); this.textures.set(key, image); }
    return image;
  }

  /** Called once per actor and frame before the tank draws. */
  sample(actor, lifeKey, buffCatalog, now) {
    const controls = activeControls(actor, buffCatalog, now);
    let tracker = this.trackers.get(lifeKey);
    if (!tracker) { tracker = new LiftTracker(); this.trackers.set(lifeKey, tracker); }
    const lift = tracker.sample(controls.get('airborne'), actor.motion, now);
    const tintKind = TINT_ORDER.find(kind => controls.has(kind)
      || (kind === 'stun' && controls.has('airborne')));
    return {controls, lift, tint: tintKind ? CONTROL_TINTS[tintKind] : null, tintKind: tintKind || null};
  }

  // Draws a canvas texture at a world point; size is in world pixels.
  drawWorld(image, x, y, width, height, {alpha = 1, rotation = 0, additive = false} = {}) {
    const view = this.view, pos = view.screenPoint(x, y), zoom = view.camera.zoom;
    view.surface.draw(image, {sw: image.width, sh: image.height, x: pos.x, y: pos.y,
      width: width * zoom, height: height * zoom, rotation, alpha, additive});
  }

  /** Ground layer, under the tank: drop shadow, landing dust, root and slow rings. */
  drawGround(fx, position, now, alpha = 1) {
    const {lift, controls} = fx, x = position.x, y = position.y + 22;
    if (lift.height > .5) {
      const k = clamp(lift.height / 70, 0, 1);
      this.drawWorld(this.shadow(), x, y, 76 * (1 - .35 * k), 30 * (1 - .35 * k), {alpha: alpha * (.55 - .25 * k)});
    }
    if (lift.landing != null) {
      const u = lift.landing;
      this.drawWorld(this.dust(), x, y, 70 + 70 * u, 26 + 26 * u, {alpha: alpha * (1 - u) * .9});
    }
    if (controls.has('root')) {
      const pulse = .75 + .25 * Math.sin(now / 140);
      this.drawWorld(this.ring('root'), x, y, 92, 38, {alpha: alpha * pulse});
    }
    if (controls.has('slow')) {
      const pulse = .6 + .25 * Math.sin(now / 220);
      this.drawWorld(this.ring('slow'), x, y, 96, 40, {alpha: alpha * pulse});
    }
    if (controls.has('invincible') || controls.has('undying')) {
      const pulse = .55 + .3 * Math.sin(now / 180);
      this.drawWorld(this.ring('holy'), x, y, 100, 42, {alpha: alpha * pulse, additive: true});
    }
  }

  /** Over the tank: an animated marker per hard control, the main status as a
   * labelled badge, and up to four more statuses as icon chips. Each chip
   * ring empties with the server duration. */
  drawOverhead(fx, position, now, alpha = 1) {
    const {controls, lift} = fx;
    if (!controls.size) return;
    const x = position.x, headY = position.y - lift.height - 44;
    if (controls.has('stun') || controls.has('airborne')) this.drawStars(x, headY, now, alpha);
    if (controls.has('charm')) this.drawRising(this.glyph('♥', '#ff7ad1'), x, headY + 6, now, alpha, 14);
    if (controls.has('chaos')) this.drawWorld(this.glyph('?', '#c68cff'), x,
      headY - 4 + 3 * Math.sin(now / 160), 22, 22, {alpha, rotation: .25 * Math.sin(now / 300)});
    if (controls.has('taunt')) this.drawWorld(this.glyph('!', '#ff5a4a'), x,
      headY - 2 + 2 * Math.sin(now / 90), 22, 22, {alpha});
    if (controls.has('silence') && !controls.has('stun')) this.drawWorld(this.glyph('✕', '#b9c3d6'), x,
      headY, 18, 18, {alpha: alpha * (.7 + .3 * Math.sin(now / 200))});
    // Damage over time: bubbles or embers rise from the hull.
    if (controls.has('poison')) this.drawRising(this.glyph('●', '#7ee35a'), x, position.y - lift.height + 10, now, alpha, 9);
    if (controls.has('burn')) this.drawRising(this.glyph('▲', '#ff8a3d'), x, position.y - lift.height + 10, now + 300, alpha, 10);
    const list = [...controls.values()].sort((a, b) => STATUS_STYLE[a.kind].priority - STATUS_STYLE[b.kind].priority)
      // A knock-up is also a stun on the server; one badge is enough.
      .filter(item => !(item.kind === 'stun' && controls.has('airborne'))).slice(0, 5);
    // Above the native self marker (self_mark spans y-75..y-45), so the
    // badge stays readable on the player's own tank too.
    const [main, ...chips] = list, badgeY = position.y - lift.height - 92;
    const image = this.badge(main), width = image.width / 2, total = width + chips.length * 24;
    let left = x - total / 2;
    this.drawWorld(image, left + width / 2, badgeY, width, image.height / 2, {alpha});
    this.drawIcon(main, left + 11, badgeY, now, alpha);
    left += width + 2;
    for (const item of chips) {
      this.drawWorld(this.chip(), left + 11, badgeY, 22, 22, {alpha});
      this.drawIcon(item, left + 11, badgeY, now, alpha);
      left += 24;
    }
  }

  drawIcon(item, cx, cy, now, alpha) {
    const style = STATUS_STYLE[item.kind], view = this.view;
    let drawn = false;
    if (item.icon) {
      const image = view.store.image(item.icon);
      // An icon whose decoded copy was released after its upload reports width 0.
      const source = image && view.surface.sourceSize(image);
      if (source?.width) {
        const pos = view.screenPoint(cx, cy), zoom = view.camera.zoom;
        view.surface.draw(image, {sw: source.width, sh: source.height, x: pos.x, y: pos.y,
          width: 16 * zoom, height: 16 * zoom, alpha});
        drawn = true;
      } else view.store.requestImage?.(item.icon);
    }
    if (!drawn) this.drawWorld(this.symbol(item.kind), cx, cy, 16, 16, {alpha});
    // Remaining time from the server duration: a ring that empties.
    if (item.expiresAt != null) {
      const total = Math.max(1, item.expiresAt - item.startedAt);
      const left = clamp((item.expiresAt - now) / total, 0, 1);
      const step = Math.round(left * ARC_STEPS);
      if (step > 0) this.drawWorld(this.arc(style.color, step), cx, cy, 22, 22, {alpha});
    }
  }

  drawStars(x, y, now, alpha) {
    const star = this.star(), count = 4, spin = now / 260;
    for (let i = 0; i < count; i++) {
      const a = spin + i * TAU / count, depth = (Math.sin(a) + 1) / 2;
      const size = 9 + 5 * depth;
      this.drawWorld(star, x + Math.cos(a) * 24, y + Math.sin(a) * 7, size, size,
        {alpha: alpha * (.55 + .45 * depth), rotation: spin * 2 + i, additive: false});
    }
  }

  drawRising(image, x, y, now, alpha, size) {
    for (let i = 0; i < 3; i++) {
      const u = ((now / 900) + i / 3) % 1;
      this.drawWorld(image, x - 16 + i * 16, y - u * 22, size, size, {alpha: alpha * Math.sin(u * Math.PI)});
    }
  }

  // ---- cached textures (drawn at 2x for crisp text) ----

  shadow() {
    return this.texture('shadow', () => {
      const image = canvas(128, 52), c = image.getContext('2d');
      const g = c.createRadialGradient(64, 26, 2, 64, 26, 64);
      g.addColorStop(0, 'rgba(0,0,0,.9)'); g.addColorStop(.6, 'rgba(0,0,0,.45)'); g.addColorStop(1, 'rgba(0,0,0,0)');
      c.setTransform(1, 0, 0, 52 / 128, 0, 0); c.fillStyle = g; c.fillRect(0, 0, 128, 128);
      return image;
    });
  }

  dust() {
    return this.texture('dust', () => {
      const image = canvas(160, 60), c = image.getContext('2d');
      c.strokeStyle = 'rgba(235,220,190,.9)'; c.lineWidth = 6;
      c.beginPath(); c.ellipse(80, 30, 74, 25, 0, 0, TAU); c.stroke();
      c.fillStyle = 'rgba(210,195,165,.35)';
      c.beginPath(); c.ellipse(80, 30, 66, 20, 0, 0, TAU); c.fill();
      return image;
    });
  }

  ring(kind) {
    return this.texture(`ring:${kind}`, () => {
      const image = canvas(192, 80), c = image.getContext('2d');
      const color = {slow: '95,212,255', root: '255,174,74', holy: '255,226,120'}[kind];
      c.translate(96, 40);
      c.fillStyle = `rgba(${color},.18)`; c.beginPath(); c.ellipse(0, 0, 90, 36, 0, 0, TAU); c.fill();
      c.lineWidth = 5; c.strokeStyle = `rgba(${color},.95)`;
      if (kind === 'root') c.setLineDash([16, 8]);
      c.beginPath(); c.ellipse(0, 0, 86, 34, 0, 0, TAU); c.stroke();
      c.setLineDash([]);
      if (kind === 'holy') {
        // Soft glow band for invincible / undying.
        c.lineWidth = 10; c.strokeStyle = `rgba(${color},.35)`;
        c.beginPath(); c.ellipse(0, 0, 80, 30, 0, 0, TAU); c.stroke();
      } else if (kind === 'slow') {
        // Frost spikes around the ring.
        c.strokeStyle = 'rgba(220,248,255,.95)'; c.lineWidth = 3;
        for (let i = 0; i < 12; i++) {
          const a = i * TAU / 12, px = Math.cos(a) * 86, py = Math.sin(a) * 34;
          c.beginPath(); c.moveTo(px, py); c.lineTo(px * 1.06, py * 1.06 - 8); c.stroke();
        }
      } else {
        // Chain links on the root ring.
        c.fillStyle = 'rgba(80,45,10,.9)';
        for (let i = 0; i < 8; i++) {
          const a = i * TAU / 8;
          c.beginPath(); c.arc(Math.cos(a) * 86, Math.sin(a) * 34, 6, 0, TAU); c.fill();
        }
      }
      return image;
    });
  }

  star() {
    return this.texture('star', () => {
      const image = canvas(48, 48), c = image.getContext('2d');
      c.translate(24, 24); c.beginPath();
      for (let i = 0; i < 10; i++) {
        const r = i % 2 ? 9 : 22, a = -Math.PI / 2 + i * Math.PI / 5;
        c.lineTo(Math.cos(a) * r, Math.sin(a) * r);
      }
      c.closePath(); c.fillStyle = '#ffe14d'; c.fill();
      c.lineWidth = 3; c.strokeStyle = '#8a5a00'; c.stroke();
      return image;
    });
  }

  glyph(text, color) {
    return this.texture(`glyph:${text}:${color}`, () => {
      const image = canvas(48, 48), c = image.getContext('2d');
      c.font = '900 38px system-ui, sans-serif'; c.textAlign = 'center'; c.textBaseline = 'middle';
      c.lineWidth = 6; c.strokeStyle = '#1a0f22'; c.strokeText(text, 24, 26);
      c.fillStyle = color; c.fillText(text, 24, 26);
      return image;
    });
  }

  symbol(kind) {
    const text = {airborne: '↑', stone: '◆', frozen: '❄', stun: '✦', charm: '♥', taunt: '!', chaos: '?',
      root: '⊕', silence: '✕', disarm: '✕', cannonLock: '⊘', slow: '≈', poison: '●', burn: '▲',
      antiHeal: '+', weaken: '↓', armorBreak: '◇', mark: '◎', invincible: '★', undying: '∞',
      unstoppable: '◈'}[kind] || '!';
    return this.glyph(text, STATUS_STYLE[kind].color);
  }

  chip() {
    return this.texture('chip', () => {
      const image = canvas(44, 44), c = image.getContext('2d');
      c.fillStyle = 'rgba(12,16,26,.82)'; c.beginPath(); c.arc(22, 22, 21, 0, TAU); c.fill();
      return image;
    });
  }

  arc(color, step) {
    return this.texture(`arc:${color}:${step}`, () => {
      const image = canvas(44, 44), c = image.getContext('2d');
      c.lineWidth = 4; c.strokeStyle = 'rgba(0,0,0,.55)';
      c.beginPath(); c.arc(22, 22, 19, 0, TAU); c.stroke();
      c.strokeStyle = color; c.beginPath();
      c.arc(22, 22, 19, -Math.PI / 2, -Math.PI / 2 + TAU * step / ARC_STEPS); c.stroke();
      return image;
    });
  }

  badge(item) {
    const style = STATUS_STYLE[item.kind];
    const text = item.kind === 'slow' && item.percent ? `${style.label} ${item.percent}%` : style.label;
    return this.texture(`badge:${item.kind}:${text}`, () => {
      const font = '800 22px system-ui, sans-serif';
      const measure = canvas(1, 1).getContext('2d'); measure.font = font;
      const width = Math.ceil(measure.measureText(text).width) + 58, height = 34;
      const image = canvas(width, height), c = image.getContext('2d');
      c.fillStyle = 'rgba(12,16,26,.82)'; c.strokeStyle = style.color; c.lineWidth = 3;
      c.beginPath(); c.roundRect(1.5, 1.5, width - 3, height - 3, 15); c.fill(); c.stroke();
      c.font = font; c.textBaseline = 'middle'; c.fillStyle = style.color;
      c.fillText(text, 46, height / 2 + 1);
      return image;
    });
  }
}
