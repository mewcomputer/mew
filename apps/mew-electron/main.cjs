const fs = require('node:fs');
const fsp = require('node:fs/promises');
const path = require('node:path');
const { parseRequest, isAppUrl, isArtifactUrl, hostRequestAllowed, hostPermissionAllowed, contextMenuTemplate, browserProtection, debugEndpoint } = require('./policy.cjs');
const { BrowserHost } = require('./browser.cjs');
const { startSupport } = require('./support.cjs');
const { installMenuBar } = require('./menu-bar.cjs');

async function start() {
  const { app, BrowserWindow, ipcMain, Menu, session, dialog, nativeTheme, protocol, net, shell } = require('electron');
  app.setName('mew Electron');
  app.enableSandbox();
  protocol.registerSchemesAsPrivileged([{ scheme: 'mew', privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true, corsEnabled: true } }]);
  if (process.env.MEW_ELECTRON_USER_DATA) app.setPath('userData', path.resolve(process.env.MEW_ELECTRON_USER_DATA));
  if (!app.requestSingleInstanceLock()) { app.quit(); return; }
  fs.mkdirSync(app.getPath('userData'), { recursive: true });
  const endpointFile = path.join(app.getPath('userData'), 'DevToolsActivePort');
  fs.rmSync(endpointFile, { force: true });
  app.commandLine.appendSwitch('remote-debugging-port', '0');
  app.commandLine.appendSwitch('remote-debugging-address', '127.0.0.1');

  let window;
  let browsers;
  let support;
  let stopping = false;
  let shutdownComplete = false;
  app.on('before-quit', (event) => {
    if (shutdownComplete) return;
    event.preventDefault();
    if (stopping) return;
    stopping = true;
    browsers?.shutdown();
    void Promise.resolve(support?.close()).finally(() => {
      shutdownComplete = true;
      app.quit();
    });
  });
  app.on('window-all-closed', () => app.quit());

  const bundledBinary = path.join(path.dirname(process.execPath), 'mew');
  const binary = process.env.MEW_DESKTOP_DAEMON_BINARY
    || (app.isPackaged ? bundledBinary : path.resolve(__dirname, '../../target/debug/mew'));
  support = await startSupport(binary, { onExit: (error) => {
    if (stopping) return;
    dialog.showErrorBox('mew desktop connection stopped', error.message);
    app.quit();
  } });
  await app.whenReady();
  let endpoint;
  for (let attempt = 0; attempt < 200; attempt++) {
    try { endpoint = debugEndpoint(await fsp.readFile(endpointFile, 'utf8')); break; }
    catch { await new Promise((resolve) => setTimeout(resolve, 25)); }
  }
  if (!endpoint) throw new Error('Chromium did not publish its local browser endpoint.');

  const appUrl = 'mew://app/';
  const daemonUrl = new URL(support.bootstrap.websocketUrl);
  const { ports, unavailable } = browserProtection(support.appUrl, support.bootstrap.daemonUrl, endpoint, daemonUrl);
  const hostSession = session.fromPartition('persist:mew-ui');
  const FORWARDED_REQUEST_HEADERS = ['accept', 'range', 'if-none-match', 'if-modified-since', 'cache-control'];
  hostSession.protocol.handle('mew', async (request) => {
    if (!isAppUrl(request.url, appUrl) || !['GET', 'HEAD', 'OPTIONS'].includes(request.method)) return new Response(null, { status: 403 });
    const source = new URL(request.url);
    const asset = new URL(support.appUrl);
    asset.pathname = source.pathname;
    asset.search = source.search;
    const forwardedHeaders = new Headers();
    for (const name of FORWARDED_REQUEST_HEADERS) {
      const value = request.headers.get(name);
      if (value) forwardedHeaders.set(name, value);
    }
    let upstream;
    try {
      upstream = await net.fetch(asset.href, { method: request.method, headers: forwardedHeaders });
    } catch {
      return new Response('Upstream UI host unavailable', { status: 502 });
    }
    if (source.pathname.startsWith('/artifacts/') || source.pathname.startsWith('/artifact-runtime/')) {
      const headers = new Headers(upstream.headers);
      if (!headers.has('access-control-allow-origin')) {
        headers.set('Access-Control-Allow-Origin', '*');
      }
      return new Response(upstream.body, {
        status: upstream.status,
        statusText: upstream.statusText,
        headers,
      });
    }
    return upstream;
  });
  hostSession.setPermissionRequestHandler((webContents, permission, callback, details) => {
    callback(hostPermissionAllowed(permission, details?.requestingUrl || webContents?.getURL?.(), appUrl));
  });
  hostSession.setPermissionCheckHandler((webContents, permission, requestingOrigin, details) => (
    hostPermissionAllowed(permission, requestingOrigin || details?.requestingUrl || webContents?.getURL?.(), appUrl)
  ));
  hostSession.on('will-download', (event) => event.preventDefault());
  window = new BrowserWindow({
    title: 'mew', width: 1440, height: 960, minWidth: 760, minHeight: 540,
    titleBarStyle: 'hidden', trafficLightPosition: { x: 14, y: 12 },
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#181818' : '#ffffff',
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'), session: hostSession,
      sandbox: true, contextIsolation: true, nodeIntegration: false, webviewTag: true,
    },
  });
  installMenuBar(window, () => stopping);
  const contents = window.webContents;
  hostSession.webRequest.onBeforeRequest((details, callback) => {
    let frame = details.frame;
    let frameUrl = frame?.url || '';
    const isMainFrame = !frame || frame === contents.mainFrame;
    while (frame && frame !== contents.mainFrame && !isArtifactUrl(frame.url, appUrl)) {
      frame = frame.parent;
      if (frame && frame !== contents.mainFrame) frameUrl = frame.url || frameUrl;
    }
    if (frame && frame !== contents.mainFrame && isArtifactUrl(frame.url, appUrl)) {
      frameUrl = frame.url;
    }
    const allowed = hostRequestAllowed(details.url, {
      appUrl,
      daemonUrl: daemonUrl.href,
      frameUrl,
      isMainFrame,
      protectedPorts: ports,
    });
    callback({ cancel: !allowed });
  });
  const sendFullscreen = (isFullscreen) => {
    if (!contents.isDestroyed()) contents.send('mew:event', { type: 'fullscreen', detail: Boolean(isFullscreen) });
  };
  window.on('enter-full-screen', () => sendFullscreen(true));
  window.on('leave-full-screen', () => sendFullscreen(false));
  const allowShellDevTools = !app.isPackaged || process.env.MEW_DESKTOP_DEVTOOLS === '1';
  contents.on('context-menu', (_event, params) => {
    const canInspect = allowShellDevTools;
    const template = contextMenuTemplate(params, canInspect ? {
      onInspect: (x, y) => {
        if (contents.isDestroyed()) return;
        if (!contents.isDevToolsOpened()) contents.openDevTools({ mode: 'detach' });
        contents.inspectElement(x, y);
      },
    } : {});
    if (template.length > 0) Menu.buildFromTemplate(template).popup({ window });
  });
  browsers = new BrowserHost(contents, session.fromPartition('persist:mew-browser'), endpoint, ports, unavailable);
  await browsers.listen();
  const openExternalIfHttp = (url) => {
    try {
      const parsed = new URL(url);
      if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
        void shell.openExternal(parsed.href);
      }
    } catch {
      // Ignore invalid URLs.
    }
  };
  contents.setWindowOpenHandler(({ url }) => {
    if (!isAppUrl(url, appUrl)) openExternalIfHttp(url);
    return { action: 'deny' };
  });
  for (const name of ['will-navigate', 'will-frame-navigate', 'will-redirect']) {
    contents.on(name, (event) => {
      if (!isAppUrl(event.url, appUrl)) {
        event.preventDefault();
        if (name === 'will-navigate') openExternalIfHttp(event.url);
      }
    });
  }
  contents.on('did-start-navigation', (_event, _url, inPlace, mainFrame) => {
    if (mainFrame && !inPlace) browsers.dispose();
  });
  contents.on('render-process-gone', (_event, details) => {
    if (stopping) return;
    browsers.dispose();
    dialog.showErrorBox('mew interface stopped', `The interface stopped (${details.reason}). Restart mew to reconnect to your chats.`);
    app.quit();
  });
  ipcMain.handle('mew:query', async (event, value) => {
    if (event.sender !== contents || event.senderFrame !== contents.mainFrame || !isAppUrl(event.senderFrame.url, appUrl)) {
      throw new Error('Untrusted host request.');
    }
    const request = parseRequest(value);
    switch (request.type) {
      case 'bootstrap': return { ...await support.request(request), browserMode: 'electron' };
      case 'set_theme':
      case 'list_nodes':
      case 'add_node':
      case 'rename_node':
      case 'remove_node':
        return support.request(request);
      case 'browser_update': return browsers.update(request);
      case 'browser_bind': return browsers.bind(request);
      case 'browser_close': return browsers.close(request);
    }
  });
  const menuAction = (action) => () => {
    if (!contents.isDestroyed()) contents.send('mew:event', { type: 'menu', detail: action });
  };
  Menu.setApplicationMenu(Menu.buildFromTemplate([
    { role: 'appMenu' },
    { label: 'File', submenu: [
      { label: 'New chat', accelerator: 'CmdOrCtrl+N', click: menuAction('new-chat') },
      { label: 'New tab', accelerator: 'CmdOrCtrl+T', click: menuAction('new-tab') },
      { type: 'separator' },
      { label: 'Close Tab', accelerator: 'CmdOrCtrl+W', click: menuAction('close-tab') },
      { label: 'Close Window', role: 'close', accelerator: 'CmdOrCtrl+Shift+W' },
    ] },
    { role: 'editMenu' },
    { label: 'View', submenu: [
      { role: 'reload' },
      { role: 'forceReload' },
      { type: 'separator' },
      { role: 'resetZoom' },
      { role: 'zoomIn' },
      { role: 'zoomOut' },
      { type: 'separator' },
      { label: 'Search chats', accelerator: 'CmdOrCtrl+K', click: menuAction('search') },
      { label: 'Toggle sidebar', accelerator: 'CmdOrCtrl+B', click: menuAction('toggle-sidebar') },
      { label: 'Toggle workbench', accelerator: 'CmdOrCtrl+Shift+B', click: menuAction('toggle-workbench') },
      { type: 'separator' },
      { label: 'Toggle Browser Developer Tools', accelerator: 'CmdOrCtrl+Shift+I', click: () => {
        browsers?.toggleDevTools();
      } },
      // Debugging the shell needs the real inspector, and a packaged build has
      // no other way in. Packaged apps get it on request instead of by default.
      ...(app.isPackaged && process.env.MEW_DESKTOP_DEVTOOLS !== '1' ? [] : [
        { label: 'Toggle Developer Tools', accelerator: 'CmdOrCtrl+Alt+I', click: () => {
          if (contents.isDestroyed()) return;
          if (contents.isDevToolsOpened()) contents.closeDevTools();
          else contents.openDevTools({ mode: 'detach' });
        } },
      ]),
      { type: 'separator' },
      { role: 'togglefullscreen' },
    ] },
    { role: 'windowMenu' },
  ]));
  await window.loadURL(appUrl);
  console.log(JSON.stringify({ host: 'electron', packaged: app.isPackaged, pid: process.pid, appUrl }));
}

start().catch(async (error) => {
  console.error(error.message);
  const { app, dialog } = require('electron');
  await app.whenReady().catch(() => {});
  if (app.isReady()) dialog.showErrorBox('Could not start mew', error.message);
  app.quit();
});
