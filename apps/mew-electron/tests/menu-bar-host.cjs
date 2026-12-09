const assert = require('node:assert/strict');
const { app, BrowserWindow } = require('electron');
const { installMenuBar } = require('../menu-bar.cjs');

app.setPath('userData', process.argv[2]);
app.enableSandbox();
let quitting = false;
let window;
let tray;
let quitCount = 0;
let allClosedCount = 0;
const timer = setTimeout(() => { console.error('menu-bar test timed out'); app.exit(1); }, 20000);
app.on('window-all-closed', () => { allClosedCount++; });
app.on('before-quit', () => { quitting = true; quitCount++; });

async function run() {
  await app.whenReady();
  window = new BrowserWindow({ width: 400, height: 300, webPreferences: { sandbox: true } });
  const installed = installMenuBar(window, () => quitting);
  tray = installed.tray;
  const menu = installed.menu;
  assert.equal(tray.isDestroyed(), false);
  assert.ok(tray.getBounds().width > 0, 'the menu-bar icon must have a native item');
  await window.loadURL('data:text/html,<textarea id="draft">retained draft</textarea>');
  const contents = window.webContents;
  const id = contents.id;
  await contents.executeJavaScript('window.retainedState = { value: 42 }');

  async function closeAndReopen(reopen) {
    const hidden = new Promise((resolve) => window.once('hide', resolve));
    window.close();
    await hidden;
    assert.equal(window.isVisible(), false);
    assert.equal(window.isDestroyed(), false);
    assert.equal(contents.isDestroyed(), false);
    assert.equal(quitCount, 0);
    assert.equal(allClosedCount, 0);
    assert.equal(await contents.executeJavaScript('window.retainedState.value'), 42);
    reopen();
    assert.equal(window.isVisible(), true);
    assert.equal(window.webContents.id, id);
    assert.equal(await contents.executeJavaScript('document.querySelector("#draft").value'), 'retained draft');
  }

  await closeAndReopen(() => menu.getMenuItemById('open-mew').click());
  await closeAndReopen(() => app.emit('activate'));
  await closeAndReopen(() => app.emit('second-instance'));
  const minimized = new Promise((resolve) => window.once('minimize', resolve));
  window.minimize();
  await minimized;
  const restored = new Promise((resolve) => window.once('restore', resolve));
  menu.getMenuItemById('open-mew').click();
  await restored;
  assert.equal(window.isMinimized(), false);
  assert.equal(window.isVisible(), true);

  // explicit quit must work even with the window already hidden.
  const hidden = new Promise((resolve) => window.once('hide', resolve));
  window.close();
  await hidden;
  app.on('will-quit', () => {
    try {
      assert.equal(quitCount, 1);
      assert.equal(window.isDestroyed(), true);
      assert.equal(contents.isDestroyed(), true);
      assert.equal(tray.isDestroyed(), true);
      // electron skips window-all-closed during app.quit().
      assert.equal(allClosedCount, 0);
      clearTimeout(timer);
      console.log('MEW_MENU_BAR_PASSED');
    } catch (error) { console.error(error); app.exit(1); }
  });
  menu.getMenuItemById('quit-mew').click();
}

run().catch((error) => { console.error(error); app.exit(1); });
