function object(value, keys) {
  return value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).every((key) => keys.includes(key));
}

function identity(value) {
  return typeof value === 'string' && value.trim().length > 0 && Buffer.byteLength(value) <= 256;
}

function navigationUrl(value) {
  if (typeof value !== 'string' || value.length > 8192 || /\s/.test(value)) return false;
  try {
    const url = new URL(value);
    return value === 'about:blank' || (['http:', 'https:'].includes(url.protocol) && !url.username && !url.password);
  } catch { return false; }
}

function parseRequest(value) {
  if (typeof value !== 'string' || Buffer.byteLength(value) > 16384) throw new Error('Invalid host request.');
  const request = JSON.parse(value);
  let valid = false;
  switch (request?.type) {
    case 'bootstrap':
      valid = object(request, ['type']);
      break;
    case 'set_theme':
      valid = object(request, ['type', 'themeMode', 'lightTheme', 'darkTheme'])
        && ['system', 'light', 'dark'].includes(request.themeMode)
        && identity(request.lightTheme) && identity(request.darkTheme);
      break;
    case 'list_nodes':
      valid = object(request, ['type']);
      break;
    case 'add_node':
      valid = object(request, ['type', 'payload', 'name'])
        && typeof request.payload === 'string' && request.payload.trim().length > 0
        && Buffer.byteLength(request.payload) <= 4096
        && (request.name === undefined || (typeof request.name === 'string' && Buffer.byteLength(request.name) <= 256));
      break;
    case 'rename_node':
      valid = object(request, ['type', 'nodeId', 'name'])
        && identity(request.nodeId) && identity(request.name);
      break;
    case 'remove_node':
      valid = object(request, ['type', 'nodeId']) && identity(request.nodeId);
      break;
    case 'browser_close':
      valid = object(request, ['type', 'sessionId', 'tabId']) && identity(request.sessionId) && identity(request.tabId);
      break;
    case 'browser_bind':
      valid = object(request, ['type', 'sessionId', 'tabId', 'pageInstance', 'guestId'])
        && identity(request.sessionId) && identity(request.tabId) && identity(request.pageInstance)
        && Number.isSafeInteger(request.guestId) && request.guestId > 0;
      break;
    case 'browser_update': {
      const rect = request.rect;
      valid = object(request, ['type', 'sessionId', 'tabId', 'url', 'rect', 'visible', 'interactive'])
        && identity(request.sessionId) && identity(request.tabId) && navigationUrl(request.url)
        && typeof request.visible === 'boolean' && (request.interactive === undefined || typeof request.interactive === 'boolean')
        && object(rect, ['x', 'y', 'width', 'height']) && ['x', 'y', 'width', 'height'].every((key) => Number.isFinite(rect[key]))
        && rect.width >= 0 && rect.height >= 0 && (!request.visible || (rect.width > 0 && rect.height > 0));
      break;
    }
  }
  if (!valid) throw new Error('Invalid host request.');
  return request;
}

function isAppUrl(value, appUrl) {
  try {
    const url = new URL(value);
    const app = new URL(appUrl);
    return url.protocol === app.protocol && url.host === app.host && !url.username && !url.password;
  } catch { return false; }
}

function isArtifactUrl(value, appUrl) {
  if (!isAppUrl(value, appUrl)) return false;
  try {
    return new URL(value).pathname.startsWith('/artifacts/');
  } catch { return false; }
}

function isRelayUrl(value, daemonUrl) {
  try {
    const url = new URL(value);
    const base = new URL(daemonUrl);
    if (url.protocol !== base.protocol || url.host !== base.host || url.username || url.password) {
      return false;
    }
    return url.pathname === base.pathname || url.pathname.startsWith(`${base.pathname}/`);
  } catch { return false; }
}

function hostRequestAllowed(value, { appUrl, daemonUrl, frameUrl = '', isMainFrame = true, protectedPorts = new Set() }) {
  try {
    if (isAppUrl(value, appUrl) || isRelayUrl(value, daemonUrl) || ['data:', 'blob:', 'devtools:'].includes(new URL(value).protocol)) {
      return true;
    }
    if (!isMainFrame && isArtifactUrl(frameUrl, appUrl)) {
      return guestRequestAllowed(value, protectedPorts);
    }
    return false;
  } catch { return false; }
}

