<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `within()` was given a string outside its closed grammar, or a value outside 1s..30d. */
final class InvalidDuration extends InvalidSpec {}
