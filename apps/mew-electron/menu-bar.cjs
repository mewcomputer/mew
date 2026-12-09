const path = require('node:path');
const { app, Menu, Tray } = require('electron');

function installMenuBar(window, isQuitting) {
  const showWindow = () => {
    if (isQuitting() || window.isDestroyed()) return;
    if (window.isMinimized()) window.restore();
    window.show();
    window.focus();
  };
  const tray = new Tray(path.join(__dirname, 'mewTemplate.png'));
  tray.setToolTip('mew');
  const menu = Menu.buildFromTemplate([
    { id: 'open-mew', label: 'open mew', click: showWindow },
    { type: 'separator' },
    { id: 'quit-mew', label: 'quit mew', click: () => app.quit() },
  ]);
  tray.setContextMenu(menu);
  window.on('close', (event) => {
    if (isQuitting()) return;
    event.preventDefault();
    // keep the renderer and its browser guests alive with the support process.
    window.hide();
  });
  app.on('activate', showWindow);
  app.on('second-instance', showWindow);
  // retain the tray until explicit quit, including while the window is hidden.
  app.once('will-quit', () => tray.destroy());
  return { tray, menu };
}

module.exports = { installMenuBar };
