#!/usr/bin/env php
<?php
// A console app built by phpxe-desktop with build.mode "script": this PHP, then the app as a zip (stored entries),
// then phpxe-desktop's trailer [zip length: u64 LE][sha256 of the zip][PHPXEAP1]. Run by the computer's own php.
// It unpacks the app once into ~/.cache/<id>/versions/<hash16>/ (like the launcher), checks the PHP it runs on
// against the app's manifest, then runs the app's entry with the arguments. --phpxe-help lists its own options.

namespace PhpxeDesktop\Script
{
    const MAGIC = 'PHPXEAP1';

    function fail(string $why): void
    {
        fwrite(STDERR, "Error: $why\n");
        exit(1);
    }

    function home(): string
    {
        return rtrim(getenv('HOME') ?: (function_exists('posix_getpwuid') ? (posix_getpwuid(posix_geteuid())['dir'] ?? '/tmp') : '/tmp'), '/');
    }

    function xdg(string $var, string $fallback): string
    {
        $v = getenv($var);
        return $v !== false && str_starts_with($v, '/') ? rtrim($v, '/') : home() . '/' . $fallback;
    }

    function is_root(): bool
    {
        return function_exists('posix_geteuid') ? posix_geteuid() === 0 : getenv('USER') === 'root';
    }

    /** [zip start, zip length, sha256 hex] of this file's payload. */
    function payload(string $file): array
    {
        $size = filesize($file);
        $f = fopen($file, 'rb');
        if ($f === false || $size < 48)
            fail("can't read $file");
        fseek($f, $size - 48);
        $trailer = fread($f, 48);
        fclose($f);
        if (substr($trailer, 40) !== MAGIC)
            fail("$file has no app inside it");
        $len = unpack('P', substr($trailer, 0, 8))[1];
        if ($len <= 0 || $len > $size - 48)
            fail("$file is damaged");
        return [$size - 48 - $len, $len, bin2hex(substr($trailer, 8, 32))];
    }

    /** The zip's entries: name => [data offset in the file, size, unix mode]. Stored entries only (no extension needed). */
    function entries($f, int $start, int $len): array
    {
        $tail = min($len, 65557);
        fseek($f, $start + $len - $tail);
        $buf = fread($f, $tail);
        $at = strrpos($buf, "PK\x05\x06");
        if ($at === false)
            fail('the app inside this file is damaged (no zip directory)');
        $eocd = unpack('vdisk/vcddisk/vhere/ventries/Vsize/Voffset', substr($buf, $at + 4, 16));
        fseek($f, $start + $eocd['offset']);
        $cd = fread($f, $eocd['size']);
        $out = [];
        $p = 0;
        for ($i = 0; $i < $eocd['entries']; $i++) {
            if (substr($cd, $p, 4) !== "PK\x01\x02")
                fail('the app inside this file is damaged (zip directory)');
            $h = unpack('vmade/vneed/vflags/vmethod/vtime/vdate/Vcrc/Vcsize/Vusize/vnlen/velen/vclen/vdisk/viattr/Vattr/Vlocal', substr($cd, $p + 4, 42));
            $name = substr($cd, $p + 46, $h['nlen']);
            $p += 46 + $h['nlen'] + $h['elen'] + $h['clen'];
            if ($h['method'] !== 0)
                fail("the app inside this file is compressed ($name): it wasn't built for script mode");
            if (str_ends_with($name, '/'))
                continue;
            if ($name === '' || $name[0] === '/' || str_contains($name, '\\') || in_array('..', explode('/', $name), true))
                fail("the app inside this file holds an unsafe path: $name");
            fseek($f, $start + $h['local']);
            $local = unpack('Vsig/vneed/vflags/vmethod/vtime/vdate/Vcrc/Vcsize/Vusize/vnlen/velen', fread($f, 30));
            $mode = ($h['attr'] >> 16) & 0777;
            $out[$name] = [$start + $h['local'] + 30 + $local['nlen'] + $local['elen'], $h['usize'], $mode ?: 0644];
        }
        return $out;
    }

