<?php

/*
 * phpxe-desktop build's code protection, run with the PHP the app is built for (php -d phar.readonly=0):
 *
 *   protect.php <staged app folder> <strip 0|1> <phar to write, or "">
 *
 * strip: every .php file without comments and layout (php -w). pack: the folder's files (minus the ones the launcher
 * reads itself: phpxe-desktop.json and the icon, which stay beside it) into one phar, each file gzip-compressed when
 * this PHP can, then removed from the folder. Prints one JSON line: {"stripped": n, "packed": n, "compressed": bool}.
 */

[, $dir, $strip, $phar] = $argv + [null, null, '0', ''];
$dir = rtrim((string)$dir, '/');
if (!is_dir($dir))
{
    fwrite(STDERR, "There's no folder $dir\n");
    exit(1);
}
$keep = array_slice($argv, 4); // relative paths that stay as files

$files = [];
foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($dir, FilesystemIterator::SKIP_DOTS)) as $f)
    if ($f->isFile())
        $files[] = substr($f->getPathname(), strlen($dir) + 1);
sort($files);

$stripped = 0;
if ($strip === '1')
    foreach ($files as $rel)
    {
        if (!preg_match('/\.php$/i', $rel))
            continue;
        $path = "$dir/$rel";
        $code = php_strip_whitespace($path);
        // A file that's mostly not PHP (a template) or that strips to nothing is left alone.
        if ($code === '' || !str_starts_with(ltrim(file_get_contents($path)), '<?php'))
            continue;
        file_put_contents($path, $code);
        $stripped++;
    }

$packed = 0;
$compressed = false;
if ($phar !== '')
{
    if (!class_exists(Phar::class))
    {
        fwrite(STDERR, "This PHP has no phar extension, so it can't pack the app.\n");
        exit(1);
    }
    if (ini_get('phar.readonly'))
    {
        fwrite(STDERR, "phar.readonly is on.\n");
        exit(1);
    }
    @unlink($phar);
    $p = new Phar($phar, 0, 'app.phar');
    $p->startBuffering();
    foreach ($files as $rel)
        if (!in_array($rel, $keep, true))
        {
            $p->addFile("$dir/$rel", $rel);
            $packed++;
        }
    $p->setStub('<?php __HALT_COMPILER();');
    $p->setSignatureAlgorithm(Phar::SHA256);
    $p->stopBuffering();
    if (Phar::canCompress(Phar::GZ))
    {
        $p->compressFiles(Phar::GZ);
        $compressed = true;
    }
    unset($p);
    foreach ($files as $rel)
        if (!in_array($rel, $keep, true))
            unlink("$dir/$rel");
}

echo json_encode(['stripped' => $stripped, 'packed' => $packed, 'compressed' => $compressed]), "\n";
