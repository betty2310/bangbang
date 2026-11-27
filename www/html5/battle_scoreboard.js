import {nativeEventKey, nativeInputOptions} from './m81_input_options.js';

/* Native GamePlayerScoreFrame / PlayerScoreProxy (BattleUIFactory.swf):
 * holding the "battlefield info" action (71, default G) shows every tank's
 * kills, deaths and assists for both camps; releasing it hides the panel.
 * Camp A is always the upper grid. The player's own camp is titled blue.
 * Labels are the vi_VN ui.mo / game.mo strings the native frame uses.
 *
 * The native "Điểm" column (STAT_SCORE / 1000) is left out: this server
 * stores total kills in STAT_SCORE, so the column would always read 0.
 */
const STAT_DEAD = 0, STAT_KILL_TANK = 1, STAT_ASSIST = 3;
export const SCOREBOARD_ACTION = 71;

/** Rows per camp from S1561 stats; best first: kills, then fewer deaths, then assists. */
export function scoreboardRows(state, battleLevelMap) {
  const camps = {1: [], 2: []};
  for (const [accountId, info] of Object.entries(state?.stats || {})) {
    const actor = state.actors?.[String(state.accountObjects?.[accountId])];
    if (!actor || actor.removed || !camps[actor.camp]) continue;
    const stats = info.stats || [];
    camps[actor.camp].push({accountId: Number(accountId), name: actor.name ?? '',
      self: actor.objectId === state.selfObjectId,
      // S1561 carries the tank level here; S1585 updates the live battle level.
      battleLevel: actor.battleLevel ?? info.battleLevel ?? 0,
      kills: stats[STAT_KILL_TANK] ?? 0, deaths: stats[STAT_DEAD] ?? 0, assists: stats[STAT_ASSIST] ?? 0});
  }
  for (const rows of Object.values(camps)) rows.sort((a, b) => (battleLevelMap ? b.battleLevel - a.battleLevel : 0)
    || b.kills - a.kills || a.deaths - b.deaths || b.assists - a.assists || a.accountId - b.accountId);
  return camps;
}

const editable = target => Boolean(target?.isContentEditable
  || /^(INPUT|TEXTAREA|SELECT)$/.test(target?.tagName ?? ''));

const make = (document, tag, className, parent = null, text = '') => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.textContent = text; parent?.append(node);
  return node;
};

export class BattleScoreboard {
  constructor(host) {
    this.document = host.ownerDocument;
    this.root = make(this.document, 'section', 'battle-scoreboard', host);
    this.root.hidden = true; this.root.setAttribute('aria-label', 'Thông tin chiến trường');
    this.held = false; this.signature = '';
    this.sections = [1, 2].map(camp => {
      const title = make(this.document, 'h3', 'battle-scoreboard-title', this.root);
      const table = make(this.document, 'table', 'battle-scoreboard-grid', this.root);
      table.dataset.camp = camp;
      const head = make(this.document, 'tr', '', make(this.document, 'thead', '', table));
      return {camp, title, head, body: make(this.document, 'tbody', '', table)};
    });
    this.roomLabel = make(this.document, 'p', 'battle-scoreboard-room', this.root);
  }

  /** Track the held state from the player's own key bindings (SystemSetModel). */
  key(event, settings, down) {
    if (down && (event.ctrlKey || event.metaKey || event.altKey || editable(event.target))) return;
    if (nativeInputOptions(settings).byKey.get(nativeEventKey(event)) !== SCOREBOARD_ACTION) return;
    event.preventDefault?.();
    this.held = down;
    if (!down) this.root.hidden = true;
  }

  release() { this.held = false; this.root.hidden = true; }

  update(state, {battleLevelMap = false, roomId = null} = {}) {
    if (!this.held || !state || state.result) { this.root.hidden = true; return; }
    const selfCamp = state.actors?.[String(state.selfObjectId)]?.camp;
    const camps = scoreboardRows(state, battleLevelMap);
    this.root.hidden = false;
    const signature = JSON.stringify([camps, battleLevelMap, roomId, selfCamp]);
    if (signature === this.signature) return;
    this.signature = signature;
    const headers = battleLevelMap ? ['Tên', 'LV Chiến Trường', 'Diệt địch', 'Sống còn', 'Trợ thủ']
      : ['Tên', 'Diệt địch', 'Sống còn', 'Trợ thủ'];
    const fields = battleLevelMap ? ['name', 'battleLevel', 'kills', 'deaths', 'assists']
      : ['name', 'kills', 'deaths', 'assists'];
    for (const section of this.sections) {
      // Native initTitle: the viewer's own camp is "đội xanh" in blue.
      const own = section.camp === (selfCamp === 2 ? 2 : 1);
      section.title.textContent = own ? 'Chiến công đội xanh' : 'Chiến công đội đỏ';
      section.title.dataset.side = own ? 'blue' : 'red';
      section.head.parentElement.parentElement.classList.toggle('level', battleLevelMap);
      section.head.replaceChildren(...headers.map(text => make(this.document, 'th', '', null, text)));
      section.body.replaceChildren(...camps[section.camp].map(row => {
        const tr = make(this.document, 'tr', row.self ? 'self' : '');
        tr.dataset.accountId = row.accountId;
        tr.append(...fields.map(field => make(this.document, 'td', field, null, String(row[field]))));
        return tr;
      }));
    }
    this.roomLabel.textContent = roomId == null ? '' : `Số room: ${roomId}`;
  }

  snapshot() {
    return {visible: !this.root.hidden, camps: this.sections.map(section => ({camp: section.camp,
      title: section.title.textContent, rows: [...section.body.rows].map(row => [...row.cells].map(cell => cell.textContent))}))};
  }
}
