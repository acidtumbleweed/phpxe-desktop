# Notes

A command-line app made with phpxe-desktop's console template: plain PHP, no windows.

    php bin/notes.php add Buy milk         # while you work on it (notes in ./data)
    phpxe-desktop run . -- add Buy milk    # as it will run (notes in ~/.local/share/com.example.notes)
    phpxe-desktop build                    # dist/notes: one file with its own PHP
    dist/notes list
    dist/notes --phpxe-install             # the `notes` command for you

`phpxe-desktop build --mode script` makes a single PHP file instead (no PHP inside, much smaller): it runs with the
`php` the computer has. The file's own options start with `--phpxe-` (`--phpxe-help`); everything else is the app's.
