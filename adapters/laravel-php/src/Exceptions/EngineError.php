<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/**
 * A core error code this adapter version does not know. Carries the code and details verbatim, so
 * a newer engine is reported faithfully by an older adapter instead of being mangled.
 */
final class EngineError extends AstrolabException {}
