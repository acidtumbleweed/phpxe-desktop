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
    'js.info' => ['id' => 'dev.phpxe.e2e', 'dev' => false, 'hasData' => true],
    'js.clipboard' => 'from js',
    'js.php' => ['main'],
    'js.event' => ['from' => 'php'],
    'js.shellFile' => 'ERROR a page can open web addresses (http, https, mailto); files are opened from PHP',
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
    'js.elsewhereRefused' => fn ($v) => is_string($v) && str_starts_with($v, 'ERROR a window shows the app\'s own pages'),
    'js.browserFileRefused' => fn ($v) => is_string($v) && str_starts_with($v, 'ERROR a window shows the app\'s own pages'),
    'php.isDesktop' => true,
    'php.dataDir' => true,
    'php.clipboard' => 'from php',
    'php.windows' => ['main'],
    'php.unknown' => 'there\'s no command "nope"',
    'php.wrongToken' => 'wrong token',
];
// The dialogs and notifications need tests/e2e/session.sh's helpers (xdotool, dunst).
if (getenv('E2E_DESKTOP') === '1') {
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
