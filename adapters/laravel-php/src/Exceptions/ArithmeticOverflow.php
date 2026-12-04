<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `arithmetic_overflow`: a checked i64 sum overflowed, or a quantile was non-finite. */
final class ArithmeticOverflow extends AstrolabException {}
