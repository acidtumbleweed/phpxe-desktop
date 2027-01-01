<?php

namespace Phpxe\Desktop;

/**
 * Where phpxe-desktop keeps things on this computer, for apps that look after other apps (stores, control panels,
 * development tools): the same folders the launcher uses, which are the system's own. Linux: the XDG folders
 * (~/.local/share, ~/.cache, ~/.config, ~/.local/bin). Windows: %APPDATA% for data and settings, %LOCALAPPDATA% for
 * caches, apps and commands. The environment variables come first (XDG_*; APPDATA, LOCALAPPDATA, ProgramFiles), so
 * tests can point everything at a folder of their own.
 *
 * An app's OWN folders are Desktop::DataDir() and Desktop::CacheDir(): the launcher made those.
 */
final class Places
{
    public static function IsWindows(): bool
    {
        return PHP_OS_FAMILY === 'Windows';
    }

    /** Your home folder (HOME; USERPROFILE on Windows), without a trailing separator. */
    public static function Home(): string
    {
        $home = (string)getenv('HOME');
        if ($home === '' && self::IsWindows())
            $home = (string)getenv('USERPROFILE');
        return rtrim($home, '/\\');
    }

    /** Lasting data of every app and of the tool: ~/.local/share (XDG_DATA_HOME), or %APPDATA%. */
    public static function DataRoot(): string
    {
        if (self::IsWindows())
            return self::Env('APPDATA', self::Home() . '\\AppData\\Roaming');
        return self::Env('XDG_DATA_HOME', self::Home() . '/.local/share');
    }

    /** Things made again when cleared (unpacked apps, shared runtimes, logs): ~/.cache (XDG_CACHE_HOME), or %LOCALAPPDATA%. */
    public static function CacheRoot(): string
    {
        if (self::IsWindows())
            return self::Env('LOCALAPPDATA', self::Home() . '\\AppData\\Local');
        return self::Env('XDG_CACHE_HOME', self::Home() . '/.cache');
    }

    /** Settings: ~/.config (XDG_CONFIG_HOME), or %APPDATA%. phpxe-desktop's own are in its `phpxe-desktop` folder there. */
    public static function ConfigRoot(): string
    {
        if (self::IsWindows())
            return self::Env('APPDATA', self::Home() . '\\AppData\\Roaming');
        return self::Env('XDG_CONFIG_HOME', self::Home() . '/.config');
    }

    /** The tool's own folder under ConfigRoot(): settings.json, runtimes.json, signing.key. */
    public static function ToolConfig(): string
    {
        return self::ConfigRoot() . self::Sep() . 'phpxe-desktop';
    }

    /** Everyone's runtimes.json: /etc/phpxe-desktop, or %ProgramData%\phpxe-desktop. */
    public static function SystemConfig(): string
    {
        if (self::IsWindows())
            return self::Env('ProgramData', 'C:\\ProgramData') . '\\phpxe-desktop';
        return '/etc/phpxe-desktop';
    }

    /** Runtimes to bundle into apps (`phpxe-desktop runtime list`): <DataRoot>/phpxe-desktop/runtimes. */
    public static function RuntimeStore(): string
    {
        return self::DataRoot() . self::Sep() . 'phpxe-desktop' . self::Sep() . 'runtimes';
    }

    /** Side copies of the command that apps asked for (`requires`): <DataRoot>/phpxe-desktop/versions/<version>/. */
    public static function VersionStore(): string
    {
        return self::DataRoot() . self::Sep() . 'phpxe-desktop' . self::Sep() . 'versions';
    }

    /**
     * Where the phpxe-desktop command and installed apps' commands go: ~/.local/bin, or
     * %LOCALAPPDATA%\phpxe-desktop\bin; for everyone (`--system`): /usr/local/bin, or %ProgramFiles%\phpxe-desktop\bin.
     */
    public static function BinDir(bool $system = false): string
    {
        if (self::IsWindows())
            return ($system ? self::ProgramFiles() : self::CacheRoot()) . '\\phpxe-desktop\\bin';
        return $system ? '/usr/local/bin' : self::Home() . '/.local/bin';
    }

