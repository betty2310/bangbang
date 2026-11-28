import {element, setText} from './m8_ui_helpers.js';
import {lastUsername} from './net.js';

const BUSY = new Set(['web', 'auth', 'gate', 'sync', 'reconnecting']);
const STEPS = [['web', 'Tài khoản'], ['auth', 'Máy chủ'], ['gate', 'Nhân vật'], ['lobby', 'Sảnh']];

/** Shown while the interface art downloads: the mascot drives its tank and fires. */
export function bootSplash() {
  const root = element('div', null, 'bb-login bb-boot');
  root.setAttribute('role', 'progressbar'); root.setAttribute('aria-label', 'Đang tải giao diện');
  const scene = element('div', null, 'bb-boot-scene');
  const tank = element('div', null, 'bb-boot-tank');
  const art = element('img', null, 'bb-boot-art');
  art.src = './boot_tank.png'; art.alt = ''; art.draggable = false;
  tank.append(art, element('span', null, 'bb-boot-flash'));
  scene.append(element('div', null, 'bb-boot-ground'),
    ...[0, 1, 2].map(index => { const dust = element('span', null, 'bb-boot-dust'); dust.style.setProperty('--i', index); return dust; }),
    tank, element('span', null, 'bb-boot-shell'), element('span', null, 'bb-boot-boom'));
  const title = element('h1', null, 'bb-login-title');
  title.append(element('span', 'BANG'), element('span', 'BANG'));
  root.append(scene, title, element('div', null, 'bb-boot-bar'), element('p', 'Đang tải giao diện…', 'bb-boot-note'));
  return root;
}

/** Turns the splash into an error card with a reload button. */
export function bootFailed(splash, error) {
  splash.dataset.failed = 'true'; splash.removeAttribute('role');
  splash.querySelector('.bb-boot-bar')?.remove();
  const note = splash.querySelector('.bb-boot-note');
  setText(note, `Không tải được giao diện: ${error.message}`); note.dataset.kind = 'error';
  const reload = element('button', 'Tải lại', 'bb-login-primary bb-boot-reload');
  reload.type = 'button'; reload.onclick = () => location.reload();
  splash.append(reload); reload.focus({preventScroll: true});
}

/** The game's front door: sign in, resume a saved session, or take over another tab. */
export class LoginScreen {
  constructor({host, client, run, background}) {
    Object.assign(this, {client, run});
    this.root = element('div', null, 'bb-login');
    this.shell = host.closest('.m8-shell');
    if (background) this.shell?.style.setProperty('--bb-login-bg', `url("${background}")`);
    const hero = element('section', null, 'bb-login-hero');
    const mascot = element('img', null, 'bb-login-mascot');
    mascot.src = './login_mascot.png'; mascot.alt = ''; mascot.draggable = false;
    const title = element('h1', null, 'bb-login-title');
    title.append(element('span', 'BANG'), element('span', 'BANG'));
    hero.append(element('div', null, 'bb-login-glow'), mascot, title,
      element('p', 'Bắn tank bùm chíu', 'bb-login-tagline'));

    this.card = element('section', null, 'bb-login-card');
    this.form = this.buildForm();
    this.resume = this.buildResume();
    this.progress = element('ol', null, 'bb-login-steps');
    this.progress.setAttribute('aria-label', 'Tiến trình vào game');
    this.stepNodes = STEPS.map(([key, label]) => {
      const node = element('li', label); node.dataset.step = key; this.progress.append(node); return node;
    });
    this.message = element('p', null, 'bb-login-message');
    this.message.setAttribute('role', 'alert');
    this.card.append(this.form, this.resume, this.progress, this.message);
    const footer = element('p', 'from ', 'bb-login-footer'), author = element('a', 'betty2310');
    Object.assign(author, {href: 'https://github.com/betty2310', target: '_blank', rel: 'noopener'});
    footer.append(author, ' with luv <3');
    this.root.append(hero, this.card, footer);
    host.append(this.root);
    const remembered = lastUsername();
    if (remembered) this.username.value = remembered;
    // Focus after the stage is scaled into place.
    requestAnimationFrame(() => (remembered ? this.password : this.username).focus({preventScroll: true}));
  }