function hostPermissionAllowed(permission, originOrUrl, appUrl) {
  return permission === 'clipboard-sanitized-write' && isAppUrl(originOrUrl, appUrl);
}

function contextMenuTemplate(params, options = {}) {
  const items = [];
  if (params?.isEditable) {
    items.push(
      { role: 'cut', enabled: Boolean(params.editFlags?.canCut) },
      { role: 'copy', enabled: Boolean(params.editFlags?.canCopy) },
      { role: 'paste', enabled: Boolean(params.editFlags?.canPaste) },
      { type: 'separator' },
      { role: 'selectAll', enabled: Boolean(params.editFlags?.canSelectAll) },
    );
  } else if (params?.selectionText) {
    items.push(
      { role: 'copy', enabled: Boolean(params.editFlags?.canCopy ?? true) },
      { type: 'separator' },
      { role: 'selectAll', enabled: Boolean(params.editFlags?.canSelectAll ?? true) },
    );
  }
  if (options.onInspect) {
    if (items.length > 0) items.push({ type: 'separator' });
    items.push({ label: 'Inspect Element', click: () => options.onInspect(params?.x ?? 0, params?.y ?? 0) });
  }
  return items;
}

function guestContextMenuTemplate(params, options = {}) {
  const { canGoBack = false, canGoForward = false, onBack, onForward, onReload, onCopyLink, onInspect } = options;
  const items = [
    { label: 'Back', enabled: Boolean(canGoBack), click: onBack },
    { label: 'Forward', enabled: Boolean(canGoForward), click: onForward },
    { label: 'Reload', click: onReload },
  ];
  const editItems = contextMenuTemplate(params);
  if (editItems.length > 0) {
    items.push({ type: 'separator' }, ...editItems);
  }
  if (params?.linkURL) {
    items.push({ type: 'separator' }, { label: 'Copy Link Address', click: () => onCopyLink?.(params.linkURL) });
  }
  items.push(
    { type: 'separator' },
    { label: 'Inspect Element', click: () => onInspect?.(params?.x ?? 0, params?.y ?? 0) },
  );
  return items;
}

function endpointPort(url) {
  return url.port || (['https:', 'wss:'].includes(url.protocol) ? '443' : '80');
}

function browserProtection(appUrl, daemonUrl, debugUrl, relayUrl) {
  const daemon = new URL(daemonUrl);
  const daemonPort = endpointPort(daemon);
  const ports = new Set([endpointPort(new URL(appUrl)), daemonPort, endpointPort(new URL(debugUrl))]);
  if (relayUrl) ports.add(endpointPort(new URL(relayUrl)));
  const unavailable = ['80', '443'].includes(daemonPort)
    ? `The browser is unavailable while the daemon uses port ${daemonPort}. Connect to a daemon on another port to use browser tabs.`
    : null;
  return { ports, unavailable };
}

function guestRequestAllowed(value, protectedPorts) {
  try {
    const url = new URL(value);
    const port = endpointPort(url);
    if (url.username || url.password || (['http:', 'https:', 'ws:', 'wss:'].includes(url.protocol) && protectedPorts.has(port))) return false;
    return ['http:', 'https:', 'ws:', 'wss:', 'data:', 'blob:'].includes(url.protocol) || value === 'about:blank';
  } catch { return false; }
}

// `<webview src>` is a reflected URL attribute, so Electron serializes it before
// handing it to `will-attach-webview`: "https://a.com" arrives as "https://a.com/".
// Pages are stored in that same serialization so the guest can match its permit.
function canonicalUrl(value) {
  return new URL(value).href;
}

function debugEndpoint(contents) {
  const [value, path] = contents.trim().split('\n');
  const port = Number(value);
  if (!Number.isInteger(port) || port < 1 || port > 65535 || !path?.startsWith('/devtools/browser/')) {
    throw new Error('Invalid Chromium debugging endpoint.');
  }
  return `http://127.0.0.1:${port}`;
}

module.exports = { parseRequest, isAppUrl, isArtifactUrl, hostRequestAllowed, hostPermissionAllowed, contextMenuTemplate, guestContextMenuTemplate, guestRequestAllowed, browserProtection, navigationUrl, canonicalUrl, debugEndpoint };
