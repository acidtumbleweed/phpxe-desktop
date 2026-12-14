<?php
// The background e2e app: its local API says what the launcher reports (windows, tray, autostart); its page is empty.
use Phpxe\Desktop\Desktop;

$path = parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH);
if (str_starts_with($path, '/api/'))
{
    header('Content-Type: application/json');
    if (($_SERVER['PHPXE_LOCAL_API'] ?? '') !== '1')
    {
        echo json_encode(['local' => false]);
        return;
    }
    if ($path === '/api/close')
        foreach (array_column(Desktop::Windows(), 'label') as $label)
            Desktop::CloseWindow($label);
    if ($path === '/api/widget')
        Desktop::Call('window.open', ['url' => '/widget', 'label' => 'widget', 'desktop' => true]);
    if ($path === '/api/keep-off')
        Desktop::KeepRunning(false);
    if ($path === '/api/autostart-off')
        Desktop::Call('app.autostart', ['on' => false]);
    $info = Desktop::Call('app.info');
    echo json_encode(['local' => true, 'windows' => array_column(Desktop::Windows(), 'label'), 'tray' => $info['tray'],
        'keepsRunning' => $info['keepsRunning'], 'autostart' => $info['autostart'], 'secretSeen' => isset($_SERVER['HTTP_X_PHPXE_SECRET']),
        'widgetServed' => is_file(Desktop::DataDir() . '/widget-served')]);
    return;
}
// A desktop window opened before any other window (started at login): it must reach the app, not the router's 403.
if ($path === '/widget')
    touch(Desktop::DataDir() . '/widget-served');
echo '<!doctype html><title>bg</title><p>background app</p>';