    function read_entry($f, array $e): string
    {
        if ($e[1] === 0)
            return '';
        fseek($f, $e[0]);
        return fread($f, $e[1]);
    }

    /** Unpacks the app once into <cache>/<id>/versions/<hash16>/ and returns that folder. */
    function unpack_app(string $file, array $m, array $entries, $f, int $start, int $len, string $sha): string
    {
        $root = xdg('XDG_CACHE_HOME', '.cache') . '/' . $m['id'] . '/versions';
        $short = substr($sha, 0, 16);
        $target = "$root/$short";
        if (is_file("$target/.complete"))
            return $target;
        $ctx = hash_init('sha256');
        fseek($f, $start);
        for ($left = $len; $left > 0; $left -= strlen($chunk)) {
            $chunk = fread($f, min($left, 1 << 20));
            if ($chunk === '' || $chunk === false)
                fail("$file is damaged");
            hash_update($ctx, $chunk);
        }
        if (hash_final($ctx) !== $sha)
            fail("$file is damaged (its app doesn't match its checksum)");
        @mkdir($root, 0755, true);
        $tmp = "$root/.$short." . getmypid();
        foreach ($entries as $name => $e) {
            $path = "$tmp/$name";
            @mkdir(dirname($path), 0755, true);
            if (file_put_contents($path, read_entry($f, $e)) === false)
                fail("can't write $path");
            chmod($path, $e[2]);
        }
        file_put_contents("$tmp/.complete", $sha);
        if (is_dir($target))
            remove($target);
        if (!@rename($tmp, $target)) {
            remove($tmp);
            if (!is_file("$target/.complete"))
                fail("can't unpack into $target");
        }
        foreach (glob("$root/*/.complete") ?: [] as $done) {
            $dir = dirname($done);
            if ($dir !== $target && !in_use($dir))
                remove($dir);
        }
        return $target;
    }

    function in_use(string $dir): bool
    {
        foreach (@file("$dir/.running", FILE_IGNORE_NEW_LINES) ?: [] as $pid)
            if (ctype_digit(trim($pid)) && is_dir('/proc/' . trim($pid)))
                return true;
        return false;
    }

    function mark_running(string $dir): void
    {
        $pids = array_filter(@file("$dir/.running", FILE_IGNORE_NEW_LINES) ?: [], fn ($p) => ctype_digit(trim($p)) && is_dir('/proc/' . trim($p)));
        $pids[] = (string) getmypid();
        @file_put_contents("$dir/.running", implode("\n", $pids));
    }

    function remove(string $path): void
    {
        if (is_link($path) || is_file($path)) {
            @unlink($path);
            return;
        }
        foreach (scandir($path) ?: [] as $n)
            if ($n !== '.' && $n !== '..')
                remove("$path/$n");
        @rmdir($path);
    }

    // Version ranges, as phpxe-desktop's version.rs: ">=8.2", ">8.1 <9", "^8.3", "8.2" (= >=8.2), "a || b".
    function compare(string $a, string $b): int
    {
        [$an, $as] = vsplit($a);
        [$bn, $bs] = vsplit($b);
        for ($i = 0; $i < max(count($an), count($bn), 3); $i++) {
            $c = ($an[$i] ?? 0) <=> ($bn[$i] ?? 0);
            if ($c !== 0)
                return $c;
        }
        if ($as === '' || $bs === '')
            return ($as === '' ? 1 : 0) - ($bs === '' ? 1 : 0);
        return strcmp($as, $bs) <=> 0;
    }

    function vsplit(string $v): array
    {
        $v = ltrim(trim($v), 'v');
        $end = strspn($v, '0123456789.');
        return [array_map('intval', array_values(array_filter(explode('.', substr($v, 0, $end)), 'strlen'))), substr($v, $end)];
    }

