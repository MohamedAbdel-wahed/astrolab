<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/**
 * A result that cannot be decoded faithfully: an unknown column type, a money value that is not
 * an integer string, a row column missing from `meta.columns`. Never "best effort".
 */
final class ResultDecodeError extends AstrolabException {}
