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
 *   The local API (manifest "localApi": ["/v1/"]) is the one way in for other programs: a request under one of those
 *   prefixes that carries the run's secret (X-Phpxe-Secret, from the advert only this OS user can read) goes to the
 *   entry with $_SERVER['PHPXE_LOCAL_API'] = '1'. Browsers' pages never get in (any Origin header is refused).
 * The Phpxe\Desktop\Desktop class is loaded first, so every app can talk to its windows and the OS.
 */

$token = (string)getenv('PHPXE_TOKEN');
$host = $_SERVER['HTTP_HOST'] ?? '';
// PHPXE_PORT = the port windows use: this server's own, or the launcher's front door when several PHPs share the work.
if ($token === '' || $host !== '127.0.0.1:' . (getenv('PHPXE_PORT') ?: $_SERVER['SERVER_PORT']))
{
    http_response_code(403);
    header('Content-Type: text/plain');
    echo "This address only answers its app's own windows.\n";
    return true;
}
$path = rawurldecode(parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH) ?: '/');

$local = false;
foreach ((array)json_decode((string)getenv('PHPXE_LOCAL_API'), true) as $prefix)
    if (is_string($prefix) && $prefix !== '' && str_starts_with($path, $prefix))
        $local = true;
$secret = (string)getenv('PHPXE_LOCAL_SECRET');
$given = (string)($_SERVER['HTTP_X_PHPXE_SECRET'] ?? '');
unset($_SERVER['HTTP_X_PHPXE_SECRET']);
if ($local && $given !== '')
{
    if (isset($_SERVER['HTTP_ORIGIN']) || $secret === '' || !hash_equals($secret, $given))
    {
        http_response_code(403);
        header('Content-Type: application/json');
        echo json_encode(['error' => ['type' => 'forbidden', 'message' => 'Wrong or missing secret: read it from the app\'s advert.']]), "\n";
        return true;
    }
    require_once getenv('PHPXE_LIB');
    $_SERVER['PHPXE_LOCAL_API'] = '1';
    $entry = (string)getenv('PHPXE_ENTRY');
    $_SERVER['SCRIPT_FILENAME'] = $entry;
    $_SERVER['SCRIPT_NAME'] = $_SERVER['PHP_SELF'] = '/' . basename($entry);
    if (!str_starts_with($entry, 'phar://'))
        chdir(dirname($entry));
    unset($token, $host, $given, $secret, $local, $prefix);
    $phpxeResult = require $entry;
    return $phpxeResult === false ? false : true;
}
unset($secret, $local, $prefix);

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
    // The app's window sees this and comes back through its token (a reload after the cookie was lost).
    header('X-Phpxe-Token: missing');
    echo "This address only answers its app's own windows.\n";
    return true;
}

require_once getenv('PHPXE_LIB');

/*
 * Sends a file. The webview asks again for every file on every page (Cache-Control: no-cache, so a changed file always
 * shows), and an unchanged one is answered "304 Not Modified" with no body (its ETag and Last-Modified say which
 * version it has). Range requests are answered too, so audio and video can seek and start without downloading
 * everything. $sandboxed (mounted folders: what people or the app put there, not the app's code): HTML, SVG and XML
 * open with scripts off, so a file someone saved can never act as the app's own pages.
 */
