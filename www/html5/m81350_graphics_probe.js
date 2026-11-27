/* Detects a browser that draws WebGL on the CPU (hardware acceleration is off
 * or the GPU is blocked). In that mode the lobby with three menu movies ran
 * at 3.5 fps and a battle at 6 fps, so the client must say so and do less.
 */
export const SOFTWARE_RENDERER = /swiftshader|llvmpipe|softpipe|lavapipe|swrast|software|basic render driver/i;
let remembered;

export function softwareRendering(doc = globalThis.document) {
  if (remembered !== undefined) return remembered;
  remembered = false;
  try {
    const gl = doc.createElement('canvas').getContext('webgl');
    const info = gl?.getExtension('WEBGL_debug_renderer_info');
    // No WebGL at all also means every movie and sprite is drawn on the CPU.
    remembered = !gl || SOFTWARE_RENDERER.test(info ? String(gl.getParameter(info.UNMASKED_RENDERER_WEBGL)) : '');
    gl?.getExtension('WEBGL_lose_context')?.loseContext();
  } catch { /* Privacy settings can hide the driver. Assume a GPU. */ }
  return remembered;
}

const DISMISSED_KEY = 'bb-software-notice-dismissed';

/** Tells the player why the game is slow and how to fix it. Returns the node, or null. */
export function showSoftwareRenderingNotice(doc = globalThis.document) {
  if (!softwareRendering(doc)) return null;
  try { if (globalThis.sessionStorage?.getItem(DISMISSED_KEY) === '1') return null; } catch { /* Show it. */ }
  const node = doc.createElement('div');
  node.id = 'software-rendering-notice'; node.setAttribute('role', 'alert');
  Object.assign(node.style, {position: 'fixed', left: '50%', top: '8px', transform: 'translateX(-50%)', zIndex: '2147483000',
    maxWidth: 'min(720px, calc(100vw - 24px))', padding: '10px 12px', display: 'flex', gap: '12px', alignItems: 'center',
    font: '13px/1.45 Tahoma, sans-serif', color: '#fff', background: '#8a2a12', border: '1px solid #ffb199',
    borderRadius: '6px', boxShadow: '0 4px 16px rgba(0, 0, 0, .45)'});
  const text = doc.createElement('span');
  text.textContent = 'Trình duyệt đang vẽ bằng CPU (chưa bật tăng tốc phần cứng), nên game sẽ rất giật. '
    + 'Vào Cài đặt trình duyệt → Hệ thống → bật "Sử dụng chế độ tăng tốc đồ họa khi có thể" '
    + '(Use graphics acceleration when available), rồi mở lại trình duyệt. Hiệu ứng động ở sảnh đã được giảm bớt.';
  const close = doc.createElement('button');
  close.type = 'button'; close.textContent = 'Đã hiểu';
  Object.assign(close.style, {flex: 'none', padding: '4px 10px', font: 'inherit', cursor: 'pointer'});
  close.addEventListener('click', () => {
    node.remove();
    try { globalThis.sessionStorage?.setItem(DISMISSED_KEY, '1'); } catch { /* It returns on the next page load. */ }
  });
  node.append(text, close); doc.body.append(node);
  return node;
}
