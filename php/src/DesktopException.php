<?php

namespace Phpxe\Desktop;

/** A desktop call that couldn't be done: not in phpxe-desktop, or the launcher's reason (e.g. "no such window"). */
final class DesktopException extends \RuntimeException
{
}
