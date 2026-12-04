<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** A field, event, source or output name outside `^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`. */
final class InvalidFieldName extends InvalidSpec {}
