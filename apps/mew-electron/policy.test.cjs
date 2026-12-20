const { test } = require('node:test');
const assert = require('node:assert/strict');
const { parseRequest, isAppUrl, hostRequestAllowed, hostPermissionAllowed, contextMenuTemplate, guestContextMenuTemplate, guestRequestAllowed, browserProtection, debugEndpoint, canonicalUrl } = require('./policy.cjs');

test('host requests reject malformed, oversized and ambiguous input', () => {
  for (const value of [null, '{}', 'null', '{', JSON.stringify({ type: 'bootstrap', extra: true }), ' '.repeat(16385)]) {
    assert.throws(() => parseRequest(value));
  }
  assert.equal(parseRequest('{"type":"bootstrap"}').type, 'bootstrap');
  assert.deepEqual(parseRequest('{"type":"list_nodes"}'), { type: 'list_nodes' });
  assert.deepEqual(parseRequest('{"type":"add_node","payload":"computer.mew.mew://node","name":"Mac"}'), {
    type: 'add_node', payload: 'computer.mew.mew://node', name: 'Mac',
  });
  assert.deepEqual(parseRequest('{"type":"rename_node","nodeId":"n1","name":"Studio"}'), {
    type: 'rename_node', nodeId: 'n1', name: 'Studio',
  });
  assert.deepEqual(parseRequest('{"type":"remove_node","nodeId":"n1"}'), {
    type: 'remove_node', nodeId: 'n1',
  });
  assert.throws(() => parseRequest('{"type":"add_node","payload":""}'));
  assert.throws(() => parseRequest('{"type":"remove_node","nodeId":""}'));
  assert.equal(hostRequestAllowed('ws://127.0.0.1:41002/p1/p2/node/abc', {
    appUrl: 'mew://app/', daemonUrl: 'ws://127.0.0.1:41002/p1/p2',
  }), true);
  assert.equal(hostRequestAllowed('ws://127.0.0.1:41002/other/node/abc', {
    appUrl: 'mew://app/', daemonUrl: 'ws://127.0.0.1:41002/p1/p2',
  }), false);
});

test('browser updates validate identities, navigation and finite bounds', () => {
  const request = { type: 'browser_update', sessionId: 'session', tabId: 'tab', url: 'https://example.com/', rect: { x: 0, y: 1, width: 400, height: 600 }, visible: true };
  assert.deepEqual(parseRequest(JSON.stringify(request)), request);
  for (const change of [{ sessionId: '' }, { tabId: 1 }, { url: 'file:///etc/passwd' }, { url: 'https://u:p@example.com' }, { visible: 'yes' }, { rect: { ...request.rect, width: -1 } }]) {
    assert.throws(() => parseRequest(JSON.stringify({ ...request, ...change })));
  }
  assert.throws(() => parseRequest(JSON.stringify({ ...request, rect: { ...request.rect, width: null } })));
  assert.deepEqual(parseRequest(JSON.stringify({ type: 'browser_bind', sessionId: 's', tabId: 't', pageInstance: 'p', guestId: 42 })), { type: 'browser_bind', sessionId: 's', tabId: 't', pageInstance: 'p', guestId: 42 });
  assert.throws(() => parseRequest('{"type":"browser_bind","sessionId":"s","tabId":"t","pageInstance":"p","guestId":0}'));
});

test('only the exact local app origin is privileged', () => {
  const appUrl = 'http://127.0.0.1:41001/';
  assert.equal(isAppUrl('http://127.0.0.1:41001/chat/test', appUrl), true);
  for (const value of ['http://localhost:41001/', 'http://127.0.0.1:41002/', 'http://user@127.0.0.1:41001/', 'file:///app.html', 'garbage']) {
    assert.equal(isAppUrl(value, appUrl), false);
  }
  assert.equal(isAppUrl('mew://app/session/test', 'mew://app/'), true);
  for (const value of ['mew://other/', 'file:///app.html', 'https://app/', 'mew://user@app/']) {
    assert.equal(isAppUrl(value, 'mew://app/'), false);
  }
});