$serve = static function (string $file, bool $sandboxed = false): bool {
    $types = [
        'html' => 'text/html; charset=utf-8', 'htm' => 'text/html; charset=utf-8', 'css' => 'text/css', 'js' => 'text/javascript',
        'mjs' => 'text/javascript', 'json' => 'application/json', 'svg' => 'image/svg+xml', 'png' => 'image/png', 'jpg' => 'image/jpeg',
        'jpeg' => 'image/jpeg', 'gif' => 'image/gif', 'webp' => 'image/webp', 'avif' => 'image/avif', 'ico' => 'image/x-icon',
        'woff' => 'font/woff', 'woff2' => 'font/woff2', 'ttf' => 'font/ttf', 'otf' => 'font/otf', 'mp3' => 'audio/mpeg',
        'ogg' => 'audio/ogg', 'wav' => 'audio/wav', 'mp4' => 'video/mp4', 'webm' => 'video/webm', 'pdf' => 'application/pdf',
        'txt' => 'text/plain; charset=utf-8', 'wasm' => 'application/wasm', 'xml' => 'application/xml', 'zip' => 'application/zip',
        'm4a' => 'audio/mp4', 'flac' => 'audio/flac', 'opus' => 'audio/ogg', 'mov' => 'video/quicktime', 'map' => 'application/json',
    ];
    $ext = strtolower(pathinfo($file, PATHINFO_EXTENSION));
    $type = $types[$ext] ?? (function_exists('mime_content_type') ? (@mime_content_type($file) ?: 'application/octet-stream') : 'application/octet-stream');
    $size = (int)filesize($file);
    $mtime = (int)filemtime($file);
    $etag = '"' . dechex($mtime) . '-' . dechex($size) . '"';

    header('Content-Type: ' . $type);
    header('X-Content-Type-Options: nosniff');
    header('Cache-Control: no-cache');
    header('ETag: ' . $etag);
    header('Last-Modified: ' . gmdate('D, d M Y H:i:s', $mtime) . ' GMT');
    header('Accept-Ranges: bytes');
    if ($sandboxed && preg_match('~^(text/html|image/svg|application/xml|text/xml|application/xhtml)~', $type))
        header('Content-Security-Policy: sandbox');

    $match = $_SERVER['HTTP_IF_NONE_MATCH'] ?? null;
    $since = isset($_SERVER['HTTP_IF_MODIFIED_SINCE']) ? strtotime($_SERVER['HTTP_IF_MODIFIED_SINCE']) : false;
    if (($match !== null && in_array($etag, array_map('trim', explode(',', $match)), true)) || ($match === null && $since !== false && $since >= $mtime))
    {
        http_response_code(304);
        return true;
    }

    // One range ("bytes=0-", "bytes=500-999", "bytes=-500"); several ranges, or one past the end, get the whole file
    // or a 416, as HTTP says.
    $from = 0;
    $to = $size - 1;
    $range = $_SERVER['HTTP_RANGE'] ?? '';
    if ($range !== '' && preg_match('/^bytes=(\d*)-(\d*)$/', trim($range), $m) && ($m[1] !== '' || $m[2] !== '')
        && (!isset($_SERVER['HTTP_IF_RANGE']) || $_SERVER['HTTP_IF_RANGE'] === $etag))
    {
        if ($m[1] === '')
            $from = max(0, $size - (int)$m[2]);
        else
        {
            $from = (int)$m[1];
            $to = $m[2] === '' ? $size - 1 : min((int)$m[2], $size - 1);
        }
        if ($from >= $size || $from > $to)
        {
            http_response_code(416);
            header("Content-Range: bytes */$size");
            return true;
        }
        http_response_code(206);
        header("Content-Range: bytes $from-$to/$size");
    }
    header('Content-Length: ' . ($to - $from + 1));
    if (($_SERVER['REQUEST_METHOD'] ?? 'GET') === 'HEAD' || $size === 0)
        return true;

    if ($from === 0 && $to === $size - 1)
        readfile($file);
    else
    {
        $in = fopen($file, 'rb');
        fseek($in, $from);
        $left = $to - $from + 1;
        while ($left > 0 && !feof($in) && ($chunk = fread($in, min(1 << 16, $left))) !== false && $chunk !== '')
        {
            echo $chunk;
            $left -= strlen($chunk);
        }
        fclose($in);
    }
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
    return $serve($file, true);
}

// The docroot's own files (not its PHP: that's the app's to run).
$docroot = (string)getenv('PHPXE_DOCROOT');
if (str_starts_with($docroot, 'phar://'))
{
    // A packed app: realpath() knows nothing of phars, so no segment may be "." or "..".
    $clean = !preg_match('~(^|/)\.{1,2}(/|$)|\\\\|\x00~', $path);
    $file = $clean ? $docroot . $path : false;
    if ($file !== false && $path !== '/' && is_file($file) && !preg_match('/\.(php\d?|phtml|phar)$/i', $file) && !preg_match('~(^|/)\.(?!well-known/)~', $path))
        return $serve($file);
}
else
{
    // A hidden file or folder (.env, .git/…) is never served as a file: it goes to the entry like any other path.
    $file = preg_match('~(^|/)\.(?!well-known/)~', $path) ? false : realpath($docroot . $path);
    if ($file !== false && is_file($file) && str_starts_with($file, realpath($docroot) . DIRECTORY_SEPARATOR) && !preg_match('/\.(php\d?|phtml|phar)$/i', $file))
        return $serve($file);
}

// The app's front controller, as if it were the router.
$entry = (string)getenv('PHPXE_ENTRY');
$_SERVER['SCRIPT_FILENAME'] = $entry;
$_SERVER['SCRIPT_NAME'] = $_SERVER['PHP_SELF'] = '/' . basename($entry);
if (!str_starts_with($entry, 'phar://'))
    chdir(dirname($entry)); // a packed app keeps the folder it was started in (PHP can't chdir into a phar)
unset($token, $host, $given, $query, $serve, $prefix, $folder, $base, $file, $docroot, $clean, $types);
$phpxeResult = require $entry;
return $phpxeResult === false ? false : true;
