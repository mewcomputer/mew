const assert = require('node:assert/strict');
const { test } = require('node:test');
const { spawn } = require('node:child_process');
const { mkdtemp, mkdir, writeFile, rm } = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');

async function runFixture(t, filename, production = false) {
  require.resolve('./menu-bar.cjs');
  const root = await mkdtemp(path.join(os.tmpdir(), 'mew-electron-menu-bar-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const env = { ...process.env, ELECTRON_RUN_AS_NODE: undefined };
  if (production) {
    for (const [key, directory] of Object.entries({
      MEW_CONFIG_DIR: 'config', MEW_DATA_DIR: 'data', MEW_CACHE_DIR: 'cache', MEW_SESSION_DIR: 'sessions',
    })) {
      env[key] = path.join(root, directory);
      await mkdir(env[key]);
    }
    await writeFile(path.join(env.MEW_CACHE_DIR, 'catalog.json'), '{}');
    // desktop-host defaults to shared port 25566; never attach to the user's daemon.
    const server = net.createServer();
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    await new Promise((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
    Object.assign(env, {
      MEW_ELECTRON_USER_DATA: path.join(root, 'electron'), MEW_SKIP_LOGIN_SHELL_ENV: '1',
      MEW_DESKTOP_DAEMON_BINARY: path.resolve(__dirname, '../../target/debug/mew'),
      MEW_DESKTOP_DAEMON_PORT: String(port), MEW_DESKTOP_DAEMON_URL: undefined, MEW_DESKTOP_REMOTE: undefined,
    });
  }
  const child = spawn(require('electron'), [path.join(__dirname, 'tests', filename), root], {
    cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'], signal: t.signal, killSignal: 'SIGKILL',
  });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (chunk) => { stdout += chunk; });
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  const code = await new Promise((resolve, reject) => {
    child.once('close', resolve);
    child.once('error', reject);
  });
  assert.equal(code, 0, `${stdout}\n${stderr}`);
  return `${stdout}\n${stderr}`;
}

test('close retains the real Electron window; menu, dock and relaunch reopen it; quit exits', {
  skip: process.platform !== 'darwin', timeout: 30000,
}, async (t) => {
  assert.match(await runFixture(t, 'menu-bar-host.cjs'), /MEW_MENU_BAR_PASSED/);
});

test('production close keeps the real daemon reachable; explicit quit waits for owned processes to exit', {
  skip: process.platform !== 'darwin' || process.env.MEW_ELECTRON_NATIVE_APP_TESTS !== '1', timeout: 45000,
}, async (t) => {
  assert.match(await runFixture(t, 'background-app.cjs', true), /MEW_BACKGROUND_APP_PASSED/);
});
