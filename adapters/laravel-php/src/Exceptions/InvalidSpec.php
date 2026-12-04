<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/**
 * `spec_invalid`. Also the parent of every client-side rejection, so one `catch` covers both a
 * spec the builder refused to emit and a spec the core refused to run.
 */
class InvalidSpec extends AstrolabException {}