    function satisfies(string $version, string $range): bool
    {
        if (trim($range) === '')
            return true;
        foreach (explode('||', $range) as $alt) {
            $alt = preg_replace('/(>=|<=|>|<|=|\^)\s+/', '$1', trim($alt));
            $all = true;
            foreach (preg_split('/[\s,]+/', $alt, -1, PREG_SPLIT_NO_EMPTY) as $c) {
                preg_match('/^(>=|<=|>|<|=|\^)?(.*)$/', $c, $mm);
                $op = $mm[1];
                $cmp = compare($version, $mm[2]);
                $ok = match ($op) {
                    '>' => $cmp > 0,
                    '<' => $cmp < 0,
                    '<=' => $cmp <= 0,
                    '=' => $cmp === 0,
                    '^' => $cmp >= 0 && compare($version, caret($mm[2])) < 0,
                    default => $cmp >= 0,
                };
                $all = $all && $ok;
            }
            if ($all)
                return true;
        }
        return false;
    }

    function caret(string $v): string
    {
        [$n] = vsplit($v);
        [$a, $b, $c] = [$n[0] ?? 0, $n[1] ?? 0, $n[2] ?? 0];
        return $a > 0 ? ($a + 1) . '.0.0' : ($b > 0 ? '0.' . ($b + 1) . '.0' : '0.0.' . ($c + 1));
    }

    function command(array $m): string
    {
        if (!empty($m['install']['command']))
            return $m['install']['command'];
        return trim(preg_replace('/[^a-z0-9]+/', '-', strtolower($m['name'])), '-');
    }

    /** Installs like phpxe-desktop's install.rs for a console app: the file + a command, recorded in installed.json. */
    function install(string $file, array $m, bool $system, array $places): void
    {
        if ($system && !is_root())
            fail("installing for everyone needs root: sudo php $file --phpxe-install --phpxe-system");
        $command = command($m);
        $base = $system ? '/opt/phpxe-desktop/' . $m['id'] : xdg('XDG_DATA_HOME', '.local/share') . '/phpxe-desktop/apps/' . $m['id'];
        $bin = $system ? '/usr/local/bin' : home() . '/.local/bin';
        @mkdir($base, 0755, true);
        $target = "$base/$command";
        if (realpath($file) !== realpath($target)) {
            $tmp = "$base/.$command.partial";
            if (!copy($file, $tmp))
                fail("can't copy to $tmp");
            chmod($tmp, 0755);
            rename($tmp, $target);
        }
        @mkdir($bin, 0755, true);
        $link = "$bin/$command";
        if (is_link($link) || file_exists($link)) {
            if (!is_link($link) || !str_starts_with((string) readlink($link), $base))
                fail("$link already exists and isn't this app's: set install.command to another name");
            unlink($link);
        }
        symlink($target, $link);
        $record = ['id' => $m['id'], 'version' => $m['version'], 'file' => $target, 'system' => $system, 'files' => [$link], 'kind' => 'console', 'command' => $command,
            'name' => $m['name'] ?? $m['id'], 'requires' => (object) ($m['requires'] ?? [])];
        if (!empty($m['offers']))
            $record['offers'] = $m['offers'];
        if (!empty($m['cache']))
            $record['cache'] = $m['cache'];
        file_put_contents("$base/installed.json", json_encode($record, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES));
        if (!empty($m['install']['afterInstall']))
            hook($m, $places, $m['install']['afterInstall'], 'after install');
        echo "{$m['name']} is installed: $target (the command `$command`)\n";
        if (!$system && !in_array($bin, explode(':', getenv('PATH') ?: ''), true))
            fwrite(STDERR, "Note: $bin isn't on your PATH, so the command `$command` only works by its full path.\n");
    }

    function installed(array $m): ?array
    {
        foreach ([xdg('XDG_DATA_HOME', '.local/share') . '/phpxe-desktop/apps/', '/opt/phpxe-desktop/'] as $dir) {
            $r = json_decode((string) @file_get_contents($dir . $m['id'] . '/installed.json'), true);
            if (is_array($r))
                return $r;
        }
        return null;
    }

