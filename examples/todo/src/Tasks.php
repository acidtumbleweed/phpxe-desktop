<?php

namespace App;

use PDO;

/** The to-do list: one SQLite file. */
final class Tasks
{
    private PDO $db;

    public function __construct(string $file)
    {
        $this->db = new PDO('sqlite:' . $file);
        $this->db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);
        $this->db->exec('CREATE TABLE IF NOT EXISTS tasks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title TEXT NOT NULL,
            done INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        )');
    }

    /** Every task, the open ones first, oldest first. */
    public function All(): array
    {
        $rows = $this->db->query('SELECT id, title, done FROM tasks ORDER BY done, id')->fetchAll(PDO::FETCH_ASSOC);
        // Real types for the templates: phpxe treats the string '0' as true.
        return array_map(fn(array $r) => ['id' => (int)$r['id'], 'title' => $r['title'], 'done' => (bool)$r['done']], $rows);
    }

    public function Add(string $title): void
    {
        $title = trim($title);
        if ($title === '')
            return;
        $this->db->prepare('INSERT INTO tasks (title, created_at) VALUES (?, ?)')
            ->execute([mb_substr($title, 0, 200), gmdate('Y-m-d H:i:s')]);
    }

    public function Toggle(int $id): void
    {
        $this->db->prepare('UPDATE tasks SET done = 1 - done WHERE id = ?')->execute([$id]);
    }

    public function Delete(int $id): void
    {
        $this->db->prepare('DELETE FROM tasks WHERE id = ?')->execute([$id]);
    }

    public function ClearDone(): int
    {
        return $this->db->exec('DELETE FROM tasks WHERE done = 1');
    }

    /** The list as Markdown: "- [ ] Buy milk". */
    public function Markdown(): string
    {
        return implode('', array_map(fn(array $t) => '- [' . ($t['done'] ? 'x' : ' ') . '] ' . $t['title'] . "\n", $this->All()));
    }
}
