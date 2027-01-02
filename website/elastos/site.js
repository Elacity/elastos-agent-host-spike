const copy = document.querySelector('#copy-install');
copy.addEventListener('click', async () => {
  const status = document.querySelector('#copy-status');
  try {
    await navigator.clipboard.writeText(document.querySelector('#install-command').textContent);
    copy.textContent = 'Copied';
    status.className = 'sr-only';
    status.textContent = 'Installation command copied.';
    setTimeout(() => { copy.textContent = 'Copy'; }, 2000);
  } catch {
    const range = document.createRange();
    range.selectNodeContents(document.querySelector('#install-command'));
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    copy.textContent = 'Copy';
    status.className = 'action-note';
    status.textContent = 'Command selected. Use your browser’s Copy command.';
  }
});

// The download with its own icon. The buttons come only when a finished
// download stands beside this page (downloads/home.js, which
// scripts/home-icon/package.py writes); until then the command is the way.
const get = (id) => document.querySelector(`#${id}`);
const FILE = /^elastos-home-[0-9A-Za-z.-]+-(mac\.dmg|linux-(amd64|arm64)\.(deb|tar\.gz))$/;
const icon = (path) => {
  const picture = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  for (const [name, value] of Object.entries({ viewBox: '0 0 24 24', width: 20, height: 20, fill: 'none', stroke: 'currentColor', 'stroke-width': 2.2, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', 'aria-hidden': 'true' })) picture.setAttribute(name, value);
  picture.append(document.createElementNS('http://www.w3.org/2000/svg', 'path'));
  picture.firstChild.setAttribute('d', path);
  return picture;
};
const DOWN = 'M12 4v11M7 10.5l5 5 5-5M5 20h14';
const SEND = 'M21 3 10.5 13.5M21 3l-6.5 18-4-7.5L3 9.5 21 3Z';

function computer() {
  const says = `${navigator.userAgentData?.platform || ''} ${navigator.platform || ''} ${navigator.userAgent}`;
  // A tablet of Apple calls itself a Mac; a Mac has no touch screen.
  if (/iPhone|iPad|iPod|Android/i.test(says) || /Mac/.test(says) && navigator.maxTouchPoints > 1) return 'phone';
  if (/Mac/i.test(says)) return 'mac';
  if (/Win/i.test(says)) return 'windows';
  if (/Linux|X11/i.test(says)) return 'linux';
  return 'other';
}

// Sending the page works even when only the installation command is available.
const here = computer();
if (here === 'phone') {
  const link = new URL('./', location.href).href;
  const first = get('get-first');
  const note = get('get-note');
  get('hero-tagline').hidden = true;
  get('hero-tagline-phone').hidden = false;
  get('hero-lead').hidden = true;
  get('get-status').hidden = true;
  first.replaceChildren(icon(SEND), 'Send the link to my computer');
  first.href = `mailto:?subject=${encodeURIComponent('My own Home')}&body=${encodeURIComponent(link)}`;
  first.addEventListener('click', async (event) => {
    if (!navigator.share) return;
    event.preventDefault();
    note.hidden = true;
    try {
      await navigator.share({ title: 'My own Home', url: link });
    } catch (error) {
      if (error?.name === 'AbortError') return;
      note.textContent = `Copy this address and open it on your computer. ${link}`;
      note.hidden = false;
    }
  });
}

function offer(found) {
  if (found?.schema !== 'elastos.home-downloads/v1') return;
  const files = Object.fromEntries(Object.entries(found.files || {}).filter(([, file]) => FILE.test(file?.name)));
  const at = (kind) => `./downloads/${files[kind].name}`;
  const linux = ['linux-amd64-deb', 'linux-arm64-deb', 'linux-amd64-tar.gz', 'linux-arm64-tar.gz'].filter((kind) => files[kind]);
  if (!files.mac && !linux.length) return;
  get('get').classList.add('has-download');
  if (here === 'phone') return;
  const first = get('get-first');
  const note = get('get-note');
  const name = (text, path) => first.replaceChildren(icon(path), text);
  const list = (open) => {
    get('get-files').hidden = !open;
    get('get-other').setAttribute('aria-expanded', open);
  };
  // No download for this computer: the command stays the way, as without one.
  const fits = { mac: files.mac, linux: linux.length }[here];
  if (!fits) {
    if (here === 'windows') tellMe(note, found, true);
    return;
  }
  get('get-status').hidden = true;
  get('hero-lead').hidden = true;
  get('get-steps').hidden = false;
  get('command-too').hidden = false;
  get('get-files').replaceChildren(...linux.map((kind) => {
    const line = document.createElement('li');
    const link = Object.assign(document.createElement('a'), { href: at(kind), textContent: kind.endsWith('deb') ? 'Ubuntu, Debian and their family' : 'Linux archive' });
    const chip = Object.assign(document.createElement('span'), { textContent: kind.includes('amd64') ? ' · Intel or AMD' : ' · ARM, such as Jetson' });
    line.append(link, chip);
    const help = document.createElement('div');
    help.textContent = kind.endsWith('.gz')
      ? 'Extract the archive. Open the ElastOS Home folder, run elastos-home-icon and press Install.'
      : 'Install the downloaded package. Open ElastOS Home from your apps and press Install.';
    line.append(help);
    return line;
  }));
  const other = get('get-other');
  other.hidden = !linux.length;
  other.addEventListener('click', () => list(get('get-files').hidden));

  if (here === 'linux') {
    get('get-check').textContent = 'Home comes signed by its maker, and is checked first.';
    name('Download for Linux', DOWN);
    first.href = '#get-files';
    first.addEventListener('click', (event) => { event.preventDefault(); list(true); get('get-files').querySelector('a').focus(); });
    other.hidden = true;
    note.textContent = files.mac ? 'On a Mac, open this page there.' : '';
    note.hidden = !files.mac;
    return;
  }
  name('Download for Mac', DOWN);
  first.href = at('mac');
  note.textContent = 'For Macs with Apple silicon. ';
  tellMe(note, found, false);
}

// Nobody can be told without a way to be told: the publisher names one.
function tellMe(note, found, windows) {
  note.hidden = false;
  const mail = /^[^\s@?&]+@[^\s@?&]+$/.test(found.tell_me || '') && found.tell_me;
  if (mail) {
    const subject = encodeURIComponent('Tell me when Home is ready for Windows');
    note.append(Object.assign(document.createElement('a'), { href: `mailto:${mail}?subject=${subject}`, textContent: 'Windows? Tell me when it is ready' }));
  } else if (windows) note.append('Windows is not ready yet.');
}

const downloads = document.createElement('script');
downloads.src = './downloads/home.js';
// Older sites that publish only the JSON list can still use it.
downloads.onerror = () => fetch('./downloads/home.json', { cache: 'no-cache' })
  .then((answer) => answer.ok ? answer.json() : null)
  .then(offer)
  .catch(() => {});
document.head.append(downloads);