    function uninstall(array $m, array $places, bool $purge): void
    {
        $rec = installed($m);
        if ($rec === null) {
            if ($purge) {
                remove($places['data']);
                remove($places['cache']);
                echo "{$m['name']}'s data is removed (it wasn't installed).\n";
                return;
            }
            fail("{$m['name']} isn't installed");
        }
        if (!empty($rec['system']) && !is_root())
            fail("it's installed for everyone: sudo {$rec['file']} --phpxe-uninstall");
        if (!empty($m['install']['beforeUninstall']))
            hook($m, $places, $m['install']['beforeUninstall'], 'before uninstall');
        foreach ($rec['files'] ?? [] as $f)
            @unlink($f);
        remove(dirname($rec['file']));
        if ($purge) {
            remove($places['data']);
            remove($places['cache']);
        }
        echo "{$m['name']} is uninstalled" . ($purge ? ', with its data' : ' (its data stays; --phpxe-purge removes it)') . ".\n";
    }

    function hook(array $m, array $places, string $script, string $when): void
    {
        $env = getenv();
        $env['PHPXE_DESKTOP'] = '0';
        $env['PHPXE_HOOK'] = $when;
        $p = proc_open([PHP_BINARY, '-r', 'require $argv[1];', join($places['code'], $script)], [STDIN, STDOUT, STDERR], $pipes, $places['app'], $env);
        $code = is_resource($p) ? proc_close($p) : -1;
        if ($code !== 0)
            fwrite(STDERR, "Warning: the $when script ($script) failed ($code)\n");
    }

    function join(string $code, string $rel): string
    {
        return rtrim($code, '/') . '/' . ltrim(preg_replace('#^\./#', '', $rel), '/');
    }

