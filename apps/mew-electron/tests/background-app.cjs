const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const net = require('node:net');
const { app } = require('electron');

let beforeQuit = 0;
let ownedPids = [];
const fail = (error) => { console.error(error); process.exitCode = 1; app.quit(); };
const timer = setTimeout(() => fail(new Error('production background test timed out')), 30000);
app.on('before-quit', () => { beforeQuit++; });
app.on('browser-window-created', (_event, window) => {
  window.webContents.once('did-finish-load', () => { void check(window).catch(fail); });
});

function processTable() {
  return execFileSync('/bin/ps', ['-axo', 'pid=,ppid=,command='], { encoding: 'utf8' }).split('\n')
    .map((line) => /^\s*(\d+)\s+(\d+)\s+(.*)$/.exec(line)).filter(Boolean)
    .map((match) => ({ pid: Number(match[1]), parent: Number(match[2]), command: match[3] }));
}

async function bootstrap(contents) {
  return JSON.parse(await contents.executeJavaScript(`new Promise((resolve, reject) => {
    window.mewQuery({ request: JSON.stringify({ type: 'bootstrap' }), onSuccess: resolve, onFailure: (_code, message) => reject(new Error(message)) });
  })`));
}

async function check(window) {
  const contents = window.webContents;
  const table = processTable();
  const support = table.find((entry) => entry.parent === process.pid && entry.command.includes(' desktop-host'));
  assert.ok(support, 'the production app must own a real support subprocess');
  const daemon = table.find((entry) => entry.parent === support.pid && entry.command.includes(' daemon '));
  assert.ok(daemon, 'the support process must own its isolated daemon');
  ownedPids = [support.pid, daemon.pid];
  const initial = await bootstrap(contents);
  await contents.executeJavaScript('window.backgroundSentinel = 42');
  const hidden = new Promise((resolve) => window.once('hide', resolve));
  window.close();
  await hidden;
  assert.equal(window.isVisible(), false);
  assert.equal(window.isDestroyed(), false);
  assert.equal(beforeQuit, 0);
  for (const pid of ownedPids) process.kill(pid, 0);
  assert.equal(await contents.executeJavaScript('window.backgroundSentinel'), 42);
  // ipc still round-trips through the real support process while hidden.
  assert.equal((await bootstrap(contents)).daemonUrl, initial.daemonUrl);
  const url = new URL(initial.daemonUrl);
  await new Promise((resolve, reject) => {
    const socket = net.createConnection({ host: url.hostname, port: Number(url.port) });
    socket.setTimeout(3000, () => socket.destroy(new Error('daemon is unreachable while hidden')));
    socket.once('error', reject);
    socket.once('connect', () => { socket.destroy(); resolve(); });
  });
  app.on('will-quit', () => {
    try {
      assert.equal(beforeQuit, 3, 'repeated quit requests must wait for cleanup before final quit');
      assert.equal(window.isDestroyed(), true);
      for (const pid of ownedPids) assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
      clearTimeout(timer);
      console.log('MEW_BACKGROUND_APP_PASSED');
    } catch (error) { console.error(error); process.exitCode = 1; }
  });
  app.quit();
  app.quit();
}

require('../main.cjs');
