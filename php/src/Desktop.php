<?php

namespace Phpxe\Desktop;

/**
 * The app's way to its windows and the OS from PHP, when it runs in phpxe-desktop. Everything works the same in a
 * browser on a web server, where IsDesktop() is false and the calls throw DesktopException (check IsDesktop() first).
 *
 *     if (Desktop::IsDesktop()) {
 *         $path = Desktop::SaveFile(['name' => 'notes.txt', 'filters' => [['name' => 'Text', 'extensions' => ['txt']]]]);
 *         if ($path !== null) file_put_contents($path, $text);
 *     }
 *
 * The launcher listens on a socket only this user can open (PHPXE_CONTROL; on Windows a port on 127.0.0.1 whose
 * number and key are in that file) and every call carries the run's token.
 */
final class Desktop
{
    public static function IsDesktop(): bool
    {
        return getenv('PHPXE_DESKTOP') === '1';
    }

    /** True while the app runs with `phpxe-desktop run` (developer tools, reload on change). */
    public static function IsDev(): bool
    {
        return getenv('PHPXE_DEV') === '1';
    }

    public static function Id(): string
    {
        return (string)getenv('PHPXE_APP_ID');
    }

    /** The folder for the app's own lasting data (databases, settings, uploads): ~/.local/share/<id>[/$sub]. */
    public static function DataDir(string $sub = ''): string
    {
        return self::Folder('PHPXE_DATA', $sub);
    }

    /** A folder for things the app can make again (compiled templates, thumbnails): ~/.cache/<id>[/$sub]. */
    public static function CacheDir(string $sub = ''): string
    {
        return self::Folder('PHPXE_CACHE', $sub);
    }

    /** The app's own files (read-only in a built app). */
    public static function AppDir(): string
    {
        return (string)getenv('PHPXE_APP_ROOT');
    }

    /** What the app was started with (e.g. files to open). */
    public static function Args(): array
    {
        return (array)json_decode((string)getenv('PHPXE_ARGS'), true);
    }

    /**
     * The profile this run is (`--profile=<name>`: a separate instance of the app with its own windows, web storage
     * and settings, as an app that wraps web sites runs one per site), or null for the app itself.
     */
    public static function Profile(): ?string
    {
        $p = (string)getenv('PHPXE_PROFILE');
        return $p === '' ? null : $p;
    }

    /** The profile's own folder (DataDir('profiles/<name>'): its web storage in `webview/`, an `icon.png` becomes the window icon), or null. */
    public static function ProfileDir(): ?string
    {
        $d = (string)getenv('PHPXE_PROFILE_DIR');
        return $d === '' ? null : $d;
    }

    /**
     * The app's own file (the one people run and install), so the app can start another copy of itself (say with
     * `--profile=<name>`); null while developing (`phpxe-desktop run` has no file).
     */
    public static function AppFile(): ?string
    {
        $f = (string)getenv('PHPXE_APP_FILE');
        return $f === '' ? null : $f;
    }

    // region Windows

    /** Opens another window on a page of the app ("/notes/3"); returns its label. */
    public static function OpenWindow(string $url, array $options = []): string
    {
        return (string)self::Call('window.open', ['url' => $url] + $options);
    }

    public static function CloseWindow(?string $label = null): void
    {
        self::Call('window.close', self::Label($label));
    }

    public static function SetTitle(string $title, ?string $label = null): void
    {
        self::Call('window.setTitle', ['title' => $title] + self::Label($label));
    }

    /** [['label' => 'main', 'title' => '…'], …] */
    public static function Windows(): array
    {
        return (array)self::Call('window.list');
    }

    /** Sends an event to the windows' pages (phpxe.on(name, fn) there); one window with $label. */
    public static function Emit(string $name, mixed $data = null, ?string $label = null): void
    {
        self::Call('events.emit', ['name' => $name, 'data' => $data] + self::Label($label));
    }

    public static function Quit(): void
    {
        self::Call('app.quit');
    }

    // endregion

    // region Dialogs

    /**
     * Asks for a file to open; null when cancelled. Options: title, path (start folder), filters
     * ([['name' => 'Images', 'extensions' => ['png', 'jpg']]]).
     */
    public static function OpenFile(array $options = []): ?string
    {
        $paths = self::Call('dialog.open', ['multiple' => false] + $options);
        return $paths[0] ?? null;
    }

    /** Asks for files to open; [] when cancelled. */
    public static function OpenFiles(array $options = []): array
    {
        return (array)self::Call('dialog.open', ['multiple' => true] + $options);
    }

    public static function OpenFolder(array $options = []): ?string
    {
        $paths = self::Call('dialog.open', ['directory' => true, 'multiple' => false] + $options);
        return $paths[0] ?? null;
    }