    /**
     * Where installed apps live, one folder per app id with its installed.json: ~/.local/share/phpxe-desktop/apps, or
     * %LOCALAPPDATA%\phpxe-desktop\apps; for everyone: /opt/phpxe-desktop, or %ProgramFiles%\phpxe-desktop\apps.
     */
    public static function AppsDir(bool $system = false): string
    {
        if (self::IsWindows())
            return ($system ? self::ProgramFiles() : self::CacheRoot()) . '\\phpxe-desktop\\apps';
        return $system ? '/opt/phpxe-desktop' : self::DataRoot() . '/phpxe-desktop/apps';
    }

    /** An installed app's record (installed.json: id, version, file, files, kind, command, name, requires, offers), yours before everyone's; null when it isn't installed. */
    public static function Installed(string $id): ?array
    {
        foreach ([false, true] as $system)
        {
            $r = json_decode((string)@file_get_contents(self::AppsDir($system) . self::Sep() . $id . self::Sep() . 'installed.json'), true);
            if (is_array($r) && is_string($r['file'] ?? null))
                return $r + ['system' => $system];
        }
        return null;
    }

    /** A program's file name here: "phpxe-desktop", or "phpxe-desktop.exe". */
    public static function Exe(string $name): string
    {
        return self::IsWindows() ? "$name.exe" : $name;
    }

    /**
     * The phpxe-desktop command: the one the launcher says runs this app's commands (PHPXE_DESKTOP_COMMAND), else the
     * one installed for you, then for everyone, then the first on the PATH; null when there's none.
     */
    public static function Command(): ?string
    {
        $named = (string)getenv('PHPXE_DESKTOP_COMMAND');
        if ($named !== '' && is_file($named))
            return $named;
        foreach ([self::BinDir(), self::BinDir(true)] as $dir)
            if (self::Runs($f = $dir . self::Sep() . self::Exe('phpxe-desktop')))
                return $f;
        return self::Which('phpxe-desktop');
    }

    /**
     * A program on the PATH (the PATH's own separator; on Windows also as .exe, .cmd or .bat), or null. A name with a
     * folder in it is taken as is.
     */
    public static function Which(string $name): ?string
    {
        if (str_contains($name, '/') || str_contains($name, '\\'))
            return self::Runs($name) ? $name : null;
        $tries = self::IsWindows() ? [$name, "$name.exe", "$name.cmd", "$name.bat"] : [$name];
        foreach (explode(PATH_SEPARATOR, (string)getenv('PATH')) as $dir)
        {
            $dir = rtrim($dir, '/\\');
            if ($dir === '')
                continue;
            foreach ($tries as $t)
                if (self::Runs($dir . self::Sep() . $t))
                    return $dir . self::Sep() . $t;
        }
        return null;
    }

    /** The empty file a process's input or output can go to: /dev/null, or NUL. */
    public static function Null(): string
    {
        return self::IsWindows() ? 'NUL' : '/dev/null';
    }

    /** This computer as phpxe-desktop's runtimes name it: "x86_64-linux", "aarch64-linux", "x86_64-windows". */
    public static function Target(): string
    {
        return self::Arch() . '-' . (self::IsWindows() ? 'windows' : 'linux');
    }

    /** The processor as phpxe-desktop names it: x86_64 or aarch64 (php_uname says AMD64, amd64, arm64). */
    public static function Arch(): string
    {
        $m = strtolower(php_uname('m'));
        return match ($m) { 'amd64', 'x86_64', 'x64' => 'x86_64', 'arm64', 'aarch64' => 'aarch64', default => $m };
    }

    /** A file that runs here: executable on Linux; on Windows, which knows no executable bit, any file of a program's name. */
    public static function Runs(string $file): bool
    {
        return is_file($file) && (self::IsWindows() || is_executable($file));
    }

    /** The folder separator: / or \. */
    public static function Sep(): string
    {
        return DIRECTORY_SEPARATOR;
    }

    private static function ProgramFiles(): string
    {
        return self::Env('ProgramFiles', 'C:\\Program Files');
    }


    private static function Env(string $name, string $default): string
    {
        $v = (string)getenv($name);
        return rtrim($v !== '' ? $v : $default, '/\\');
    }
}