    /** Everything up to running the entry; returns the entry's path, or exits (an option of the file itself). */
    function boot(string $file, array $args): string
    {
        [$start, $len, $sha] = payload($file);
        $f = fopen($file, 'rb');
        $entries = entries($f, $start, $len);
        if (!isset($entries['app/phpxe-desktop.json']))
            fail('this file has no app manifest');
        $m = json_decode(read_entry($f, $entries['app/phpxe-desktop.json']), true);
        if (!is_array($m) || empty($m['id']) || empty($m['name']))
            fail("the app's manifest can't be read");
        $m += ['version' => '0.1.0', 'description' => '', 'entry' => 'public/index.php', 'docroot' => 'public', 'env' => [], 'mounts' => [], 'folders' => [], 'php' => [], 'install' => []];

        $ours = [];
        $rest = [];
        foreach ($args as $a) {
            $n = str_starts_with($a, '--phpxe-') ? substr($a, 8) : null;
            if ($n !== null && in_array($n, ['install', 'system', 'uninstall', 'purge', 'where', 'version', 'help'], true))
                $ours[] = $n;
            else
                $rest[] = $a;
        }
        $has = fn (string $o) => in_array($o, $ours, true);
        if ($has('help')) {
            echo "{$m['name']} {$m['version']}\n{$m['description']}\n\nOptions of the file itself (everything else goes to the app):\n",
                "  --phpxe-install            Add the command to this computer (just for you; --phpxe-system: for everyone)\n",
                "  --phpxe-uninstall          Remove it (--phpxe-purge also removes its data)\n",
                "  --phpxe-where              Where it keeps its data, cache and files\n",
                "  --phpxe-version            Its version\n",
                "  --phpxe-help               This\n";
            exit(0);
        }
        if ($has('version')) {
            echo "{$m['name']} {$m['version']}\n";
            exit(0);
        }

        $problems = [];
        $want = (string) ($m['php']['version'] ?? '');
        if (!satisfies(PHP_VERSION, $want))
            $problems[] = "it needs PHP $want; this PHP (" . PHP_BINARY . ') is ' . PHP_VERSION;
        $loaded = array_map('strtolower', get_loaded_extensions());
        foreach ($m['php']['extensions'] ?? [] as $ext)
            if (!in_array(strtolower($ext), $loaded, true) && strtolower($ext) !== 'json')
                $problems[] = "it needs the PHP extension $ext";
        if ($problems && !$has('uninstall'))
            fail("{$m['name']} can't run with this PHP: " . implode('; ', $problems));

        $app = unpack_app($file, $m, $entries, $f, $start, $len, $sha) . '/app';
        fclose($f);
        mark_running(dirname($app));
        $code = is_file("$app/app.phar") ? "phar://$app/app.phar" : $app;
        $places = [
            'app' => $app,
            'code' => $code,
            'data' => xdg('XDG_DATA_HOME', '.local/share') . '/' . $m['id'],
            'cache' => xdg('XDG_CACHE_HOME', '.cache') . '/' . $m['id'],
            'home' => home(),
            'downloads' => xdg('XDG_DOWNLOAD_DIR', 'Downloads'),
            'version' => $m['version'],
            'hash' => substr($sha, 0, 16),
        ];
        $expand = fn (string $v) => strtr($v, [
            '{data}' => $places['data'], '{cache}' => $places['cache'], '{app}' => $code, '{home}' => $places['home'],
            '{downloads}' => $places['downloads'], '{version}' => $places['version'], '{hash}' => $places['hash'],
        ]);
        if ($has('where')) {
            echo "data:  {$places['data']}\ncache: {$places['cache']}\napp:   $code\n";
            if ($i = installed($m))
                echo "installed: {$i['file']} (" . (!empty($i['system']) ? 'for everyone' : 'for you') . ")\n";
            exit(0);
        }
        if ($has('uninstall')) {
            uninstall($m, $places, $has('purge'));
            exit(0);
        }
        if ($has('install')) {
            install($file, $m, $has('system'), $places);
            exit(0);
        }

        foreach (array_merge([$places['data'], $places['cache']], array_map($expand, $m['folders']), array_map($expand, array_values($m['mounts']))) as $dir)
            if (!is_dir($dir) && !@mkdir($dir, 0755, true) && !is_dir($dir))
                fail("can't create $dir");
        $entry = join($code, $m['entry']);
        $env = [
            'PHPXE_DESKTOP' => '1', 'PHPXE_DEV' => '0', 'PHPXE_TOKEN' => '', 'PHPXE_CONTROL' => '',
            'PHPXE_APP_ID' => $m['id'], 'PHPXE_APP_VERSION' => $m['version'], 'PHPXE_APP_HASH' => $places['hash'],
            'PHPXE_APP_ROOT' => $code, 'PHPXE_DATA' => $places['data'], 'PHPXE_CACHE' => $places['cache'],
            'PHPXE_ARGS' => json_encode($rest), 'PHPXE_DOCROOT' => join($code, $m['docroot']), 'PHPXE_ENTRY' => $entry,
            'PHPXE_MOUNTS' => json_encode((object) array_map($expand, $m['mounts']), JSON_UNESCAPED_SLASHES),
            'PHPXE_CONSOLE' => '1', 'PHPXE_COMMAND' => command($m),
        ];
        foreach ($m['env'] as $k => $v)
            $env[$k] = $expand((string) $v);
        foreach ($env as $k => $v) {
            putenv("$k=$v");
            $_ENV[$k] = $_SERVER[$k] = $v;
        }
        foreach ($m['php']['ini'] ?? [] as $k => $v)
            @ini_set($k, (string) $v);

        $GLOBALS['argv'] = array_merge([command($m)], $rest);
        $GLOBALS['argc'] = count($GLOBALS['argv']);
        $_SERVER['argv'] = $GLOBALS['argv'];
        $_SERVER['argc'] = $GLOBALS['argc'];
        $_SERVER['SCRIPT_NAME'] = $_SERVER['SCRIPT_FILENAME'] = $_SERVER['PHP_SELF'] = $entry;
        return $entry;
    }
}

namespace
{
    if (PHP_VERSION_ID < 80000) {
        fwrite(STDERR, 'Error: this needs PHP 8.0 or newer (this is ' . PHP_VERSION . ")\n");
        exit(1);
    }
    require \PhpxeDesktop\Script\boot(__FILE__, array_slice($argv, 1));
}

__HALT_COMPILER();
