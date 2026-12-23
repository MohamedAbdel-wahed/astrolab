<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `compaction_locked`: another compaction is running. Nothing was changed; run it again later. */
final class CompactionLocked extends AstrolabException {}
