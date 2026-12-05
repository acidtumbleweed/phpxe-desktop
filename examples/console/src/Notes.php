<?php

declare(strict_types=1);

namespace App;

/** Notes in one JSON file. */
final class Notes
{
    public function __construct(private string $file) {}

    /** @return list<array{at: string, text: string}> */
    public function All(): array
    {
        $list = json_decode((string) @file_get_contents($this->file), true);
        return is_array($list) ? array_values($list) : [];
    }

    /** Adds a note; returns its number. */
    public function Add(string $text): int
    {
        $list = $this->All();
        $list[] = ['at' => date('Y-m-d H:i'), 'text' => $text];
        $this->Save($list);
        return count($list);
    }

    public function Remove(int $n): bool
    {
        $list = $this->All();
        if ($n < 1 || $n > count($list))
            return false;
        array_splice($list, $n - 1, 1);
        $this->Save($list);
        return true;
    }

    private function Save(array $list): void
    {
        if (!is_dir(dirname($this->file)))
            mkdir(dirname($this->file), 0755, true);
        $tmp = $this->file . '.partial';
        file_put_contents($tmp, json_encode($list, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE));
        rename($tmp, $this->file);
    }
}
