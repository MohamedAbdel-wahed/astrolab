<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** A request frame would exceed the 256 KiB cap. Refused locally; the daemon would drop the connection. */
final class RequestTooLarge extends AstrolabException {}
