<?php

// The e2e app: the page runs every bridge call, PHP every control call, and the results land in E2E_REPORT.

use Phpxe\Desktop\Desktop;

$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
$report = getenv('E2E_REPORT');
$add = function (string $key, mixed $value) use ($report) {
    $fp = fopen($report . '.lock', 'c');
    flock($fp, LOCK_EX);
    $all = is_file($report) ? json_decode(file_get_contents($report), true) : [];
    $all[$key] = $value;
    file_put_contents($report, json_encode($all, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES));
    flock($fp, LOCK_UN);
};

if ($path === '/report') {
    foreach (json_decode(file_get_contents('php://input'), true) as $k => $v)
        $add("js.$k", $v);
    exit('ok');
}
if ($path === '/php') {
    $r = [];
    $r['isDesktop'] = Desktop::IsDesktop();
    $r['dataDir'] = Desktop::DataDir() === getenv('PHPXE_DATA');
    $r['profile'] = Desktop::Profile();
    $r['profileDir'] = Desktop::ProfileDir() === null || (is_dir(Desktop::ProfileDir()) && Desktop::ProfileDir() === Desktop::DataDir('profiles/' . Desktop::Profile()));
    $r['appFile'] = Desktop::AppFile() !== null && is_file(Desktop::AppFile()) && Desktop::AppFile() === getenv('PHPXE_APP_FILE');
    $r['args'] = Desktop::Args();
    Desktop::SetClipboard('from php');
    $r['clipboard'] = Desktop::GetClipboard();
    $r['windows'] = array_column(Desktop::Windows(), 'label');
    Desktop::SetTitle('Title from PHP');
    Desktop::Emit('hello', ['from' => 'php']);
    try { Desktop::Call('nope'); } catch (\Phpxe\Desktop\DesktopException $e) { $r['unknown'] = $e->getMessage(); }
    $bad = @stream_socket_client('unix://' . getenv('PHPXE_CONTROL'));
    fwrite($bad, json_encode(['token' => 'wrong', 'cmd' => 'app.info']) . "\n");
    $r['wrongToken'] = json_decode(fgets($bad), true)['error'] ?? null;
    // A program started on its own: it runs (the file appears) and its pid is real.
    $mark = Desktop::DataDir('files') . '/started.txt';
    @unlink($mark);
    $pid = Desktop::Start('/bin/sh', ['-c', 'echo "$$" > "$1"', 'sh', $mark], Desktop::DataDir('files'));
    for ($i = 0; $i < 50 && !is_file($mark); $i++)
        usleep(100000);
    $r['start'] = $pid > 0 && is_file($mark) && (int)trim((string)file_get_contents($mark)) === $pid;
    try { Desktop::Start('/nowhere/such-program'); } catch (\Phpxe\Desktop\DesktopException $e) { $r['startMissing'] = $e->getMessage(); }
    file_put_contents(Desktop::DataDir('files') . '/hello.txt', 'mounted');
    file_put_contents(Desktop::DataDir('files') . '/page.html', '<script>parent.postMessage("ran", "*")</script>');
    $add('php', $r);
    header('Content-Type: application/json');
    exit(json_encode($r));
}
if ($path === '/ask') { // a message box from PHP
    header('Content-Type: application/json');
    exit(json_encode(Desktop::Message('From PHP?', ['title' => 'e2e ask', 'buttons' => 'okcancel'])));
}
if ($path === '/tabs') {
    // A bar page: it reports what its views tell it, so the main page can check the events arrived.
    echo '<!doctype html><title>Tabs</title><p>tabs</p><script>
      const seen = {};
      for (const n of ["view.title", "view.url", "view.loading", "view.newWindow", "window.shortcut"]) phpxe.on(n, (d) => { (seen[n] ||= []).push(d); });
      window.e2eSeen = () => seen;
    </script>';
    exit;
}
if ($path === '/second') {
    echo '<!doctype html><title>Second</title><p>second</p><script>
      phpxe.window.list().then(l => fetch("/report", {method: "POST", body: JSON.stringify({secondWindow: {label: phpxe.label, windows: l.map(w => w.label)}})}))
        .then(() => phpxe.window.close());
    </script>';
    exit;
}
?><!doctype html>
<title>e2e</title>
<p id="s">running</p>
<script>
(async () => {
  const r = {};
  const t = async (k, f) => { document.getElementById('s').textContent = 'at ' + k; try { r[k] = await f(); } catch (e) { r[k] = 'ERROR ' + e.message; } };
  r.origin = location.origin;
  r.cookieHidden = document.cookie.indexOf('phpxe_token') === -1;
  r.query = location.search;
  await t('info', () => phpxe.app.info().then(i => ({id: i.id, dev: i.dev, hasData: !!i.data, profile: i.profile, class: i.class, file: typeof i.file === 'string' && i.file.length > 0})));
  await t('clipboard', async () => { await phpxe.clipboard.write('from js'); return phpxe.clipboard.read(); });
  // A frame (here a sandboxed one: another origin) reaches the same message handler, but without the window's key
  // its command is ignored: the clipboard keeps what the page wrote.
  await t('framedCall', async () => {
    const f = document.createElement('iframe');
    f.setAttribute('sandbox', 'allow-scripts');
    f.srcdoc = '<script>try { window.webkit.messageHandlers.ipc.postMessage(JSON.stringify({id: 1, cmd: "clipboard.write", args: {text: "from a frame"}})); } catch (e) {}<\/script>';
    document.body.append(f);
    await new Promise(ok => setTimeout(ok, 500));
    window.webkit.messageHandlers.ipc.postMessage(JSON.stringify({id: 2, cmd: 'clipboard.write', args: {text: 'without the key'}}));
    await new Promise(ok => setTimeout(ok, 300));
    f.remove();
    return phpxe.clipboard.read();
  });
  let got = null;
  phpxe.on('hello', d => { got = d; });
  await t('php', () => fetch('/php').then(x => x.json()).then(x => x.windows));
  await new Promise(ok => setTimeout(ok, 300));
  r.event = got;
  r.title = document.title;
  await t('shellFile', () => phpxe.shell.open('/etc/hostname').then(() => 'opened'));
  await t('shellStart', () => phpxe.call('shell.start', {program: '/bin/true'}).then(() => 'started'));
  await t('devtools', () => phpxe.window.devtools().then(() => 'opened'));
  await t('openOther', () => phpxe.window.open('https://example.com/'));
  await t('mount', () => fetch('/files/hello.txt').then(x => x.text()));
  await t('mountRange', () => fetch('/files/hello.txt', {headers: {Range: 'bytes=1-3'}}).then(async x => x.status + ' ' + await x.text()));
  await t('mountHtml', () => fetch('/files/page.html').then(x => x.headers.get('content-security-policy')));
  await t('dotFile', () => fetch('/.hidden').then(x => x.text()).then(x => x.trim() === 'not served' ? 'LEAKED' : 'not a file'));
  await t('mountEscape', () => fetch('/files/..%2f..%2f..%2fetc/passwd').then(x => x.status));
  await t('phpSource', () => fetch('/index.php').then(x => x.text()).then(x => x.includes(['$add', '= function'].join(' ')) ? 'LEAKED' : 'run'));
  await t('second', () => phpxe.window.open('/second', {label: 'two', width: 400, height: 300}));
  await new Promise(ok => setTimeout(ok, 2500));
  await t('afterClose', () => phpxe.window.list().then(l => l.map(w => w.label)));
  // A desktop window (a widget): listed as one, placed and moved by label, never the window "showing the app" picks.
  await t('desktopWindow', async () => {
    await phpxe.window.open('/files/hello.txt', {label: 'widget', desktop: true, width: 180, height: 120, x: 40, y: 50});
    await new Promise(ok => setTimeout(ok, 800));
    await phpxe.window.move(70, 90, {label: 'widget'});
    await phpxe.window.setLayer('above', {label: 'widget'});
    await new Promise(ok => setTimeout(ok, 500));
    const b = await phpxe.window.bounds({label: 'widget'});
    const l = await phpxe.window.list();
    await phpxe.window.close({label: 'widget'});
    return {desktop: l.find(w => w.label === 'widget')?.desktop, size: [b.width, b.height]};
  });
  await t('badLayer', () => phpxe.window.setLayer('sideways'));
  // Another site in a window of its own (a web project's server): only with browser, only http(s).
  const elsewhere = `http://localhost:${location.port}/files/hello.txt`;
  await t('browserWindow', async () => {
    await phpxe.window.open(elsewhere, {label: 'site', browser: true, width: 400, height: 300});
    const l = await phpxe.window.list();
    await phpxe.window.close({label: 'site'});
    return {browser: l.find(w => w.label === 'site')?.browser, own: l.find(w => w.label === 'main')?.browser};
  });
  // Views: tabs under a bar page. A window without a bar has no room for them; only web pages go in one.
  await t('viewNoBar', () => phpxe.view.open(elsewhere));
  await t('views', async () => {
    await phpxe.window.open('/tabs', {label: 'tabs', bar: 40, width: 500, height: 400, shortcuts: ['ctrl+t', 'ctrl+shift+tab', 'alt+left']});
    const v = await phpxe.view.open(elsewhere, {label: 'tabs'});
    const v2 = await phpxe.view.open('about:blank', {label: 'tabs', show: false});
    let list = await phpxe.view.list({label: 'tabs'});
    const loaded = async () => { for (let i = 0; i < 50; i++) { const l = await phpxe.view.list({label: 'tabs'}); const x = l.find(w => w.view === v); if (x && !x.loading && x.url.endsWith('/files/hello.txt')) return x; await new Promise(r => setTimeout(r, 100)); } return null; };
    const first = await loaded();
    await phpxe.view.close(v2);
    const after = await phpxe.view.list({label: 'tabs'});
    const windows = await phpxe.window.list();
    await phpxe.view.load(v, 'about:blank');
    await phpxe.view.close(v);
    const none = await phpxe.view.list({label: 'tabs'});
    return {two: list.length, ids: list.map(w => w.view).sort(), shown: list.find(w => w.view === v)?.shown, hidden: list.find(w => w.view === v2)?.shown,
      url: first?.url.endsWith('/files/hello.txt'), loaded: first ? !first.loading : null, canGoBack: first?.canGoBack,
      afterClose: after.map(w => w.view), windowViews: windows.find(w => w.label === 'tabs')?.views, none: none.length};
  });
  await t('viewFile', () => phpxe.view.open('file:///etc/passwd', {label: 'tabs'}));
  await t('viewGone', () => phpxe.view.show('view-999'));
  await t('badShortcut', () => phpxe.window.open('/tabs', {label: 'bad', bar: 30, shortcuts: ['ctrl+']}));
  await t('badBar', () => phpxe.window.open('/tabs', {label: 'bad', bar: 'tall'}));
  await phpxe.window.close({label: 'tabs'});
  // A plain window (the app's first) gets a bar and views through setBar; 0 can't give one.
  await t('setBarPlain', async () => {
    await phpxe.window.open('/tabs', {label: 'plain', width: 500, height: 400});
    const refused = await phpxe.view.open(elsewhere, {label: 'plain'}).then(() => 'opened', (e) => e.message);
    await phpxe.window.setBar(36, {label: 'plain'});
    await phpxe.window.setShortcuts(['ctrl+t', 'f5'], {label: 'plain'});
    const badKeys = await phpxe.window.setShortcuts(['ctrl+'], {label: 'plain'}).then(() => 'took it', (e) => e.message);
    const v = await phpxe.view.open('about:blank', {label: 'plain'});
    const n = (await phpxe.view.list({label: 'plain'})).length;
    await phpxe.window.close({label: 'plain'});
    return {refused: refused.startsWith('the window "plain" has no bar'), opened: typeof v === 'string', n, badKeys};
  });
  await t('elsewhereRefused', () => phpxe.window.open(elsewhere, {label: 'nope'}));
  await t('browserFileRefused', () => phpxe.window.open('file:///etc/passwd', {label: 'nope', browser: true}));
  // Message boxes, file pickers and a notification (tests/e2e/session.sh answers them by their titles).
  await t('messageYes', () => phpxe.dialog.message('Yes?', {title: 'e2e yes', buttons: 'yesno', kind: 'warning'}));
  await t('messageNo', () => phpxe.dialog.message('No?', {title: 'e2e no', buttons: 'yesno'}));
  await t('messagePhp', () => fetch('/ask').then((a) => a.json()));
  await t('pickCancel', () => phpxe.dialog.open({title: 'e2e cancel', multiple: true}));
  await t('pickFile', () => phpxe.dialog.open({title: 'e2e pick', filters: [{name: 'Text', extensions: ['txt']}]}));
  await t('saveCancel', () => phpxe.dialog.save({title: 'e2e save', name: 'out.txt'}));
  await t('notify', () => phpxe.notify('e2e', 'A notification').then(() => 'sent'));
  await fetch('/report', {method: 'POST', body: JSON.stringify(r)});
  document.getElementById('s').textContent = 'done';
  setTimeout(() => phpxe.app.quit(), 300);
})();
</script>
