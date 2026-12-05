<?php

/*
 * phpxe-desktop's router for PHP's built-in server (php -S 127.0.0.1:<port> router.php). Every request from the app's
 * windows comes through here:
 *   1. Only the app's own windows get answers: the first page carries a one-time token, which becomes a cookie; any
 *      other program on this computer that finds the port gets a 403. The Host must be the address itself (no DNS
 *      rebinding).
 *   2. Mounted folders (manifest "mounts": {"/uploads": "{data}/uploads"}) are served as files.
 *   3. Files under the docroot are served as they are (PHP files aside).
 *   4. Everything else goes to the app's entry (its front controller), as if it were the router itself.
 * The Phpxe\Desktop\Desktop class is loaded first, so every app can talk to its windows and the OS.
 */

$token = (string)getenv('PHPXE_TOKEN');
$host = $_SERVER['HTTP_HOST'] ?? '';
if ($token === '' || $host !== '127.0.0.1:' . $_SERVER['SERVER_PORT'])
{
    http_response_code(403);
    header('Content-Type: text/plain');
    echo "This address only answers its app's own windows.\n";
    return true;
}
$path = rawurldecode(parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH) ?: '/');

if (!hash_equals($token, (string)($_COOKIE['phpxe_token'] ?? '')))
{
    $given = (string)($_GET['__phpxe'] ?? '');
    if ($given !== '' && hash_equals($token, $given))
    {
        setcookie('phpxe_token', $token, ['path' => '/', 'httponly' => true, 'samesite' => 'Strict']);
        $query = $_GET;
        unset($query['__phpxe']);
        header('Location: ' . $path . ($query ? '?' . http_build_query($query) : ''), true, 303);
        header('Cache-Control: no-store');
        return true;
    }
    http_response_code(403);
    header('Content-Type: text/plain');
    echo "This address only answers its app's own windows.\n";
    return true;
}

require_once getenv('PHPXE_LIB');

$serve = static function (string $file): bool {
    $types = [
        'html' => 'text/html; charset=utf-8', 'htm' => 'text/html; charset=utf-8', 'css' => 'text/css', 'js' => 'text/javascript',
        'mjs' => 'text/javascript', 'json' => 'application/json', 'svg' => 'image/svg+xml', 'png' => 'image/png', 'jpg' => 'image/jpeg',
        'jpeg' => 'image/jpeg', 'gif' => 'image/gif', 'webp' => 'image/webp', 'avif' => 'image/avif', 'ico' => 'image/x-icon',
        'woff' => 'font/woff', 'woff2' => 'font/woff2', 'ttf' => 'font/ttf', 'otf' => 'font/otf', 'mp3' => 'audio/mpeg',
        'ogg' => 'audio/ogg', 'wav' => 'audio/wav', 'mp4' => 'video/mp4', 'webm' => 'video/webm', 'pdf' => 'application/pdf',
        'txt' => 'text/plain; charset=utf-8', 'wasm' => 'application/wasm', 'xml' => 'application/xml', 'zip' => 'application/zip',
    ];
    $ext = strtolower(pathinfo($file, PATHINFO_EXTENSION));
    header('Content-Type: ' . ($types[$ext] ?? (function_exists('mime_content_type') ? (@mime_content_type($file) ?: 'application/octet-stream') : 'application/octet-stream')));
    header('Content-Length: ' . filesize($file));
    header('Cache-Control: no-cache');
    readfile($file);
    return true;
};

// Mounted folders: only files inside them, never a way out.
foreach ((array)json_decode((string)getenv('PHPXE_MOUNTS'), true) as $prefix => $folder)
{
    $prefix = rtrim($prefix, '/');
    if ($path !== $prefix && !str_starts_with($path, $prefix . '/'))
        continue;
    $base = realpath($folder);
    $file = $base === false ? false : realpath($base . substr($path, strlen($prefix)));
    if ($file === false || !is_file($file) || !str_starts_with($file, $base . DIRECTORY_SEPARATOR))
    {
        http_response_code(404);
        return true;
    }
    return $serve($file);
}

// The docroot's own files (not its PHP: that's the app's to run).
$docroot = (string)getenv('PHPXE_DOCROOT');
if (str_starts_with($docroot, 'phar://'))
{
    // A packed app: realpath() knows nothing of phars, so no segment may be "." or "..".
    $clean = !preg_match('~(^|/)\.{1,2}(/|$)|\\\\|\x00~', $path);
    $file = $clean ? $docroot . $path : false;
    if ($file !== false && $path !== '/' && is_file($file) && !preg_match('/\.php\d?$/i', $file))
        return $serve($file);
}
else
{
    $file = realpath($docroot . $path);
    if ($file !== false && is_file($file) && str_starts_with($file, realpath($docroot) . DIRECTORY_SEPARATOR) && !preg_match('/\.php\d?$/i', $file))
        return $serve($file);
}

// The app's front controller, as if it were the router.
$entry = (string)getenv('PHPXE_ENTRY');
$_SERVER['SCRIPT_FILENAME'] = $entry;
$_SERVER['SCRIPT_NAME'] = $_SERVER['PHP_SELF'] = '/' . basename($entry);
if (!str_starts_with($entry, 'phar://'))
    chdir(dirname($entry)); // a packed app keeps the folder it was started in (PHP can't chdir into a phar)
unset($token, $host, $given, $query, $serve, $prefix, $folder, $base, $file, $docroot, $clean);
$phpxeResult = require $entry;
return $phpxeResult === false ? false : true;
