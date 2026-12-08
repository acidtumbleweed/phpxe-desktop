<?php
// The --phpxe-page check: every page the window shows (on load and on each #fragment change) is written down.
$log = getenv('E2E_PAGES');
if (($_SERVER['REQUEST_METHOD'] ?? '') === 'POST') {
    file_put_contents($log, substr((string)file_get_contents('php://input'), 0, 200) . "\n", FILE_APPEND);
    exit;
}
// An open redirect, the kind --phpxe-page could point at: the window must stay on the app.
if (str_starts_with($_SERVER['REQUEST_URI'] ?? '', '/go')) {
    header('Location: http://127.0.0.1:18731/away');
    http_response_code(302);
    exit;
}
?><!doctype html><meta charset="utf-8"><title>page</title>
<script>
const say = () => fetch('/seen', {method: 'POST', body: location.pathname + location.search.replace(/[?&]__phpxe=[^&]*/, '') + location.hash});
say();
addEventListener('hashchange', say);
</script>
