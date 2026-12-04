<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `numeric_field_required`: sum/avg/quantile met a non-numeric value. */
final class NumericFieldRequired extends AstrolabException {}
