<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `security_not_configured`: `security()` needs `astrolab.security.source`. Never an empty result. */
final class SecurityNotConfigured extends AstrolabException {}
