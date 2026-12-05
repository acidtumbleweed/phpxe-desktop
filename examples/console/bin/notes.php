<?php
// The app's entry: phpxe-desktop runs it with the command's arguments in $argv ($argv[0] = the command), the
// terminal's stdin/stdout, and its exit code. `php bin/notes.php …` runs it the same way while you work on it.

declare(strict_types=1);

$root = dirname(__DIR__);
if (is_file("$root/vendor/autoload.php"))
    require "$root/vendor/autoload.php";
else
    spl_autoload_register(fn (string $c) => str_starts_with($c, 'App\\') && is_file($f = "$root/src/" . str_replace('\\', '/', substr($c, 4)) . '.php') && require $f);

// PHPXE_DATA = the app's own folder (~/.local/share/<id>) when phpxe-desktop runs it; ./data under plain php.
$notes = new App\Notes((getenv('PHPXE_DATA') ?: "$root/data") . '/notes.json');
$command = basename($argv[0] ?? 'notes');
[$what, $rest] = [$argv[1] ?? 'list', array_slice($argv, 2)];

switch ($what) {
    case 'add':
        $text = trim(implode(' ', $rest)) ?: trim((string) stream_get_contents(STDIN));
        if ($text === '') {
            fwrite(STDERR, "Nothing to add: $command add <text> (or pipe it in)\n");
            exit(2);
        }
        echo 'Added #', $notes->Add($text), "\n";
        exit(0);
    case 'list':
        foreach ($notes->All() as $i => $n)
            echo str_pad('#' . ($i + 1), 5), $n['at'], '  ', $n['text'], "\n";
        if (!$notes->All())
            echo "No notes yet: $command add <text>\n";
        exit(0);
    case 'done':
        if (!$notes->Remove((int) ($rest[0] ?? 0))) {
            fwrite(STDERR, "There's no note #" . ($rest[0] ?? '?') . "\n");
            exit(1);
        }
        echo "Done.\n";
        exit(0);
    case 'help':
    case '--help':
    case '-h':
        echo "$command: notes in your terminal\n\n",
            "  $command add <text>   Add a note (or: echo text | $command add)\n",
            "  $command list         Your notes (the default)\n",
            "  $command done <n>     Remove note n\n";
        exit(0);
    default:
        fwrite(STDERR, "$command: there's no \"$what\" ($command help)\n");
        exit(2);
}
