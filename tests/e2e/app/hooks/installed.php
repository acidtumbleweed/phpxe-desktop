<?php file_put_contents(getenv("PHPXE_DATA") . "/hook-" . str_replace(" ", "-", getenv("PHPXE_HOOK")), "ran");