test('host session allows only sanitized clipboard writes for the app origin', () => {
  for (const origin of ['mew://app/', 'mew://app/session/test', 'mew://app']) {
    assert.equal(hostPermissionAllowed('clipboard-sanitized-write', origin, 'mew://app/'), true);
  }
  for (const origin of ['mew://other/', 'https://example.com/', '', undefined]) {
    assert.equal(hostPermissionAllowed('clipboard-sanitized-write', origin, 'mew://app/'), false);
  }
  for (const permission of ['clipboard-read', 'notifications', 'geolocation', 'media']) {
    assert.equal(hostPermissionAllowed(permission, 'mew://app/', 'mew://app/'), false);
  }
});

test('context menu shows copy and edit actions only when applicable', () => {
  assert.deepEqual(contextMenuTemplate({ isEditable: false, selectionText: '' }), []);
  assert.deepEqual(contextMenuTemplate({
    isEditable: false,
    selectionText: 'hello',
    editFlags: { canCopy: true, canSelectAll: true },
  }), [
    { role: 'copy', enabled: true },
    { type: 'separator' },
    { role: 'selectAll', enabled: true },
  ]);
  assert.deepEqual(contextMenuTemplate({
    isEditable: true,
    selectionText: '',
    editFlags: { canCut: false, canCopy: false, canPaste: true, canSelectAll: true },
  }), [
    { role: 'cut', enabled: false },
    { role: 'copy', enabled: false },
    { role: 'paste', enabled: true },
    { type: 'separator' },
    { role: 'selectAll', enabled: true },
  ]);
});

test('guest context menu offers navigation, edit/link actions, and Inspect Element', () => {
  const inspected = [];
  const copied = [];
  const menu = guestContextMenuTemplate(
    { x: 42, y: 84, linkURL: 'https://example.com/docs', selectionText: 'docs', isEditable: false },
    {
      canGoBack: true,
      canGoForward: false,
      onCopyLink: (url) => copied.push(url),
      onInspect: (x, y) => inspected.push([x, y]),
    },
  );
  assert.deepEqual(menu.map((item) => item.label || item.role || item.type), [
    'Back', 'Forward', 'Reload', 'separator', 'copy', 'separator', 'selectAll', 'separator', 'Copy Link Address', 'separator', 'Inspect Element',
  ]);
  assert.equal(menu[0].enabled, true);
  assert.equal(menu[1].enabled, false);
  menu.find((item) => item.label === 'Copy Link Address').click();
  menu.find((item) => item.label === 'Inspect Element').click();
  assert.deepEqual(copied, ['https://example.com/docs']);
  assert.deepEqual(inspected, [[42, 84]]);
});

test('shell context menu appends Inspect Element when onInspect is provided', () => {
  const inspected = [];
  const menu = contextMenuTemplate({ x: 10, y: 20, selectionText: '', isEditable: false }, {
    onInspect: (x, y) => inspected.push([x, y]),
  });
  assert.deepEqual(menu.map((item) => item.label), ['Inspect Element']);
  menu[0].click();
  assert.deepEqual(inspected, [[10, 20]]);
});

test('host requests allow CDN assets inside artifact iframes while blocking them in the main shell and protecting control ports', () => {
  const opts = {
    appUrl: 'mew://app/',
    daemonUrl: 'ws://127.0.0.1:41002/ws',
    protectedPorts: new Set(['41001', '41002', '41003']),
  };
  assert.equal(hostRequestAllowed('https://unpkg.com/three@0.170.0/build/three.module.js', {
    ...opts, isMainFrame: true, frameUrl: 'mew://app/',
  }), false);
  assert.equal(hostRequestAllowed('https://unpkg.com/three@0.170.0/build/three.module.js', {
    ...opts, isMainFrame: false, frameUrl: 'mew://app/artifacts/sess/art_1/index.html',
  }), true);
  assert.equal(hostRequestAllowed('https://fonts.googleapis.com/css2?family=Instrument+Sans', {
    ...opts, isMainFrame: false, frameUrl: 'mew://app/artifacts/sess/art_1/index.html',
  }), true);
  assert.equal(hostRequestAllowed('http://127.0.0.1:41002/ws', {
    ...opts, isMainFrame: false, frameUrl: 'mew://app/artifacts/sess/art_1/index.html',
  }), false);
  assert.equal(hostRequestAllowed('file:///etc/passwd', {
    ...opts, isMainFrame: false, frameUrl: 'mew://app/artifacts/sess/art_1/index.html',
  }), false);
});

