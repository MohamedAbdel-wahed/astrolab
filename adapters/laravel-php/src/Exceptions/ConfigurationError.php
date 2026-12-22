<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/**
 * A local configuration failure, detected in this adapter before anything reaches the engine:
 * `config/astrolab.php` holds a value that cannot be written to `astrolab.toml` (a float for an
 * exact setting), or the file could not be written.
 *
 * It has no engine error code — `errorCode()` is null — because the engine never saw it.
 */
final class ConfigurationError extends AstrolabException {}