    /** Asks where to save; null when cancelled. Options: title, path, name (suggested file name), filters. */
    public static function SaveFile(array $options = []): ?string
    {
        $path = self::Call('dialog.save', $options);
        return is_string($path) ? $path : null;
    }

    /**
     * A message box. Options: title, kind (info|warning|error), buttons (ok|okcancel|yesno). Returns true for
     * OK/Yes, false for Cancel/No.
     */
    public static function Message(string $message, array $options = []): bool
    {
        return (bool)self::Call('dialog.message', ['message' => $message] + $options);
    }

    // endregion

    // region The OS

    public static function Notify(string $title, string $body = ''): void
    {
        self::Call('notify', ['title' => $title, 'body' => $body]);
    }

    public static function GetClipboard(): string
    {
        return (string)self::Call('clipboard.read');
    }

    public static function SetClipboard(string $text): void
    {
        self::Call('clipboard.write', ['text' => $text]);
    }

    /** Opens a web address in the browser, or a file or folder in the app the OS uses for it. */
    public static function OpenExternal(string $target): void
    {
        self::Call('shell.open', ['target' => $target]);
    }

    /**
     * Starts a program on its own, so it outlives this app (another app, a long job): the launcher starts it, in its
     * own session on Linux and outside the app's job on Windows (where a program PHP starts itself ends with the app),
     * with no terminal and nothing to read or write. Its process id.
     */
    public static function Start(string $program, array $args = [], ?string $cwd = null): int
    {
        $r = self::Call('shell.start', array_filter(['program' => $program, 'args' => array_values(array_map('strval', $args)), 'cwd' => $cwd], fn($v) => $v !== null));
        return (int)($r['pid'] ?? 0);
    }

    // endregion

    // region Background (manifest `background`)

    /** Starts at login? With $on, switches it (the installed app only). */
    public static function Autostart(?bool $on = null): bool
    {
        return (bool)self::Call('app.autostart', $on === null ? [] : ['on' => $on]);
    }

    /**
     * Keeps running in the tray when the last window closes? With $on, the app's own choice for this run (over its
     * manifest's keepRunning; apps with `background.tray` only). Ask again at every start (background.onStart).
     */
    public static function KeepRunning(?bool $on = null): bool
    {
        return (bool)self::Call('app.keepRunning', $on === null ? [] : ['on' => $on]);
    }

    /** The tray icon's tooltip and whether it asks for attention. */
    public static function SetTray(?string $tooltip = null, ?bool $attention = null): void
    {
        self::Call('tray.set', array_filter(['tooltip' => $tooltip, 'attention' => $attention], fn($v) => $v !== null));
    }

    // endregion

    /** Any launcher command ("window.maximize", ['on' => true]); throws DesktopException with the launcher's reason. */
    public static function Call(string $command, array $args = []): mixed
    {
        $socket = (string)getenv('PHPXE_CONTROL');
        if (!self::IsDesktop() || $socket === '')
            throw new DesktopException('This app isn\'t running in phpxe-desktop.');
        $key = '';
        if (PHP_OS_FAMILY === 'Windows') {
            // The control file: the address, the key, the app and the launcher's pid, a line each.
            $lines = explode("\n", str_replace("\r", '', (string)@file_get_contents($socket)));
            if (count($lines) < 2 || !preg_match('#^127\.0\.0\.1:\d+$#', $lines[0]))
                throw new DesktopException("Can't reach the app's window: its control file is missing.");
            $address = 'tcp://' . $lines[0];
            $key = $lines[1] . "\n";
        } else {
            $address = 'unix://' . $socket;
        }
        $conn = @stream_socket_client($address, $code, $error, 5);
        if ($conn === false)
            throw new DesktopException("Can't reach the app's window: $error");
        stream_set_timeout($conn, 3600);
        if ($key !== '')
            fwrite($conn, $key);
        fwrite($conn, json_encode(['token' => (string)getenv('PHPXE_TOKEN'), 'cmd' => $command, 'args' => (object)$args], JSON_UNESCAPED_SLASHES | JSON_THROW_ON_ERROR) . "\n");
        $line = fgets($conn);
        fclose($conn);
        $reply = is_string($line) ? json_decode($line, true) : null;
        if (!is_array($reply))
            throw new DesktopException("The app's window didn't answer.");
        if (empty($reply['ok']))
            throw new DesktopException((string)($reply['error'] ?? 'It failed.'));
        return $reply['result'] ?? null;
    }

    private static function Folder(string $env, string $sub): string
    {
        $base = (string)getenv($env);
        if ($base === '')
            throw new DesktopException('This app isn\'t running in phpxe-desktop.');
        $path = $sub === '' ? $base : $base . '/' . trim($sub, '/');
        if (!is_dir($path))
            @mkdir($path, 0775, true);
        return $path;
    }

    private static function Label(?string $label): array
    {
        return $label === null ? [] : ['label' => $label];
    }
}
