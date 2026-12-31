<?php

namespace Phpxe\Desktop;

/**
 * Talking to another running desktop app's local API (its manifest's `localApi` paths), from any PHP program of the
 * same OS user: an app, a CLI script, a web app run by that user.
 *
 *     $agent = LocalApi::Find('dev.xe.agent');           // null when it isn't running
 *     if ($agent !== null) {
 *         $reply = $agent->Post('/v1/apps/register', ['name' => 'My app']);
 *     }
 *
 * A running app advertises itself in a file only this user can read ($XDG_RUNTIME_DIR/phpxe-desktop/services/<id>.json,
 * else /tmp/phpxe-desktop-<uid>/services; on Windows %LOCALAPPDATA%\phpxe-desktop\run\services) with its address and a
 * secret made for this run; every request carries the
 * secret (X-Phpxe-Secret). On the serving side, LocalApi::IsLocalCall() is true for such a request.
 */
final class LocalApi
{
    private function __construct(
        public readonly string $id,
        public readonly string $name,
        public readonly string $version,
        public readonly string $url,
        private readonly string $secret,
        /** @var list<string> */
        public readonly array $paths,
        public readonly int $pid,
    ) {}

    /** The app with this id when it's running and offers a local API, else null. */
    public static function Find(string $id): ?self
    {
        if (!preg_match('/^[A-Za-z0-9._-]+$/', $id))
            return null;
        return self::Read(self::Folder() . '/' . $id . '.json');
    }

    /** Every running app that offers a local API. @return list<self> */
    public static function Running(): array
    {
        $found = [];
        foreach (glob(self::Folder() . '/*.json') ?: [] as $file) {
            $app = self::Read($file);
            if ($app !== null)
                $found[] = $app;
        }
        return $found;
    }

    /** True while this request came through the local API (another program with the secret), not a window. */
    public static function IsLocalCall(): bool
    {
        return ($_SERVER['PHPXE_LOCAL_API'] ?? '') === '1';
    }

    public function Get(string $path, array $query = [], array $headers = []): mixed
    {
        return $this->Request('GET', $path . ($query === [] ? '' : '?' . http_build_query($query)), null, 600, $headers);
    }

    public function Post(string $path, mixed $body = null, array $headers = []): mixed
    {
        return $this->Request('POST', $path, $body, 600, $headers);
    }

    /**
     * One request; a JSON answer comes back decoded, anything else as text. $headers: more of your own
     * (["X-My-Key: …"]). Throws DesktopException when the app can't be reached or answers 4xx/5xx (the message is its
     * `error`, else the status; `code` = the status, `answer` = the decoded body).
     */
    public function Request(string $method, string $path, mixed $body = null, float $timeout = 600, array $headers = []): mixed
    {
        $allowed = false;
        foreach ($this->paths as $p)
            $allowed = $allowed || str_starts_with($path, $p);
        if (!$allowed)
            throw new DesktopException("$this->name doesn't offer $path (only " . implode(', ', $this->paths) . ').');
        $headers = array_merge(["X-Phpxe-Secret: $this->secret", 'Accept: application/json'],
            array_filter($headers, fn($h) => is_string($h) && !preg_match('/[\r\n]/', $h) && stripos($h, 'x-phpxe-secret:') !== 0));
        $content = '';
        if ($body !== null) {
            $content = json_encode($body, JSON_UNESCAPED_SLASHES | JSON_THROW_ON_ERROR);
            $headers[] = 'Content-Type: application/json';
        }
        $context = stream_context_create(['http' => [
            'method' => $method, 'header' => implode("\r\n", $headers), 'content' => $content,
            'timeout' => $timeout, 'ignore_errors' => true, 'follow_location' => 0, 'proxy' => '',
        ]]);
        $text = @file_get_contents($this->url . $path, false, $context);
        if ($text === false)
            throw new DesktopException("Can't reach $this->name.");
        $status = 0;
        $json = false;
        foreach ($http_response_header ?? [] as $h) {
            if (preg_match('#^HTTP/\S+\s+(\d+)#', $h, $m))
                $status = (int)$m[1];
            elseif (stripos($h, 'content-type:') === 0 && stripos($h, 'json') !== false)
                $json = true;
        }
        $data = $json ? json_decode($text, true) : $text;
        if ($status >= 400) {
            $error = is_array($data) ? ($data['error']['message'] ?? $data['error'] ?? null) : null;
            throw new DesktopException(is_string($error) ? $error : "$this->name answered $status.", $status, $data);
        }
        return $data;
    }

    private static function Folder(): string
    {
        if (PHP_OS_FAMILY === 'Windows') {
            $local = (string)getenv('LOCALAPPDATA');
            if ($local === '')
                $local = rtrim((string)getenv('USERPROFILE'), '\\/') . '\\AppData\\Local';
            return "$local\\phpxe-desktop\\run\\services";
        }
        $runtime = (string)getenv('XDG_RUNTIME_DIR');
        $base = $runtime !== '' ? "$runtime/phpxe-desktop" : sys_get_temp_dir() . '/phpxe-desktop-' . self::Uid();
        return "$base/services";
    }

    private static function Uid(): int
    {
        return function_exists('posix_getuid') ? posix_getuid() : (int)@fileowner(getenv('HOME') ?: '/');
    }

    private static function Read(string $file): ?self
    {
        // Only this user's own adverts (Windows: the profile folder is theirs alone, and files have no owner id).
        if (!is_file($file) || (PHP_OS_FAMILY !== 'Windows' && @fileowner($file) !== self::Uid()))
            return null;
        $j = json_decode((string)@file_get_contents($file), true);
        if (!is_array($j) || !is_string($j['url'] ?? null) || !is_string($j['secret'] ?? null) || $j['secret'] === '')
            return null;
        if (!preg_match('#^http://127\.0\.0\.1:\d+$#', $j['url']))
            return null;
        $pid = (int)($j['pid'] ?? 0);
        if ($pid <= 0 || (is_dir('/proc') && !is_dir("/proc/$pid")))
            return null;
        $paths = array_values(array_filter((array)($j['paths'] ?? []), 'is_string'));
        return new self((string)($j['id'] ?? ''), (string)($j['name'] ?? ''), (string)($j['version'] ?? ''),
            $j['url'], $j['secret'], $paths, $pid);
    }
}