  buildForm() {
    const form = element('form', null, 'bb-login-form');
    form.noValidate = true;
    form.append(element('h2', 'Đăng nhập'));
    this.username = this.input('Tài khoản', 'username', {autocomplete: 'username', maxLength: 32, testId: 'm8-username'});
    form.append(this.username.closest('label'));
    this.password = this.input('Mật khẩu', 'password', {autocomplete: 'current-password', type: 'password', maxLength: 64, testId: 'm8-password'});
    const toggle = element('button', 'Hiện', 'bb-login-reveal');
    toggle.type = 'button'; toggle.setAttribute('aria-label', 'Hiện mật khẩu');
    toggle.onclick = () => {
      const show = this.password.type === 'password';
      this.password.type = show ? 'text' : 'password';
      setText(toggle, show ? 'Ẩn' : 'Hiện'); toggle.setAttribute('aria-label', show ? 'Ẩn mật khẩu' : 'Hiện mật khẩu');
      this.password.focus();
    };
    this.password.after(toggle);
    this.caps = element('span', 'Caps Lock đang bật', 'bb-login-caps'); this.caps.hidden = true;
    this.password.closest('label').append(this.caps);
    this.password.addEventListener('keyup', event => { this.caps.hidden = !event.getModifierState?.('CapsLock'); });
    form.append(this.password.closest('label'));
    this.submit = element('button', 'Vào game', 'bb-login-primary');
    this.submit.type = 'submit'; this.submit.dataset.testid = 'm8-login';
    form.append(this.submit, element('p', 'Chưa có tài khoản? Liên hệ quản trị viên để được cấp tài khoản.', 'bb-login-hint'));
    form.onsubmit = event => {
      event.preventDefault();
      const username = this.username.value.trim(), password = this.password.value;
      if (!username || !password) {
        this.localError = !username ? 'Nhập tên tài khoản.' : 'Nhập mật khẩu.';
        (username ? this.password : this.username).focus(); this.update(this.state); return;
      }
      this.localError = '';
      this.password.value = ''; this.caps.hidden = true;
      this.manual = true;
      this.run(() => this.client.login(username, password));
    };
    return form;
  }

  input(label, name, {autocomplete, type = 'text', maxLength, testId}) {
    const wrap = element('label', null, 'bb-login-field');
    const input = element('input');
    Object.assign(input, {type, name, autocomplete, maxLength, spellcheck: false, required: true});
    input.autocapitalize = 'off'; input.dataset.testid = testId;
    const box = element('span', null, 'bb-login-input');
    box.append(input);
    wrap.append(element('span', label, 'bb-login-label'), box);
    return input;
  }

  buildResume() {
    const box = element('div', null, 'bb-login-resume');
    const avatar = element('img', null, 'bb-login-avatar'); avatar.src = '/icon-192.png'; avatar.alt = '';
    this.resumeTitle = element('h2');
    this.resumeName = element('p', null, 'bb-login-name');
    this.takeOver = element('button', 'Chơi ở tab này', 'bb-login-primary');
    this.takeOver.type = 'button'; this.takeOver.dataset.testid = 'login-take-over';
    this.takeOver.onclick = () => { this.manual = false; this.run(() => this.client.takeOver()); };
    const other = element('button', 'Dùng tài khoản khác', 'bb-login-link');
    other.type = 'button'; other.onclick = () => this.run(() => this.client.useAnotherAccount());
    const logout = element('button', 'Đăng xuất', 'bb-login-link');
    logout.type = 'button'; logout.dataset.testid = 'login-logout';
    logout.onclick = () => this.run(() => this.client.logout());
    this.resumeLinks = element('div', null, 'bb-login-links');
    this.resumeLinks.append(other, logout);
    box.append(avatar, this.resumeTitle, this.resumeName, this.takeOver, this.resumeLinks);
    return box;
  }

  update(state) {
    if (!state) return;
    this.state = state;
    const busy = BUSY.has(state.phase);
    // A saved session connects by itself; show who is entering, not an empty form.
    if (!busy && state.phase !== 'idle') this.manual = false;
    const resuming = busy && !this.manual && !!state.username;
    const elsewhere = !busy && state.elsewhere && !!state.resumeAs;
    const mode = elsewhere ? 'elsewhere' : resuming ? 'resuming' : 'form';
    this.root.dataset.mode = mode;
    this.root.dataset.busy = String(busy);
    this.form.hidden = mode !== 'form';
    this.resume.hidden = mode === 'form';
    if (mode !== 'form') {
      setText(this.resumeTitle, mode === 'elsewhere' ? 'Đang chơi ở nơi khác' : 'Chào mừng trở lại');
      setText(this.resumeName, state.resumeAs || state.username);
      this.takeOver.hidden = mode !== 'elsewhere';
      this.resumeLinks.hidden = mode !== 'elsewhere';
    }
    for (const input of [this.username, this.password, this.submit]) input.disabled = busy;
    setText(this.submit, busy ? 'Đang vào game…' : 'Vào game');
    this.progress.hidden = !busy;
    for (const node of this.stepNodes) node.classList.toggle('done', !!state.stages[node.dataset.step]);
    const text = this.localError || (busy ? state.message : state.message !== this.client.emptyState().message ? state.message : '');
    setText(this.message, text);
    this.message.dataset.kind = this.localError || state.phase === 'error' ? 'error' : busy ? 'info' : 'notice';
    this.message.hidden = !text;
  }

  dispose() { this.root.remove(); }
}
