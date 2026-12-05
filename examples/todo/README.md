# To-do

The finished app from the phpxe-desktop guide's tutorial: a to-do list kept in SQLite, with a native confirm dialog,
an export to a file and the number of open tasks in the window title.

```bash
composer install
phpxe-desktop run
```

```bash
phpxe-desktop build
```

In a browser too: `vendor/bin/phpxe build pages build --config=phpxe.json --format=php`, then
`php -S 127.0.0.1:8000 -t public`.