test('guest traffic cannot reach host control ports through aliases or websockets', () => {
  const ports = new Set(['41001', '41002', '41003']);
  for (const host of ['127.0.0.1', 'localhost', '[::1]', '2130706433', 'untrusted.example']) {
    for (const protocol of ['http:', 'https:', 'ws:', 'wss:']) {
      assert.equal(guestRequestAllowed(`${protocol}//${host}:41002/path`, ports), false);
    }
  }
  for (const value of ['https://example.com/', 'http://127.0.0.1:42000/', 'wss://example.com/socket', 'data:image/png;base64,AA==', 'blob:https://example.com/123', 'about:blank']) {
    assert.equal(guestRequestAllowed(value, ports), true);
  }
  for (const value of ['file:///etc/passwd', 'javascript:alert(1)', 'devtools://devtools/', 'ftp://example.com/', 'garbage', 'https://user:password@example.com/']) {
    assert.equal(guestRequestAllowed(value, ports), false);
  }
  assert.equal(guestRequestAllowed('http://localhost/', new Set(['80'])), false);
  assert.equal(guestRequestAllowed('wss://localhost/', new Set(['443'])), false);
  assert.equal(guestRequestAllowed('data:text/plain,hello', new Set(['80', '443'])), true);
});

test('debugging endpoint accepts only an actual ephemeral port file', () => {
  assert.equal(debugEndpoint('43210\n/devtools/browser/abc\n'), 'http://127.0.0.1:43210');
  for (const value of ['', '0\n/devtools/browser/a', '65536\n/devtools/browser/a', '43210', 'abc\n/devtools/browser/a']) {
    assert.throws(() => debugEndpoint(value));
  }
});

test('daemon ports remain protected across aliases and standard ports disable browsing', () => {
  for (const daemon of ['wss://daemon.example/', 'ws://daemon.example/']) {
    const { ports, unavailable } = browserProtection('http://127.0.0.1:41001/', daemon, 'http://127.0.0.1:41003/');
    assert.match(unavailable, /browser.*unavailable/i);
    assert.equal(guestRequestAllowed(daemon, ports), false);
  }
  for (const daemon of ['ws://localhost.:41002/', 'ws://[::ffff:127.0.0.1]:41002/', 'ws://daemon.example:41002/']) {
    const { ports, unavailable } = browserProtection('http://127.0.0.1:41001/', daemon, 'http://127.0.0.1:41003/');
    assert.equal(unavailable, null);
    assert.equal(guestRequestAllowed('http://rebind.example:41002/', ports), false);
    assert.equal(guestRequestAllowed('ws://127.0.0.1:41002/', ports), false);
  }
});

test('the private relay port is protected alongside the underlying daemon', () => {
  const { ports, unavailable } = browserProtection(
    'http://127.0.0.1:41001/',
    'ws://daemon.example:41002/',
    'http://127.0.0.1:41003/',
    'ws://127.0.0.1:41004/private',
  );
  assert.equal(unavailable, null);
  assert.equal(guestRequestAllowed('ws://127.0.0.1:41004/', ports), false);
  assert.equal(guestRequestAllowed('ws://daemon.example:41002/', ports), false);
});

test('page urls use the serialization a webview src sends back', () => {
  assert.equal(canonicalUrl('https://example.com'), 'https://example.com/');
  assert.equal(canonicalUrl('https://example.com/a?b=1#c'), 'https://example.com/a?b=1#c');
  assert.equal(canonicalUrl('about:blank'), 'about:blank');
});
