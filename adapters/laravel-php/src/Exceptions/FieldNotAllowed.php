<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `field_not_allowed`: the field is outside the source's `queryable` allowlist. */
final class FieldNotAllowed extends AstrolabException {}
