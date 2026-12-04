<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Contracts\QueryRunner;
use Astrolab\Exceptions\SecurityNotConfigured;
use Astrolab\Support\Settings;

/**
 * `security()` presets. Not a source: each preset resolves to a configured source plus a
 * configured field mapping (semantics section 9). Unconfigured, it fails with a message naming the
 * key to set; it never guesses a source and never returns an empty "all clear".
 */
final class Security
{
    public function __construct(
        private readonly Settings $settings,
        private readonly ?QueryRunner $runner = null,
    ) {}

    /**
     * Failed logins grouped by actor, as a SLIDING threshold (decision A5): a tumbling window is
     * evadable by pacing 19 attempts per window. Finish with `->threshold(20)->perMinutes(10)`.
     */
    public function failedLogins(): Query
    {
        $source = $this->settings->get('security.source');
        if (! is_string($source) || $source === '') {
            throw new SecurityNotConfigured('security() needs a source: set astrolab.security.source to a configured log or event source.', 'security_not_configured', ['config_key' => 'security.source']);
        }

        $kind = $this->settings->sourceKind($source);
        if ($kind === null || ! in_array($kind, ['logs', 'events'], true)) {
            throw new SecurityNotConfigured(sprintf('astrolab.security.source names "%s", which is not a declared log or event source in astrolab.sources.', $source), 'security_not_configured', ['config_key' => 'security.source']);
        }

        $mapping = $this->settings->get('security.failed_logins');
        foreach (['outcome_field', 'failed_value', 'actor_field'] as $key) {
            if (! is_array($mapping) || ! isset($mapping[$key]) || $mapping[$key] === '') {
                throw new SecurityNotConfigured(sprintf('security()->failedLogins() needs astrolab.security.failed_logins.%s.', $key), 'security_not_configured', ['config_key' => 'security.failed_logins.'.$key]);
            }
        }

        // The default event store has no name in the spec; a named one does.
        $name = $kind === 'events' && $source === 'events' ? null : $source;

        $query = Query::onSource($kind, $name, $this->runner)
            ->where((string) $mapping['outcome_field'], 'eq', $mapping['failed_value'])
            ->count('failed_logins')
            ->groupBy((string) $mapping['actor_field'])
            ->asThreshold()
            ->sliding();

        return $query;
    }
}
