<?php

namespace Phpxe\Desktop;

/** A desktop call that couldn't be done: not in phpxe-desktop, or the launcher's reason (e.g. "no such window"). */
final class DesktopException extends \RuntimeException
{
    /** @param mixed $answer what the other side answered, decoded (LocalApi: the JSON body of a 4xx/5xx) */
    public function __construct(string $message = '', int $code = 0, public readonly mixed $answer = null)
    {
        parent::__construct($message, $code);
    }
}
