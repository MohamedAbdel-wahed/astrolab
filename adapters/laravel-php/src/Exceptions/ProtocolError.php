<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** The engine answered, but not with a frame or envelope this adapter understands. */
final class ProtocolError extends AstrolabException {}
