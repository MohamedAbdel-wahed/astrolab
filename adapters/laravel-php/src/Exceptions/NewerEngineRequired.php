<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** The engine that answered does not know the operation: it is older than this package. */
final class NewerEngineRequired extends AstrolabException {}
