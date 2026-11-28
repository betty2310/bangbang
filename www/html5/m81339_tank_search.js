/* Tank search shared by the garage and the battle tank selection.
 * Players know many tanks by a skin name ("Chiến Binh Mùa Đông") instead of
 * the base name ("Captain"), and often type without Vietnamese accents.
 */
import {element,nativeText} from './m8_ui_helpers.js';

// "Chiến Binh  Mùa-Đông" -> "chien binh mua dong"
export function foldSearchText(value) {
  return nativeText(value).normalize('NFD').replace(/[\u0300-\u036f]/g, '')
    .replace(/[đĐ]/g, 'd').toLowerCase().replace(/[^a-z0-9]+/g, ' ').trim();
}

const skinNamesByCatalog = new WeakMap();
function skinNames(catalog, tankId) {
  let byTank = skinNamesByCatalog.get(catalog);
  if (!byTank) {
    byTank = new Map();
    for (const skin of catalog?.skins || []) {
      const name = nativeText(catalog.items?.[skin.itemId]?.name);
      if (!name) continue;
      if (!byTank.has(skin.tankId)) byTank.set(skin.tankId, []);
      byTank.get(skin.tankId).push({name, externalId: skin.externalId});
    }
    skinNamesByCatalog.set(catalog, byTank);
  }
  return byTank.get(tankId) || [];
}

// Lower score is a better match.
function scoreName(folded, query, words) {
  if (!words.every(word => folded.includes(word))) return null;
  if (folded === query) return 0;
  if (folded.startsWith(query)) return 1;
  const starts = folded.split(' ');
  if (words.every(word => starts.some(start => start.startsWith(word)))) return 2;
  return 3;
}

/** Returns null when the tank does not match. Otherwise returns the name that
 * matched best: the base name, or a skin name with kind 'skin'. On equal
 * matches the worn skin wins, then the base name, so a result shows the name
 * the player sees. */
export function tankSearchMatch(catalog, tank, query) {
  const folded = foldSearchText(query);
  if (!folded) return {name: '', kind: '', score: 0};
  const words = folded.split(' ');
  const base = catalog?.tanks?.[tank.tankId];
  const candidates = [
    ...skinNames(catalog, tank.tankId).map(skin => ({name: skin.name, kind: 'skin', worn: skin.externalId === tank.externalId})),
    {name: nativeText(base?.name), kind: 'tank'},
    {name: nativeText(base?.nativeName), kind: 'tank'},
  ];
  let best = null;
  for (const candidate of candidates) {
    const score = candidate.name ? scoreName(foldSearchText(candidate.name), folded, words) : null;
    if (score === null) continue;
    const rank = score * 3 + (candidate.worn ? 0 : candidate.kind === 'tank' ? 1 : 2);
    if (!best || rank < best.rank) best = {...candidate, score, rank};
  }
  if (!best && String(tank.tankId).includes(folded)) best = {name: nativeText(base?.name), kind: 'tank', score: 3, rank: 11};
  return best && {name: best.name, kind: best.kind, score: best.score};
}

/** Filters tanks by query. With a query, better matches come first and each
 * result carries `searchMatch`; the given order breaks ties. */
export function searchTanks(tanks, catalog, query) {
  if (!foldSearchText(query)) return tanks;
  return tanks.map((tank, order) => ({tank, order, match: tankSearchMatch(catalog, tank, query)}))
    .filter(row => row.match)
    .sort((a, b) => a.match.score - b.match.score || a.order - b.order)
    .map(row => ({...row.tank, searchMatch: row.match}));
}

/** Label for a search result cell: the name that matched, marked when it is a skin. */
export function searchCaption(match) {
  const caption = element('strong', match.name, `m81339-search-caption${match.kind === 'skin' ? ' skin' : ''}`);
  caption.title = match.kind === 'skin' ? `Khớp skin: ${match.name}` : match.name;
  caption.setAttribute('aria-hidden', 'true');
  return caption;
}

const SVG = 'http://www.w3.org/2000/svg';
function icon(className, paths) {
  const svg = document.createElementNS(SVG, 'svg');
  svg.setAttribute('viewBox', '0 0 20 20'); svg.setAttribute('aria-hidden', 'true'); svg.classList.add(className);
  for (const d of paths) {
    const path = document.createElementNS(SVG, 'path'); path.setAttribute('d', d); svg.append(path);
  }
  return svg;
}
const ACTION_ICONS = {
  star: ['M10 1.8l2.5 5.2l5.7.8l-4.1 4l1 5.6L10 14.7l-5.1 2.7l1-5.6l-4.1-4l5.7-.8z'],
  check: ['M4.5 10.5l3.6 3.6L15.8 6'],
};
export const actionIcon = (name) => icon(`m81339-icon-${name}`, ACTION_ICONS[name]);
const searchIcon = () => icon('m81339-icon-search', ['M8.5 3a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z', 'M12.6 12.6L17 17']);

/** Search box with a magnifier and a clear button, shared by the garage and
 * the tank selection. `onChange` runs with the new text; Escape clears it. */
export function createSearchField({value = '', placeholder = 'Tìm tank, skin…', testId, onChange}) {
  const root = element('label', null, 'm81339-search-field');
  root.setAttribute('role', 'search');
  const input = element('input');
  Object.assign(input, {type: 'text', value, placeholder, maxLength: 40, spellcheck: false, autocomplete: 'off'});
  input.setAttribute('aria-label', 'Tìm tank theo tên tank hoặc tên skin, không cần dấu');
  if (testId) input.dataset.testid = testId;
  const clear = element('button', null, 'm81339-search-clear');
  clear.type = 'button'; clear.title = 'Xóa tìm kiếm'; clear.setAttribute('aria-label', 'Xóa tìm kiếm');
  clear.append(icon('m81339-icon-clear', ['M6 6l8 8', 'M14 6l-8 8']));
  const set = (text) => { input.value = text; onChange(text); };
  input.addEventListener('input', (event) => { if (!event.isComposing) onChange(input.value); });
  input.addEventListener('compositionend', () => onChange(input.value));
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && input.value) { event.preventDefault(); event.stopPropagation(); set(''); }
  });
  clear.addEventListener('click', (event) => { event.preventDefault(); set(''); input.focus(); });
  root.append(searchIcon(), input, clear);
  return {root, input};
}
