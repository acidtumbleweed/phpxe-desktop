<?php

// Checks the e2e app's report: php tests/e2e/check.php <report.json>

$r = json_decode((string)@file_get_contents($argv[1]), true);
if (!is_array($r)) {
    fwrite(STDERR, "No report: the app didn't run.\n");
    exit(1);
}
$want = [
    'js.cookieHidden' => true,
    'js.query' => '',
    'js.info' => ['id' => 'dev.phpxe.e2e', 'dev' => false, 'hasData' => true, 'profile' => getenv('E2E_PROFILE') ?: null, 'class' => 'dev.phpxe.e2e' . (getenv('E2E_PROFILE') ? '.' . getenv('E2E_PROFILE') : ''), 'file' => true],
    'js.clipboard' => 'from js',
    'js.php' => ['main'],
    'js.event' => ['from' => 'php'],
    'js.shellFile' => 'ERROR a page can open web addresses (http, https, mailto); files are opened from PHP',
    'js.shellStart' => 'ERROR a page can\'t start programs; PHP starts them (Desktop::Start)',
    'js.devtools' => 'ERROR the inspector is only there while developing (phpxe-desktop run)',
    'js.openOther' => 'ERROR a window shows the app\'s own pages: "https://example.com/" isn\'t one (use shell.open for other addresses, or {browser: true} for an http(s) page in a window)',
    'js.mount' => 'mounted',
    'js.framedCall' => 'from js',
    'js.mountRange' => '206 oun',
    'js.mountHtml' => 'sandbox',
    'js.dotFile' => 'not a file',
    'js.mountEscape' => 404,
    'js.phpSource' => 'run',
    'js.second' => 'two',
    'js.secondWindow' => ['label' => 'two', 'windows' => ['main', 'two']],
    'js.afterClose' => ['main'],
    'js.desktopWindow' => ['desktop' => true, 'size' => [180, 120]],
    'js.badLayer' => 'ERROR a window\'s layer is "normal", "below" or "above"',
    'js.browserWindow' => ['browser' => true, 'own' => false],
    'js.viewNoBar' => 'ERROR the window "main" has no bar: open it with {bar: <height>} to give it views',
    'js.views' => fn ($v) => is_array($v) && $v['two'] === 2 && $v['shown'] === true && $v['hidden'] === false && $v['url'] === true && $v['loaded'] === true
        && $v['canGoBack'] === false && count($v['afterClose']) === 1 && $v['afterClose'][0] === $v['ids'][0] && $v['windowViews'] === 1 && $v['none'] === 0,
    'js.viewFile' => 'ERROR a view shows a web page: "file:///etc/passwd" isn\'t an http(s) address',
    'js.viewGone' => 'ERROR there\'s no view "view-999"',
    'js.badShortcut' => 'ERROR "ctrl+" isn\'t a shortcut (like "ctrl+t", "ctrl+shift+tab", "alt+left" or "f5")',
    'js.badBar' => 'ERROR bar is the bar\'s height in pixels',
    'js.setBarPlain' => ['refused' => true, 'opened' => true, 'n' => 1, 'badKeys' => '"ctrl+" isn\'t a shortcut (like "ctrl+t", "ctrl+shift+tab", "alt+left" or "f5")'],
    'js.elsewhereRefused' => fn ($v) => is_string($v) && str_starts_with($v, 'ERROR a window shows the app\'s own pages'),
    'js.browserFileRefused' => fn ($v) => is_string($v) && str_starts_with($v, 'ERROR a window shows the app\'s own pages'),
    'php.isDesktop' => true,
    'php.dataDir' => true,
    'php.profile' => getenv('E2E_PROFILE') ?: null,
    'php.profileDir' => true,
    'php.appFile' => true,
    'php.clipboard' => 'from php',
    'php.windows' => ['main'],
    'php.unknown' => 'there\'s no command "nope"',
    'php.wrongToken' => 'wrong token',
    'php.start' => true,
    'php.startMissing' => '/nowhere/such-program doesn\'t exist',
];
// The dialogs, message boxes and notifications need tests/e2e/session.sh's helpers (xdotool, dunst).
if (getenv('E2E_DESKTOP') === '1') {
    $want['js.messageYes'] = true;
    $want['js.messageNo'] = false;
    $want['js.messagePhp'] = true;
    $want['js.pickCancel'] = [];
    $want['js.pickFile'] = [getenv('HOME') . '/pick-me.txt'];
    $want['js.saveCancel'] = null;
    $want['js.notify'] = 'sent';
}
$flat = $r;
foreach ($r['php'] ?? [] as $k => $v) $flat["php.$k"] = $v;
$fails = 0;
foreach ($want as $k => $v) {
    $got = $flat[$k] ?? null;
    if ($k === 'js.secondWindow' && is_array($got['windows'] ?? null))
        sort($got['windows']);
    $ok = $v instanceof Closure ? $v($got) : $got === $v;
    echo ($ok ? 'ok   ' : 'FAIL ') . $k . ($ok ? '' : ': ' . json_encode($got) . ($v instanceof Closure ? '' : ' (wanted ' . json_encode($v) . ')')) . "\n";
    $fails += $ok ? 0 : 1;
}
exit($fails ? 1 : 0);
