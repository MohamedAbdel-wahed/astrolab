<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `result_too_large`: the response would exceed `limits.max_response_bytes`. Never truncated. */
final class ResultTooLarge extends AstrolabException {}
