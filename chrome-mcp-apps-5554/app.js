const product = document.querySelector('#product');
const fixture = document.querySelector('#fixture');
let instance, tab, revision;
function reset() {
  instance = undefined;
  tab = false;
  revision = 1;
  fixture.value = 'Connected';
  render();
}
function button(label, action) {
  const el = document.createElement('button');
  el.textContent = label;
  el.onclick = action;
  product.append(el);
}
function render() {
  product.replaceChildren();
  const heading = document.createElement('h2');
  heading.textContent = tab ? 'Browser view' : instance ? 'Authorized tabs' : 'Chrome instances';
  product.append(heading);
  if (instance) button('Back', () => { if (tab) tab = false; else instance = undefined; render(); });
  if (fixture.value !== 'Connected') {
    const status = document.createElement('p');
    status.textContent = fixture.value;
    product.append(status);
    return;
  }
  if (!instance) {
    for (const name of ['Managed', 'Paired']) button(name, () => { instance = name; render(); });
  } else if (!tab) {
    button('Fixture page · ' + (instance === 'Paired' ? 'Read only' : 'Interactive'), () => { tab = true; render(); });
  } else {
    button('Refresh', () => { revision++; render(); });
    const frame = document.createElement('canvas');
    frame.width = 640; frame.height = 240; frame.style.maxWidth = '100%';
    frame.setAttribute('aria-label', 'Fixture viewport');
    const ctx = frame.getContext('2d');
    ctx.fillStyle = '#f1f4f2'; ctx.fillRect(0, 0, 640, 240);
    ctx.fillStyle = '#243d35'; ctx.font = '28px system-ui'; ctx.fillText('Fixture page', 24, 58);
    ctx.font = '18px system-ui'; ctx.fillText('Capture ' + revision, 24, 105);
    product.append(frame);
  }
}
fixture.onchange = render;
document.querySelector('[data-np-reset]').addEventListener('click', reset);
reset();
